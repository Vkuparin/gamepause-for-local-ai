//! Starts the Basalt servers the user opted in and keeps them running, one
//! process tree per server. This is the only place that starts or stops a
//! server's process: the API hold in `custom_engine` cannot.
//!
//! Everything fails closed. A start needs a clear gate from the engine, an
//! address nobody listens on, no living process of an earlier launch and the
//! user's own conditions, and anything that cannot be read counts as "do not
//! start". A process is stopped only when it is part of a tree launched here,
//! has not answered its API yet and a hold needs the GPU, or when the user
//! stopped AI for updates and the server is paused.
//!
//! Runs on the control thread. While no server is opted in it does nothing.
#[cfg(test)]
pub(crate) mod fake;
mod memory;
mod native;
mod programs;
mod record;

use crate::{
    config::Config,
    custom_engine::{CustomProfile, Launcher, ManagedStart, ProgramToClose},
};
use anyhow::{Result, anyhow, bail};
use programs::Closing;
use record::{Record, Records};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub use native::WindowsHost;

/// A run that ends sooner is a failed start.
const STABLE_RUN: Duration = Duration::from_secs(300);
/// Wait after the first, second and following failed starts in a row.
const BACKOFF: [u64; 5] = [60, 120, 240, 480, 600];
const MIN_START_GAP: Duration = Duration::from_secs(30);
/// Failed starts in a row before the user is told, once.
const NOTIFY_AFTER: u32 = 3;
const CONDITION_INTERVAL: Duration = Duration::from_secs(5);
/// How often the process tree of a server that already answered is re-read.
const SETTLED_REFRESH: Duration = Duration::from_secs(30);

/// One exact process: the creation time tells it from a reused id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub pid: u32,
    pub created_at: u64,
    pub path: String,
}

/// Everything the supervisor asks of Windows.
pub trait Host: Send {
    fn now(&self) -> Instant;
    /// How long ago a process was created, by the wall clock.
    fn age(&self, member: &Member) -> Duration;
    fn listeners(&mut self, port: u16) -> Result<Vec<u32>>;
    /// Whether the server answers its API. `None` proves neither.
    fn answers(&mut self, profile: &CustomProfile) -> Option<bool>;
    /// Create the launcher suspended, hand its identity to `record`, and let
    /// it run only once that succeeded. After an error nothing was left
    /// running.
    fn launch(
        &mut self,
        id: &str,
        launcher: &Launcher,
        log: &Path,
        record: &mut dyn FnMut(&Member) -> Result<()>,
    ) -> Result<()>;
    /// Let a recorded launch run that may still be suspended.
    fn resume(&mut self, member: &Member) -> Result<()>;
    /// The living processes among `known` and all their descendants.
    fn tree(&mut self, id: &str, known: &[Member]) -> Result<Vec<Member>>;
    /// End a launched tree and return what is still alive after a short wait.
    fn stop(&mut self, id: &str, known: &[Member]) -> Result<Vec<Member>>;
    /// Nothing of this launch is tracked any longer.
    fn release(&mut self, id: &str);
    fn available_ram_mib(&mut self) -> Result<u64>;
    fn gpu_used_mib(&mut self) -> Result<u64>;
    /// Running processes this entry matches and GamePause may close: same
    /// user and session, not elevated.
    fn instances(&mut self, program: &ProgramToClose) -> Result<Vec<Member>>;
    /// Only a proven exit answers false.
    fn alive(&mut self, member: &Member) -> bool;
    fn ask_to_close(&mut self, member: &Member) -> Result<()>;
    fn force_end(&mut self, member: &Member) -> Result<()>;
    /// Keep the log bounded; the server may be writing to it.
    fn rotate_log(&mut self, log: &Path) -> Result<()>;
}

