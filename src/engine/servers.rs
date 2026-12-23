//! When the servers GamePause starts itself may start, and what a start in
//! progress means for a pause. The supervisor does the work; this decides.
use super::{Engine, GameEvidence};
use crate::{
    custom_engine::CustomProfile,
    lmstudio::Backend,
    provider::Kind,
    supervisor::{Gate, Notice, ServerStatus, Supervisor, Turn},
};
use std::path::Path;

const UNSEEN: Gate = Gate::Wait("waiting for game detection");

/// The start side of a hold: a missing server comes back only after the same
/// delay a paused one does, also when there was nothing to restore.
pub(super) struct StartGate {
    /// A hold was seen and its delay has not passed yet.
    held: bool,
    /// A game or the user took part in it, or that is unknown.
    shared: bool,
    /// The program that held the GPU asked for no delay.
    fast: bool,
    quiet_since: Option<f64>,
    /// This tick's answer, valid for one pass.
    gate: Gate,
}
impl StartGate {
    pub fn new(pending: bool) -> Self {
        Self {
            held: pending,
            shared: pending,
            fast: false,
            quiet_since: None,
            gate: UNSEEN,
        }
    }
    /// Sleep hides what happened; wait like after a game.
    pub fn interrupted(&mut self) {
        *self = Self::new(true);
    }
    fn hold(&mut self, shared: bool) {
        self.shared = shared || (self.held && self.shared);
        self.held = true;
        self.fast = false;
        self.quiet_since = None;
    }
    /// Nothing holds the GPU now. Whether the delay is over.
    fn quiet(&mut self, now: f64, delay: f64, fast: bool) -> bool {
        if !self.held {
            return true;
        }
        self.fast |= fast;
        let since = *self.quiet_since.get_or_insert(now);
        if now - since < delay && (self.shared || !self.fast) {
            return false;
        }
        self.held = false;
        self.shared = false;
        self.fast = false;
        self.quiet_since = None;
        true
    }
}

impl<B: Backend> Engine<B> {
    /// Only the watcher supervises servers; commands leave them alone.
    pub fn supervise(&mut self, supervisor: Supervisor, folder: &Path) {
        self.servers = supervisor;
        self.servers.open(folder);
    }
    /// Read before a step, which can end a restore and its delay.
    pub(super) fn note_start_gate(&mut self, evidence: Option<&GameEvidence>, now: f64) {
        let updating = self.updating();
        let gate = &mut self.start_gate;
        let Some(evidence) = evidence.filter(|evidence| evidence.reliable()) else {
            gate.quiet_since = None;
            gate.gate = UNSEEN;
            return;
        };
        let game = !evidence.triggers.is_empty();
        gate.gate = if game || self.manual_pause || self.holds.active() {
            gate.hold(game || self.manual_pause);
            Gate::Wait(if game {
                "a game is running"
            } else if updating {
                "AI is stopped for updates"
            } else if self.manual_pause {
                "AI is paused by you"
            } else {
                "another program is using the GPU"
            })
        } else if self.resume_pending {
            UNSEEN
        } else if !gate.quiet(
            now,
            self.config.restore_delay_seconds,
            self.holds.fast_restore(),
        ) {
            Gate::Wait("the restore delay is running")
        } else {
            Gate::Clear
        };
    }
    /// Follow the managed servers and start what is due. `asking` means a
    /// running game still waits for the user's answer.
    pub fn run_servers(&mut self, asking: bool, scan: &mut dyn FnMut() -> Option<GameEvidence>) {
        let gate = std::mem::replace(&mut self.start_gate.gate, UNSEEN);
        let gate = if self.config.mode != "active" {
            Gate::Off("observation mode changes nothing")
        } else if self.disabled {
            Gate::Off("game detection is disabled")
        } else if gate == Gate::Clear && asking {
            Gate::Wait("a game that asks first is running")
        } else {
            gate
        };
        let recovering: Vec<String> = self
            .config
            .managed_servers()
            .map(|(id, _)| id.to_owned())
            .filter(|id| self.provider_pending_id(id))
            .collect();
        let holds = self.holds.clone();
        let claims = self.claims.clone();
        let power = &self.power_guard;
        self.servers.run(&mut Turn {
            config: &self.config,
            gate,
            recovering: &|id| recovering.iter().any(|other| other == id),
            still_clear: &mut || {
                !holds.active()
                    && !power.as_ref().is_some_and(|interrupted| interrupted())
                    && scan()
                        .is_some_and(|games| games.reliable() && games.triggers.is_empty())
                    // The scan took time; a program may have asked meanwhile.
                    && !holds.active()
            },
            claim: &mut |id: &str, profile: &CustomProfile| {
                let address = profile.endpoint.as_ref().map(|e| e.address.as_str());
                claims
                    .lock()
                    .map_err(|_| anyhow::anyhow!("Provider ownership lock is poisoned"))?
                    .claim_targets(id, Kind::Custom, &Vec::from_iter(address), &[])
            },
            is_game: &|path| {
                self.known_games
                    .iter()
                    .any(|game| crate::discovery::inside(path, game))
            },
        });
    }
    /// Install folders of every known game, which are never closed.
    pub fn know_games(&mut self, games: &[crate::discovery::Game]) {
        self.known_games.clear();
        self.known_games
            .extend(games.iter().map(|game| game.path.clone()));
    }
    /// A hold needs the GPU: end starts that cannot be paused through the
    /// API yet, and remember which are not confirmed gone.
    pub(super) fn halt_starts(&mut self) {
        self.starting = self.servers.halt(&self.config);
    }
    /// "Basalt is still starting", for a hold that is not effective yet.
    pub(super) fn starting_message(&self) -> String {
        format!(
            "Stopping {}, which was still starting; the GPU is not free yet",
            self.starting.join(", ")
        )
    }
    pub fn server_status(&self, id: &str) -> Option<&ServerStatus> {
        self.servers.status(id)
    }
    /// Id and status of every server GamePause starts itself.
    pub fn server_statuses(&self) -> std::collections::BTreeMap<String, ServerStatus> {
        self.config
            .managed_servers()
            .filter_map(|(id, _)| Some((id.to_owned(), self.servers.status(id)?.clone())))
            .collect()
    }
    pub fn take_server_notices(&mut self) -> Vec<Notice> {
        let mut notices = self.servers.take_notices();
        notices.append(&mut self.update_notices);
        notices
    }
}
