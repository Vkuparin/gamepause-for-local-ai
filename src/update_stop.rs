//! Stops the AI programs a normal pause leaves running, so that their files
//! can be replaced, and starts them again afterwards. A pause only unloads
//! models in LM Studio, Ollama and an API-held Basalt; custom engines, other
//! apps and Hermes's runtime are stopped by the pause itself.
//!
//! Only an explicit user command gets here, and only after the pause is in
//! effect. What is needed to start a program again is sealed and saved before
//! it is stopped. Whatever cannot be identified or started again is left
//! running and named. Runs on the control thread.
use crate::process_session::{Found, Launch, file_name, open_value, seal_value};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

const VERSION: u32 = 1;
const MAX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_APPS: usize = 64;
/// Programs that end together with what was stopped get this long.
const EXIT_WAIT: Duration = Duration::from_secs(5);
/// A program that was started again gets this long to listen.
const READY_WAIT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(250);

/// Everything asked of Windows.
pub trait Host: Send {
    /// Every running program with this file name, from any folder.
    fn images(&mut self, name: &str) -> Result<Vec<Found>>;
    fn process(&mut self, pid: u32) -> Result<Option<Found>>;
    /// What started it, nearest first, as far as that is still running.
    fn ancestors(&mut self, process: &Found) -> Result<Vec<Found>>;
    fn descendants(&mut self, process: &Found) -> Result<Vec<Found>>;
    fn listeners(&mut self, port: u16) -> Result<Vec<u32>>;
    fn launch_details(&mut self, process: &Found) -> Result<Launch>;
    /// Ask it to close, then end it. Returns once it has exited.
    fn stop(&mut self, process: &Found) -> Result<()>;
    fn alive(&mut self, process: &Found) -> Result<bool>;
    fn launch(&mut self, launch: &Launch) -> Result<()>;
    fn wait(&mut self, time: Duration);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Off,
    /// Asked for; the pause is not in effect yet.
    Wanted,
    /// GamePause stands down until the user resumes.
    Stopped,
    /// Resumed; saved recovery may still meet updated files.
    Resuming,
}
/// One program to start again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct App {
    name: String,
    path: String,
    /// Per-user encrypted `Launch`; a command line can carry a key.
    sealed: String,
    /// Restoring needs this port to answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    version: u32,
    phase: Phase,
    #[serde(default)]
    apps: Vec<App>,
    /// What the user has to know. No paths and no command lines.
    #[serde(default)]
    notes: Vec<String>,
}

/// A program that is recognised by its own file names.
pub struct Program<'a> {
    pub name: &'a str,
    pub images: &'a [&'a str],
    pub port: Option<u16>,
}

pub struct UpdateStop {
    path: PathBuf,
    stored: Stored,
    host: Box<dyn Host>,
}
impl UpdateStop {
    /// Continue what an earlier GamePause left. An unreadable record still
    /// means "stopped": starting something mid-update is the worse mistake.
    pub fn open(path: PathBuf, host: Box<dyn Host>) -> Self {
        let stored = read(&path).unwrap_or_else(|_| Stored {
            phase: Phase::Stopped,
            notes: vec![
                "The record of stopped programs is unreadable; start them yourself.".into(),
            ],
            ..Stored::default()
        });
        Self { path, stored, host }
    }
    #[cfg(test)]
    pub fn use_host(&mut self, host: Box<dyn Host>) {
        self.host = host;
    }
    pub fn phase(&self) -> Phase {
        self.stored.phase
    }
    /// Programs were stopped and not started again yet.
    pub fn owes_start(&self) -> bool {
        !self.stored.apps.is_empty()
    }
    pub fn notes(&self) -> &[String] {
        &self.stored.notes
    }
    pub fn note(&mut self, note: String) {
        // A stop that is tried again says the same.
        if !self.stored.notes.contains(&note) {
            self.stored.notes.push(note);
        }
    }
    fn save(&self) -> Result<()> {
        if self.stored.phase == Phase::Off {
            return match std::fs::remove_file(&self.path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
                _ => Ok(()),
            };
        }
        crate::config::write_json(
            &self.path,
            &Stored {
                version: VERSION,
                ..self.stored.clone()
            },
        )
    }
    pub fn enter(&mut self, phase: Phase) -> Result<()> {
        let old = std::mem::replace(&mut self.stored.phase, phase);
        let saved = self.save();
        if saved.is_err() {
            self.stored.phase = old;
        }
        saved
    }
    /// A new request, or the end of one.
    pub fn reset(&mut self, phase: Phase) -> Result<()> {
        let old = std::mem::take(&mut self.stored);
        self.stored.phase = phase;
        if phase == Phase::Wanted {
            // Still owed from a resume that was cut short.
            self.stored.apps.clone_from(&old.apps);
        }
        let saved = self.save();
        if saved.is_err() {
            self.stored = old;
        }
        saved
    }