/// Whether anything outside the server itself forbids a start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    Clear,
    /// A start is due later; the reason is shown to the user.
    Wait(&'static str),
    /// GamePause is not in a mode that starts anything.
    Off(&'static str),
}

/// What the engine provides for one pass.
pub struct Turn<'a> {
    pub config: &'a Config,
    pub gate: Gate,
    /// The server still has recovery to finish; starting would interfere.
    pub recovering: &'a dyn Fn(&str) -> bool,
    /// A fresh look at games and holds, right before something is done.
    pub still_clear: &'a mut dyn FnMut() -> bool,
    /// Exclusive control of the server's address among GamePause instances.
    pub claim: &'a mut dyn FnMut(&str, &CustomProfile) -> Result<()>,
    /// A running or installed game, which is never closed.
    pub is_game: &'a dyn Fn(&str) -> bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerState {
    NotRunning,
    Waiting,
    Starting,
    BackingOff,
    Running,
}
/// Status of one opted-in server. Reasons carry no paths and no secrets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ServerStatus {
    pub state: ServerState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_in_seconds: Option<u64>,
    /// Failed starts in a row.
    pub failed_starts: u32,
}
impl ServerStatus {
    /// One line for the dashboard.
    pub fn text(&self) -> String {
        let head = match self.state {
            ServerState::NotRunning => "Not running",
            ServerState::Waiting => "Waiting to start",
            ServerState::Starting => "Starting",
            ServerState::BackingOff => "Start failed",
            ServerState::Running => "Running",
        };
        match (&self.reason, self.retry_in_seconds) {
            (_, Some(seconds)) => format!("{head}, next try in {seconds} s"),
            (Some(reason), None) => format!("{head}: {reason}"),
            (None, None) => head.into(),
        }
    }
}

/// The file in the data folder that holds a launched server's output.
pub fn log_name(id: &str) -> String {
    format!("managed-{id}.log")
}

/// Something the user should hear about once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub failure: bool,
    pub text: String,
}

/// What this GamePause process knows about one server. The launch itself is
/// in the persisted record.
#[derive(Default)]
struct Server {
    settings: ManagedStart,
    /// The recorded tree was seen alive by this process, so its end is known.
    observed: bool,
    started: Option<Instant>,
    failures: u32,
    retry_at: Option<Instant>,
    /// GamePause asked the tree to stop; its end is not a failed start.
    stopping: bool,
    refreshed: Option<Instant>,
    /// When the conditions were last read, and what was missing.
    checked: Option<(Instant, String)>,
    closing: Option<Closing>,
    status: Option<ServerStatus>,
}
impl Server {
    fn status(&self, state: ServerState, reason: Option<&str>) -> ServerStatus {
        ServerStatus {
            state,
            reason: reason.map(str::to_owned),
            retry_in_seconds: None,
            failed_starts: self.failures,
        }
    }
    fn waiting(&self, reason: &str) -> ServerStatus {
        self.status(ServerState::Waiting, Some(reason))
    }
    fn backing_off(&self, now: Instant) -> ServerStatus {
        ServerStatus {
            retry_in_seconds: self
                .retry_at
                .map(|at| at.saturating_duration_since(now).as_secs().max(1)),
            ..self.status(ServerState::BackingOff, Some("the last start failed"))
        }
    }
    fn settle(&mut self) {
        self.failures = 0;
        self.retry_at = None;
        self.checked = None;
    }
}

/// What is known about the tree GamePause launched for a server.
enum Tree {
    None,
    Starting,
    Answered,
    /// It cannot be read, which never means it is gone.
    Unknown,
}

pub struct Supervisor {
    /// `None` until the watcher opens it; commands never supervise.
    folder: Option<PathBuf>,
    host: Box<dyn Host>,
    records: Records,
    servers: BTreeMap<String, Server>,
    notices: Vec<Notice>,
    log: Vec<String>,
}
impl Default for Supervisor {
    fn default() -> Self {
        Self::new(Box::new(WindowsHost::default()))
    }
}
impl Supervisor {
    pub fn new(host: Box<dyn Host>) -> Self {
        Self {
            folder: None,
            host,
            records: Records::default(),
            servers: BTreeMap::new(),
            notices: Vec::new(),
            log: Vec::new(),
        }
    }
    /// Read what an earlier GamePause launched. A damaged file is kept and
    /// stops every start: its servers may still be running.
    pub fn open(&mut self, folder: &Path) {
        self.records = Records::open(folder);
        if self.records.damaged() {
            self.log.push(
                "The record of started servers is unreadable; no server will be started".into(),
            );
        }
        self.folder = Some(folder.to_owned());
    }
    pub fn take_notices(&mut self) -> Vec<Notice> {
        std::mem::take(&mut self.notices)
    }
    pub fn take_log(&mut self) -> Vec<String> {
        std::mem::take(&mut self.log)
    }
    pub fn status(&self, id: &str) -> Option<&ServerStatus> {
        self.servers.get(id)?.status.as_ref()
    }

