//! "Stop AI for updates": a manual pause that also stops the programs a pause
//! leaves running, and keeps everything stopped until the user resumes.
//! `update_stop` does the work; this decides when.
use super::Engine;
use crate::{
    config::Provider,
    control::Activity,
    custom_engine::HoldStage,
    lmstudio::Backend,
    provider::Kind,
    recovery::Payload,
    supervisor::Notice,
    update_stop::{Phase, Program},
};
use anyhow::{Result, bail};

/// A scan that started before the programs were stopped may still show them.
const SCAN_LAG: f64 = 10.;

/// Which engines the last scan saw running. The services are not contacted.
#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub lm: bool,
    pub ollama: bool,
    pub listening: std::collections::BTreeSet<String>,
}

impl<B: Backend> Engine<B> {
    /// The user asked to stop AI for updates. The next steps pause first.
    pub fn request_update_stop(&mut self) -> Result<()> {
        if self.config.mode != "active" || self.disabled {
            bail!("GamePause is not controlling AI now; nothing was stopped");
        }
        if self.updating() {
            return Ok(());
        }
        // Its restart demands the exact version that was closed.
        if self.recovery.as_ref().is_some_and(|journal| {
            journal.providers.iter().any(|entry| {
                !entry.restore_complete
                    && matches!(&entry.payload, Payload::Ollama(snapshot) if snapshot.desktop.is_some())
            })
        }) {
            bail!("Ollama Desktop is already closed for this pause and only the same version could be started again. Resume AI first, then stop it for updates");
        }
        self.update.reset(Phase::Wanted)?;
        if !self.provider_pending(Kind::Ollama) {
            self.ollama_runtime = Default::default();
        }
        self.request_manual_pause();
        Ok(())
    }
    /// AI is being stopped, or is stopped, for updates.
    pub fn updating(&self) -> bool {
        matches!(self.update.phase(), Phase::Wanted | Phase::Stopped)
    }
    pub fn stopped_for_update(&self) -> bool {
        self.update.phase() == Phase::Stopped
    }
    /// Saved recovery may meet files that were updated on purpose.
    pub(super) fn accepts_updates(&self) -> bool {
        self.update.phase() == Phase::Resuming
    }
    /// The pause is in effect; stop what it left running.
    pub(super) fn stop_for_update(&mut self, now: f64) -> Result<()> {
        if self.power_interrupted() {
            bail!("Power state changed; programs were not stopped for updates");
        }
        self.set_activity(Activity::Unloading);
        self.message = "Stopping AI programs for updates".into();
        for provider in self.config.providers.clone() {
            if !provider.enabled() {
                continue;
            }
            let name = provider.display_name();
            match &provider {
                Provider::LMStudio { .. } => self.update.stop_program(&Program {
                    name,
                    images: &["LM Studio.exe", "llmster.exe"],
                    port: None,
                })?,
                Provider::Ollama { endpoint, .. } => self.update.stop_program(&Program {
                    name,
                    images: &["ollama app.exe", "ollama.exe"],
                    port: endpoint
                        .rsplit_once(':')
                        .and_then(|(_, port)| port.trim_end_matches('/').parse().ok()),
                })?,
                Provider::Custom { id, .. } if provider.api_hold().is_some() => {
                    self.stop_held_server(id, name);
                }
                // The pause itself stopped these.
                Provider::Custom { .. } | Provider::Process { .. } | Provider::Hermes { .. } => (),
            }
        }
        // GamePause's own locks would keep the updater out.
        self.hermes_runtime.release_files();
        self.update.enter(Phase::Stopped)?;
        self.update_since = Some(now);
        self.update_events
            .extend(self.update.notes().iter().cloned());
        self.update_notices
            .extend(self.update.notes().iter().map(|text| Notice {
                failure: false,
                text: text.clone(),
            }));
        self.show_update(now);
        Ok(())
    }
    fn stop_held_server(&mut self, id: &str, name: &str) {
        match self.servers.stop_for_update(&self.config, id) {
            Ok(true) => return,
            Ok(false) => (),
            Err(error) => {
                self.update.note(format!(
                    "{name} is still running; stop it yourself: {error:#}"
                ));
                return;
            }
        }
        let snapshot = self.recovery.as_ref().and_then(|journal| {
            journal
                .providers
                .iter()
                .find_map(|entry| match &entry.payload {
                    Payload::Basalt(snapshot) if entry.binding.id == id => Some(snapshot.clone()),
                    _ => None,
                })
        });
        let port = self
            .config
            .api_hold_ports()
            .into_iter()
            .find_map(|(other, port)| (other == id).then_some(port));
        // Only the process that answered as this server and that GamePause
        // holds. One paused by another controller is that controller's.
        let foreign = snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.stage == HoldStage::Foreign);
        let held = snapshot
            .as_ref()
            .filter(|snapshot| snapshot.stage == HoldStage::Held)
            .and_then(|snapshot| snapshot.held.as_ref());
        match (held, port) {
            (Some(held), Some(port)) => {
                let managed = self.config.managed_servers().any(|(other, _)| other == id);
                self.update.stop_server(name, port, held.pid, managed);
            }
            _ if foreign => {
                self.update.note(format!(
                    "{name} was left running, because another program had paused it."
                ));
            }
            _ => (),
        }
    }
    /// Enabled engines the last scan saw running although AI is stopped.
    fn running_during_update(&self, now: f64) -> Vec<&str> {
        // Unknown after a restart: the first scan is already a fresh one.
        if self
            .update_since
            .is_some_and(|since| now - since < SCAN_LAG)
        {
            return vec![];
        }
        self.config
            .providers
            .iter()
            .filter(|provider| {
                provider.enabled()
                    && match provider {
                        Provider::LMStudio { .. } => self.seen.lm,
                        Provider::Ollama { .. } => self.seen.ollama,
                        Provider::Custom { id, .. } => self.seen.listening.contains(id),
                        Provider::Process { .. } | Provider::Hermes { .. } => false,
                    }
            })
            .map(|provider| provider.display_name())
            .collect()
    }
    /// GamePause stands down: it neither contacts nor pauses anything, because
    /// asking LM Studio would start it in the middle of an update.
    pub(super) fn show_update(&mut self, now: f64) {
        let running = self.running_during_update(now).join(", ");
        let mut message =
            String::from("AI is stopped for updates; choose Resume AI when you are done");
        if !running.is_empty() {
            message.push_str(&format!(". Running and not paused by GamePause: {running}"));
        }
        for note in self.update.notes() {
            message.push_str(&format!(". {}", note.trim_end_matches('.')));
        }
        self.update_clear = running.is_empty();
        self.last_error.clear();
        self.set_activity(Activity::ManualHold);
        self.message = message;
    }
    /// No engine runs while AI is stopped for updates.
    pub(super) fn update_clear(&self) -> bool {
        self.update_clear
    }
    /// The user wants AI back: start the stopped programs, then let the normal
    /// restore run.
    pub fn end_update_stop(&mut self) {
        match self.update.phase() {
            Phase::Off | Phase::Resuming => return,
            // Nothing was stopped yet.
            Phase::Wanted => (),
            Phase::Stopped => {
                self.set_activity(Activity::Restoring);
                self.message = "Starting AI programs again".into();
            }
        }
        // Saved first, so that an interrupted start is not stopped again.
        if let Err(error) = self.update.enter(Phase::Resuming) {
            self.update_events.push(format!(
                "The end of the update could not be saved: {error:#}"
            ));
        }
        self.start_after_update();
        self.update_since = None;
        self.update_clear = false;
        self.manual_pause = false;
        self.finish_update();
    }
    fn start_after_update(&mut self) {
        let guard = &self.power_guard;
        let failed = self
            .update
            .start_again(&mut || guard.as_ref().is_some_and(|interrupted| interrupted()));
        self.update_events.extend(failed.iter().cloned());
        self.update_notices
            .extend(failed.into_iter().map(|text| Notice {
                failure: true,
                text,
            }));
    }
    /// Recovery is finished, so changed files matter again.
    pub(super) fn finish_update(&mut self) {
        if self.accepts_updates() && self.update.owes_start() {
            // GamePause ended while it was starting them.
            self.start_after_update();
        }
        if self.accepts_updates() && !self.pending() {
            if let Err(error) = self.update.reset(Phase::Off) {
                self.update_events
                    .push(format!("The update record could not be removed: {error:#}"));
                return;
            }
            // Its options were overridden for the update.
            self.ollama_runtime = Default::default();
        }
    }
}