    /// Stop one program with everything it started. Fails only when its
    /// start command could not be saved; then nothing was stopped.
    pub fn stop_program(&mut self, program: &Program<'_>) -> Result<()> {
        let name = program.name;
        let Ok(found) = self.find(program) else {
            self.note(format!("{name} could not be checked; close it yourself."));
            return Ok(());
        };
        let roots: Vec<Found> = found
            .iter()
            .filter(|process| !found.iter().any(|other| started(other, process)))
            .cloned()
            .collect();
        let mut apps = Vec::new();
        for root in &roots {
            let Ok(launch) = self.host.launch_details(root) else {
                self.note(format!(
                    "{name} was left running, because GamePause could not start it again; close it yourself."
                ));
                return Ok(());
            };
            // A command-line client is not something to bring back.
            if file_name(&root.path).eq_ignore_ascii_case("ollama.exe") && !serves(&launch) {
                continue;
            }
            apps.push(App {
                name: name.into(),
                path: root.path.clone(),
                sealed: seal_value(&launch)?,
                port: program.port,
            });
        }
        if self.stored.apps.len() + apps.len() > MAX_APPS {
            bail!("Too many copies of {name} are running; nothing was stopped");
        }
        let before = self.stored.apps.len();
        self.stored.apps.extend(apps);
        if let Err(error) = self.save() {
            self.stored.apps.truncate(before);
            return Err(error);
        }
        for root in &roots {
            self.stop_tree(root);
        }
        let left = self.settle(|update| update.find(program).map(|left| left.is_empty()));
        if !left {
            self.note(format!("{name} is still running; close it yourself."));
        }
        Ok(())
    }
    /// Stop the one process that answered as this server. It is not started
    /// again from here: how it was started is unknown. `managed` means
    /// GamePause starts this server itself once nothing keeps AI paused.
    pub fn stop_server(&mut self, name: &str, port: u16, pid: u32, managed: bool) {
        let server = match self.host.listeners(port) {
            Ok(owners) if owners.is_empty() => return,
            Ok(owners) if owners == [pid] => self.host.process(pid).ok().flatten(),
            _ => None,
        };
        let Some(server) = server.filter(|server| !relays(&server.path)) else {
            self.note(format!(
                "{name} was left running, because its process could not be identified; stop it yourself."
            ));
            return;
        };
        // Its own launchers end by themselves; from a shell on it is not ours
        // to judge.
        let launchers: Vec<Found> = self
            .host
            .ancestors(&server)
            .unwrap_or_default()
            .into_iter()
            .take_while(|other| !relays(&other.path) && !shell(&other.path))
            .collect();
        self.stop_tree(&server);
        let gone = self.settle(|update| Ok(update.host.listeners(port)?.is_empty()));
        self.settle(|update| {
            for launcher in &launchers {
                if update.host.alive(launcher)? {
                    return Ok(false);
                }
            }
            Ok(true)
        });
        for launcher in &launchers {
            if self.host.alive(launcher).unwrap_or(true) {
                self.note(format!(
                    "{} started {name} and is still running; close it if the update needs it.",
                    file_name(&launcher.path)
                ));
            }
        }
        if !gone {
            self.note(format!("{name} is still running; stop it yourself."));
        } else if !managed {
            self.note(format!(
                "GamePause did not start {name}, so start it yourself after the update."
            ));
        }
    }
    fn stop_tree(&mut self, root: &Found) {
        let children = self.host.descendants(root).unwrap_or_default();
        // The parent goes first, so that it cannot replace a child. Refusals
        // show in the check that follows.
        let _ = self.host.stop(root);
        for child in &children {
            if self.host.alive(child).unwrap_or(false) {
                let _ = self.host.stop(child);
            }
        }
    }
    fn find(&mut self, program: &Program<'_>) -> Result<Vec<Found>> {
        let mut found = Vec::new();
        for image in program.images {
            found.extend(self.host.images(image)?);
        }
        Ok(found)
    }
    fn settle(&mut self, mut done: impl FnMut(&mut Self) -> Result<bool>) -> bool {
        self.until(EXIT_WAIT, &mut || false, &mut done)
    }
    fn until(
        &mut self,
        limit: Duration,
        interrupted: &mut dyn FnMut() -> bool,
        done: &mut dyn FnMut(&mut Self) -> Result<bool>,
    ) -> bool {
        let mut waited = Duration::ZERO;
        loop {
            if done(self).unwrap_or(false) {
                return true;
            }
            if waited >= limit || interrupted() {
                return false;
            }
            self.host.wait(POLL);
            waited += POLL;
        }
    }