    /// Follow and, where allowed, start every opted-in server.
    pub fn run(&mut self, turn: &mut Turn<'_>) {
        if self.folder.is_none() {
            return;
        }
        self.adopt_settings(turn.config);
        for (id, profile) in turn.config.managed_servers() {
            let mut server = self.servers.remove(id).unwrap_or_default();
            let status = self.advance(id, profile, &mut server, turn);
            if status.state != ServerState::Waiting || turn.gate != Gate::Clear {
                self.finish_closing(profile, &mut server);
            }
            server.status = Some(status);
            self.servers.insert(id.to_owned(), server);
        }
    }

    /// A hold needs the GPU: end every launch that does not answer its API
    /// yet. Returns the names of the servers whose launch is not confirmed
    /// gone, so the GPU must not be reported as free.
    pub fn halt(&mut self, config: &Config) -> Vec<String> {
        let mut pending = Vec::new();
        if self.folder.is_none() {
            return pending;
        }
        self.adopt_settings(config);
        for (id, profile) in config.managed_servers() {
            let mut server = self.servers.remove(id).unwrap_or_default();
            self.finish_closing(profile, &mut server);
            let mut tree = self.observe(id, profile, &mut server);
            let known = self.known(id);
            if matches!(tree, Tree::Starting) && self.silent(profile, &known) {
                if !server.stopping {
                    self.log.push(format!(
                        "{}: stopping the start in progress, the GPU is needed",
                        profile.name
                    ));
                }
                server.stopping = true;
                if self
                    .host
                    .stop(id, &known)
                    .is_ok_and(|alive| alive.is_empty())
                {
                    tree = self.observe(id, profile, &mut server);
                }
            }
            if matches!(tree, Tree::Starting | Tree::Unknown) {
                pending.push(profile.name.clone());
            }
            self.servers.insert(id.to_owned(), server);
        }
        pending
    }

    /// The user stopped AI for updates: end a server launched here, whether or
    /// not it answered. The caller has paused it through its API first. False
    /// means no launch of ours is running; an error means it still is.
    pub fn stop_for_update(&mut self, config: &Config, id: &str) -> Result<bool> {
        if self.folder.is_none() {
            return Ok(false);
        }
        let Some((_, profile)) = config.managed_servers().find(|(other, _)| *other == id) else {
            return Ok(false);
        };
        if self.records.damaged() {
            bail!("the record of started servers is unreadable");
        }
        let mut server = self.servers.remove(id).unwrap_or_default();
        let result = match self.observe(id, profile, &mut server) {
            Tree::None => Ok(false),
            Tree::Unknown => Err(anyhow!("its process could not be checked")),
            Tree::Starting | Tree::Answered => {
                server.stopping = true;
                let known = self.known(id);
                match self.host.stop(id, &known) {
                    Ok(alive) if alive.is_empty() => {
                        self.observe(id, profile, &mut server);
                        Ok(true)
                    }
                    Ok(_) => Err(anyhow!("its process did not exit")),
                    Err(error) => Err(error),
                }
            }
        };
        self.servers.insert(id.to_owned(), server);
        result
    }

    /// Whether a launch may still take the GPU without the API to stop it.
    pub fn in_flight(&self, config: &Config) -> bool {
        self.folder.is_some()
            && config
                .managed_servers()
                .any(|(id, _)| self.records.get(id).is_some_and(|record| !record.answered))
    }

    /// Forget runtime state of servers no longer opted in. Their launch
    /// record stays, so opting in again cannot start a second copy.
    fn adopt_settings(&mut self, config: &Config) {
        let managed: BTreeMap<_, _> = config.managed_servers().collect();
        let gone: Vec<_> = self
            .servers
            .keys()
            .filter(|id| !managed.contains_key(id.as_str()))
            .cloned()
            .collect();
        for id in gone {
            self.servers.remove(&id);
            self.host.release(&id);
        }
        for (id, profile) in managed {
            let new = &profile.managed_start;
            let known = self.servers.contains_key(id);
            let server = self.servers.entry(id.to_owned()).or_default();
            if known && server.settings == *new {
                continue;
            }
            self.records.keep_tried(id, &new.programs);
            if known {
                server.settle();
            }
            server.settings = new.clone();
        }
    }

    fn known(&self, id: &str) -> Vec<Member> {
        self.records
            .get(id)
            .map(|record| record.members.clone())
            .unwrap_or_default()
    }
    fn log_path(&self, id: &str) -> PathBuf {
        self.folder.clone().unwrap_or_default().join(log_name(id))
    }
    /// The launched server verifiably does not answer. A key or an address
    /// that cannot be read proves nothing, and then its process is left alone.
    fn silent(&mut self, profile: &CustomProfile, members: &[Member]) -> bool {
        match port(profile).map(|port| self.host.listeners(port)) {
            Some(Ok(owners)) if owners.is_empty() => true,
            Some(Ok(owners)) => match self.host.answers(profile) {
                Some(false) => true,
                // Another program's server answers; ours still does not.
                Some(true) => !owns(members, &owners),
                None => false,
            },
            _ => false,
        }
    }
    /// One of these processes listens on the server's address.
    fn listens(&mut self, profile: &CustomProfile, members: &[Member]) -> bool {
        port(profile)
            .and_then(|port| self.host.listeners(port).ok())
            .is_some_and(|owners| owns(members, &owners))
    }

    /// Bring the record of an earlier launch up to date.
    fn observe(&mut self, id: &str, profile: &CustomProfile, server: &mut Server) -> Tree {
        let Some(record) = self.records.get(id).cloned() else {
            return Tree::None;
        };
        let Some(root) = record.root.clone() else {
            // Interrupted before the process was allowed to run at all.
            self.records.remove(id);
            return Tree::None;
        };
        let now = self.host.now();
        let settled = record.answered
            && server.observed
            && server
                .refreshed
                .is_some_and(|at| now.duration_since(at) < SETTLED_REFRESH);
        if settled && self.listens(profile, &record.members) {
            return Tree::Answered;
        }
        let Ok(alive) = self.host.tree(id, &record.members) else {
            return Tree::Unknown;
        };
        server.refreshed = Some(now);
        if alive.is_empty() {
            self.ended(id, profile, server, now);
            return Tree::None;
        }
        if !server.observed {
            // Launched by an earlier GamePause, possibly still suspended.
            if !record.resumed && self.host.resume(&root).is_err() {
                return Tree::Unknown;
            }
            server.observed = true;
            server.started = now.checked_sub(self.host.age(&root)).or(Some(now));
            self.log.push(format!(
                "{}: recognised the server GamePause started earlier",
                profile.name
            ));
        }
        let mut next = Record {
            members: alive,
            resumed: true,
            ..record.clone()
        };
        if !next.answered
            && self.listens(profile, &next.members)
            && self.host.answers(profile) == Some(true)
        {
            next.answered = true;
            server.stopping = false;
            self.records.keep_tried(id, &[]);
            self.log
                .push(format!("{}: the server answers its API", profile.name));
        }
        let answered = next.answered;
        // A failed write keeps the older record, which still names the root,
        // and is repeated on the next pass.
        if next != record && self.records.put(id, next).is_err() && answered {
            return Tree::Answered;
        }
        if answered {
            Tree::Answered
        } else {
            Tree::Starting
        }
    }

    /// The whole tree is gone.
    fn ended(&mut self, id: &str, profile: &CustomProfile, server: &mut Server, now: Instant) {
        self.records.remove(id);
        self.host.release(id);
        let ran = server
            .started
            .map(|at| now.duration_since(at))
            .unwrap_or_default();
        let seen = std::mem::take(&mut server.observed);
        let name = &profile.name;
        if std::mem::take(&mut server.stopping) {
            self.log
                .push(format!("{name}: the server was stopped by GamePause"));
        } else if seen && ran < STABLE_RUN {
            self.log.push(format!(
                "{name}: the server ended {} s after it was started",
                ran.as_secs()
            ));
            self.failed(profile, server, now);
        } else {
            self.log.push(format!("{name}: the server has ended"));
            server.settle();
        }
    }
    fn failed(&mut self, profile: &CustomProfile, server: &mut Server, now: Instant) {
        server.failures = server.failures.saturating_add(1);
        let step = (server.failures as usize - 1).min(BACKOFF.len() - 1);
        server.retry_at = Some(now + Duration::from_secs(BACKOFF[step]));
        server.checked = None;
        if server.failures == NOTIFY_AFTER {
            self.notices.push(Notice {
                failure: true,
                text: format!(
                    "{} failed to start {NOTIFY_AFTER} times in a row. GamePause keeps trying. \
                     The server's output is in its log in the data folder.",
                    profile.name
                ),
            });
        }
    }