    /// Start what was stopped, unless its updater already did. Returns what
    /// the user has to start by hand.
    pub fn start_again(&mut self, interrupted: &mut dyn FnMut() -> bool) -> Vec<String> {
        let mut failed = Vec::new();
        let apps = std::mem::take(&mut self.stored.apps);
        let mut ports = Vec::new();
        for app in apps {
            let running = self.host.images(file_name(&app.path));
            if running.is_ok_and(|found| found.is_empty()) {
                let launched = open_value::<Launch>(&app.sealed)
                    .context("its start command cannot be read on this Windows account")
                    .and_then(|launch| self.host.launch(&launch));
                if let Err(error) = launched {
                    failed.push(format!(
                        "{} could not be started again; start it yourself: {error:#}",
                        app.name
                    ));
                    continue;
                }
            }
            ports.extend(app.port);
        }
        // Dropped from disk last: a second start of a running program is
        // refused above, a forgotten one could not be made up for.
        if let Err(error) = self.save() {
            failed.push(format!(
                "The record of stopped programs was not updated: {error:#}"
            ));
        }
        for port in ports {
            self.until(READY_WAIT, interrupted, &mut |update| {
                Ok(!update.host.listeners(port)?.is_empty())
            });
        }
        failed
    }
}

/// `other` is the parent of `process`.
fn started(other: &Found, process: &Found) -> bool {
    other.pid == process.parent
        && other.pid != process.pid
        && other.created_at <= process.created_at
}
/// `ollama serve`, with or without a quoted path.
fn serves(launch: &Launch) -> bool {
    let line = launch.command_line.trim_start();
    let arguments = match line.strip_prefix('"') {
        Some(rest) => rest.split_once('"').map_or("", |(_, rest)| rest),
        None => {
            let end = line
                .to_ascii_lowercase()
                .find("ollama.exe")
                .map(|at| at + 10);
            end.or_else(|| line.find(' '))
                .and_then(|end| line.get(end..))
                .unwrap_or_default()
        }
    };
    arguments
        .split_whitespace()
        .next()
        .is_some_and(|first| first.eq_ignore_ascii_case("serve"))
}
fn shell(path: &str) -> bool {
    const SHELLS: &[&str] = &["pwsh.exe", "bash.exe", "fish.exe", "nu.exe"];
    SHELLS
        .iter()
        .any(|name| file_name(path).eq_ignore_ascii_case(name))
}
/// Programs that only pass a port on; ending them would cut off much more
/// than one server.
fn relays(path: &str) -> bool {
    const RELAYS: &[&str] = &[
        "wsl.exe",
        "wslhost.exe",
        "wslrelay.exe",
        "wslservice.exe",
        "com.docker.backend.exe",
        "vpnkit.exe",
        "ssh.exe",
        "gamepause.exe",
        "gamepausecli.exe",
    ];
    let windows = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    RELAYS
        .iter()
        .any(|name| file_name(path).eq_ignore_ascii_case(name))
        || crate::discovery::inside(path, &windows)
}

fn read(path: &Path) -> Result<Stored> {
    match std::fs::metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Stored::default());
        }
        Err(error) => return Err(error.into()),
        Ok(metadata) if metadata.len() > MAX_BYTES => bail!("The record is too large"),
        Ok(_) => {}
    }
    let stored: Stored = serde_json::from_slice(&std::fs::read(path)?)?;
    if stored.version != VERSION || stored.apps.len() > MAX_APPS {
        bail!("The record is not supported");
    }
    Ok(stored)
}

/// Unit tests never reach this computer's programs by default.
pub fn default_host() -> Box<dyn Host> {
    #[cfg(not(test))]
    return Box::new(WindowsHost);
    #[cfg(test)]
    return Box::new(tests::FakeHost::default());
}

pub struct WindowsHost;
impl Host for WindowsHost {
    fn images(&mut self, name: &str) -> Result<Vec<Found>> {
        crate::process_session::native::scan_images(name)
    }
    fn process(&mut self, pid: u32) -> Result<Option<Found>> {
        Ok(
            crate::process_session::native::inventory_identity(pid)?.map(|(path, created_at)| {
                Found {
                    pid,
                    created_at,
                    parent: 0,
                    path,
                }
            }),
        )
    }
    fn ancestors(&mut self, process: &Found) -> Result<Vec<Found>> {
        crate::process_session::native::ancestors(process)
    }
    fn descendants(&mut self, process: &Found) -> Result<Vec<Found>> {
        crate::process_session::native::descendants(process.pid, process.created_at)
    }
    fn listeners(&mut self, port: u16) -> Result<Vec<u32>> {
        crate::process_session::native::listener_owners(port)
    }
    fn launch_details(&mut self, process: &Found) -> Result<Launch> {
        crate::process_session::native::launch_details(process)
    }
    fn stop(&mut self, process: &Found) -> Result<()> {
        crate::process_session::native::stop(process, None)
    }
    fn alive(&mut self, process: &Found) -> Result<bool> {
        crate::process_session::native::alive(process)
    }
    fn launch(&mut self, launch: &Launch) -> Result<()> {
        crate::process_session::native::launch(launch)
    }
    fn wait(&mut self, time: Duration) {
        std::thread::sleep(time);
    }
}

#[cfg(test)]
pub(crate) mod tests;