    fn advance(
        &mut self,
        id: &str,
        profile: &CustomProfile,
        server: &mut Server,
        turn: &mut Turn<'_>,
    ) -> ServerStatus {
        if self.records.damaged() {
            return server.waiting("the record of started servers is unreadable");
        }
        let Some(port) = port(profile) else {
            return server.waiting("its address is not valid");
        };
        let tree = self.observe(id, profile, server);
        let Ok(owners) = self.host.listeners(port) else {
            return server.waiting("its address could not be checked");
        };
        if matches!(tree, Tree::Starting | Tree::Answered) {
            let _ = self.host.rotate_log(&self.log_path(id));
        }
        match tree {
            Tree::Unknown => {
                return server.waiting("the started process could not be checked");
            }
            Tree::Starting => return server.status(ServerState::Starting, None),
            Tree::Answered if owners.is_empty() => {
                return server
                    .waiting("its process still runs, but nothing listens on its address");
            }
            Tree::Answered => return server.status(ServerState::Running, None),
            Tree::None => {}
        }
        if !owners.is_empty() {
            // Started by someone else: it is used as it is.
            server.settle();
            self.records.keep_tried(id, &[]);
            return server.status(ServerState::Running, None);
        }
        match turn.gate {
            Gate::Clear => {}
            Gate::Wait(reason) => {
                server.checked = None;
                return server.waiting(reason);
            }
            Gate::Off(reason) => {
                server.checked = None;
                return server.status(ServerState::NotRunning, Some(reason));
            }
        }
        if (turn.recovering)(id) {
            return server.waiting("its recovery is not finished");
        }
        let now = self.host.now();
        if server.retry_at.is_some_and(|at| now < at) {
            return server.backing_off(now);
        }
        if server
            .started
            .is_some_and(|at| now.duration_since(at) < MIN_START_GAP)
        {
            return server.waiting("it was started less than 30 seconds ago");
        }
        if let Some(reason) = self.unmet(id, profile, server, turn, now) {
            return server.waiting(&reason);
        }
        self.finish_closing(profile, server);
        if !(turn.still_clear)() {
            return server.waiting("a game or a hold needs the GPU");
        }
        if (turn.claim)(id, profile).is_err() {
            return server.waiting("its address is controlled by another GamePause");
        }
        match self.host.listeners(port) {
            Ok(owners) if owners.is_empty() => {}
            Ok(_) => return server.status(ServerState::Running, None),
            Err(_) => return server.waiting("its address could not be checked"),
        }
        if self.start(id, profile, server, now) {
            server.status(ServerState::Starting, None)
        } else {
            server.backing_off(now)
        }
    }

    fn start(
        &mut self,
        id: &str,
        profile: &CustomProfile,
        server: &mut Server,
        now: Instant,
    ) -> bool {
        let log = self.log_path(id);
        server.started = Some(now);
        server.stopping = false;
        server.checked = None;
        let launched = (|| {
            self.host.rotate_log(&log)?;
            self.records.put(id, Record::default())?;
            let records = &mut self.records;
            self.host.launch(
                id,
                &profile.managed_start.launcher,
                &log,
                &mut |root: &Member| {
                    records.put(
                        id,
                        Record {
                            root: Some(root.clone()),
                            members: vec![root.clone()],
                            ..Record::default()
                        },
                    )
                },
            )
        })();
        match launched {
            Ok(()) => {
                server.observed = true;
                server.refreshed = None;
                self.log
                    .push(format!("{}: starting the server", profile.name));
                true
            }
            Err(error) => {
                self.records.remove(id);
                self.host.release(id);
                self.log
                    .push(format!("{}: could not be started: {error:#}", profile.name));
                self.failed(profile, server, now);
                false
            }
        }
    }
}

fn owns(members: &[Member], owners: &[u32]) -> bool {
    owners
        .iter()
        .any(|pid| members.iter().any(|member| member.pid == *pid))
}
fn port(profile: &CustomProfile) -> Option<u16> {
    let address = &profile.endpoint.as_ref()?.address;
    address.rsplit_once(':')?.1.trim().parse().ok()
}

#[cfg(test)]
mod tests;
