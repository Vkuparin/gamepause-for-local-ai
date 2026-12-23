//! Checkpointed adapter that holds and releases a running Basalt server
//! through its own HTTP API. This module cannot stop, launch or relaunch a
//! process: its operating-system seam ([`HoldOs`]) only answers who listens
//! and whether a process is gone. Starting a server is a separate opt-in in
//! `crate::supervisor`.
//!
//! Rules this adapter holds to:
//! * Capture only reads. A server that does not prove the required version,
//!   accept the key and identify itself is refused, and one that is already
//!   paused belongs to another controller: it is neither paused nor woken.
//! * The intent to pause or wake, with the exact server it targets, is
//!   checkpointed before the request is sent.
//! * A hold counts only once the server itself reports paused, nothing
//!   loaded and nothing loading. HTTP 200 alone proves nothing.
//! * `/wake` is sent only to the server this journal paused, and only while
//!   it still reports the hold. A restarted server never inherits it.

use std::cell::{Cell, RefCell};
use std::time::Duration;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use super::basalt_api::{Client, Fault, MINIMUM_VERSION, Pause, Status, Version, Wake};
use super::config::CustomProfile;
use super::native::WindowsEngineOs;
use super::session::{ClaimBoundary, Clock, DRAIN_BUDGET, PAYLOAD_VERSION, SystemClock};
use crate::coordinator::{Outcome, Planned, Runtime};
use crate::custom_engine::ROUTE;
use crate::discovery::Game;
use crate::provider::{Draining, Guarantee, InferenceBusy, Kind, ManualRetryRequired};
use crate::recovery::{Binding, Entry, Intent};

/// Adapter-owned payload version. Bumped only alongside a migration.
const VERSION: u32 = 1;
/// How often a draining or starting server is asked again.
const DRAIN_RETRY: Duration = Duration::from_secs(2);
/// Upper bound for the growing wait between failed releases.
const MAX_WAKE_RETRY: Duration = Duration::from_secs(300);
/// Unanswered checks in a row before a held server stops counting as held.
const MAX_SILENT_CHECKS: u32 = 3;

/// The canonical binding for an engine held through its API.
pub fn hold_binding(id: &str) -> Binding {
    Binding {
        id: id.into(),
        kind: Kind::Custom,
        endpoint: ROUTE.into(),
        configured_endpoint: ROUTE.into(),
        payload_version: PAYLOAD_VERSION,
        guarantee: Guarantee::SupportedFields,
    }
}

/// Read-only process evidence. Deliberately without any way to stop, start
/// or signal a process.
pub trait HoldOs {
    /// Process ids listening on a local port.
    fn endpoint_owners(&mut self, port: u16) -> Result<Vec<u32>>;
    /// Whether the process seen as `pid` at `observed_at` (Unix seconds) is
    /// provably gone. Unreadable processes are not gone.
    fn process_gone(&mut self, pid: u32, observed_at: u64) -> bool;
}
impl HoldOs for WindowsEngineOs {
    fn endpoint_owners(&mut self, port: u16) -> Result<Vec<u32>> {
        crate::process_session::native::listener_owners(port)
    }
    fn process_gone(&mut self, pid: u32, observed_at: u64) -> bool {
        crate::process_session::native::pid_gone(pid, observed_at)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HoldStage {
    /// Nothing listened at capture; there is nothing to hold or release.
    Absent,
    /// Another controller already held the server; it is only watched.
    Foreign,
    /// Server identified; no request to change it was sent.
    Captured,
    /// Pause checkpointed; it may or may not have been applied.
    PauseIntent,
    /// The server reported paused with nothing loaded.
    Held,
    /// Wake checkpointed; the hold stands until the server says otherwise.
    WakeIntent,
    /// The server reported that it accepts requests again.
    Released,
    /// The hold ended without this adapter's wake, for example because the
    /// server restarted. Nothing is owed.
    Lost,
}

/// How a hold ended before GamePause released it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GapReason {
    /// The server restarted, so the new process never had the hold.
    Restarted,
    /// The server stopped.
    Stopped,
    /// Another client woke the same server.
    Released,
    /// The server still reported the hold but loaded a model.
    Loaded,
}
impl GapReason {
    fn text(self) -> &'static str {
        match self {
            Self::Restarted => "the server restarted",
            Self::Stopped => "the server stopped",
            Self::Released => "another client released the hold",
            Self::Loaded => "the server loaded a model during the hold",
        }
    }
}

/// One observed server process.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Instance {
    pub engine: String,
    /// The server's own start time; the authoritative identity.
    pub started: u64,
    pub loaded: bool,
    pub already_paused: bool,
    /// The listening process, used only to tell "gone" from "not answering".
    pub pid: u32,
    /// Unix seconds when this was observed.
    pub observed_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HoldSnapshot {
    pub version: u32,
    pub provider_id: String,
    /// Normalized local address of the captured server.
    pub endpoint: String,
    pub stage: HoldStage,
    /// The server at capture. Never replaced once recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<Instance>,
    /// The server the current hold was requested from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<Instance>,
    /// How many times a hold ended before GamePause released it.
    pub gaps: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_gap: Option<GapReason>,
    /// Whether a model was loaded when the release was verified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loaded_after_wake: Option<bool>,
    pub pause_complete: bool,
}
impl HoldSnapshot {
    /// A hold this session applied, or may have applied, still stands.
    pub fn held(&self) -> bool {
        matches!(
            self.stage,
            HoldStage::PauseIntent | HoldStage::Held | HoldStage::WakeIntent
        )
    }
    /// This session paused the server, and the pause stands or was released
    /// by GamePause.
    pub fn applied(&self) -> bool {
        self.held() || self.stage == HoldStage::Released
    }
    pub fn units(&self) -> usize {
        2
    }
    /// Nothing is left to release.
    pub fn restore_finished(&self) -> bool {
        !self.held()
    }
    pub fn begin(&mut self) {
        self.pause_complete = false;
    }
    pub fn validate(&self) -> Result<()> {
        if self.version != VERSION {
            bail!("Unsupported Basalt hold payload version; recovery retained");
        }
        if self.provider_id.is_empty()
            || crate::config::normalized_endpoint(&self.endpoint)
                .ok()
                .as_deref()
                != Some(self.endpoint.as_str())
            || [&self.original, &self.held]
                .into_iter()
                .flatten()
                .any(|instance| instance.started == 0 || Version::parse(&instance.engine).is_none())
        {
            bail!("Invalid Basalt hold identity; recovery retained");
        }
        let consistent = match self.stage {
            HoldStage::Absent => self.original.is_none() && self.held.is_none(),
            HoldStage::Foreign | HoldStage::Lost => self.original.is_some(),
            HoldStage::Captured => self.original.is_some() && self.held.is_none(),
            HoldStage::PauseIntent
            | HoldStage::Held
            | HoldStage::WakeIntent
            | HoldStage::Released => self.original.is_some() && self.held.is_some(),
        };
        if !consistent
            || (self.pause_complete
                && !matches!(
                    self.stage,
                    HoldStage::Absent | HoldStage::Foreign | HoldStage::Held | HoldStage::Lost
                ))
            || (self.gaps == 0) != self.last_gap.is_none()
        {
            bail!("Inconsistent Basalt hold progress; recovery retained");
        }
        Ok(())
    }
    pub fn validate_transition(&self, new: &Self) -> Result<()> {
        if self.version != new.version
            || self.provider_id != new.provider_id
            || self.endpoint != new.endpoint
            || new.gaps < self.gaps
            || (self.original.is_some() && self.original != new.original)
            // A hold may only ever move to a server it was requested from.
            || (self.held != new.held
                && !matches!(new.stage, HoldStage::PauseIntent | HoldStage::Held))
        {
            bail!("Basalt hold evidence changed unexpectedly; recovery retained");
        }
        new.validate()
    }
    fn lose(&mut self, reason: GapReason) {
        self.stage = HoldStage::Lost;
        self.gap(reason);
    }
    fn gap(&mut self, reason: GapReason) {
        self.pause_complete = false;
        self.gaps = self.gaps.saturating_add(1);
        self.last_gap = Some(reason);
    }
    pub fn note(&self) -> String {
        let state = match self.stage {
            HoldStage::Absent => "Basalt was not running; nothing to hold.",
            HoldStage::Foreign => {
                "Held by another controller; GamePause neither paused it nor will wake it."
            }
            HoldStage::Held => "Held through its API; new requests are refused until release.",
            HoldStage::Lost if self.pause_complete => {
                "The server is not running; it will be held if it returns."
            }
            HoldStage::Released if self.loaded_after_wake == Some(false) => {
                "Accepting requests; the model loads with the next request."
            }
            _ => "",
        };
        let gap = self.last_gap.map_or_else(String::new, |reason| {
            format!(
                "Protection gap: the hold ended early {} time(s), last because {}.",
                self.gaps,
                reason.text()
            )
        });
        [state, &gap]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[derive(Debug)]
enum Operation {
    /// Send the checkpointed pause, then verify it.
    Pause,
    /// The server already reports the hold; only verify it.
    Verify,
    /// Pause is complete without any request.
    Settle,
    /// Send the checkpointed wake, then verify it.
    Wake,
    /// Nothing is owed.
    Finish,
}
pub struct HoldWork {
    snapshot: HoldSnapshot,
    operation: Operation,
}

/// What a fresh look at the server found.
enum Look {
    Server(Box<Status>, u32),
    /// Nothing answers and the process is provably gone.
    Gone,
}

pub struct HoldAdapter<O = WindowsEngineOs, C = SystemClock> {
    os: O,
    clock: C,
    binding: Binding,
    client: Client,
    claims: Box<dyn ClaimBoundary>,
    profile: CustomProfile,
    drain_deadline: Cell<Option<Duration>>,
    wake_failures: Cell<u32>,
    silent_checks: u32,
    /// What the last check between units saw; never durable evidence.
    watch_note: RefCell<String>,
    events: Vec<String>,
}
impl HoldAdapter {
    pub fn new(
        binding: Binding,
        profile: CustomProfile,
        claims: Box<dyn ClaimBoundary>,
    ) -> Result<Self> {
        Self::with_parts(
            WindowsEngineOs,
            SystemClock::default(),
            binding,
            profile,
            claims,
        )
    }
}
impl<O: HoldOs, C: Clock> HoldAdapter<O, C> {
    pub fn with_parts(
        os: O,
        clock: C,
        binding: Binding,
        profile: CustomProfile,
        claims: Box<dyn ClaimBoundary>,
    ) -> Result<Self> {
        profile.validate_enabled()?;
        if !profile.holds_through_api() || binding != hold_binding(&binding.id) {
            bail!("Invalid Basalt hold configuration");
        }
        Ok(Self {
            os,
            clock,
            binding,
            client: Client::new(&profile)?,
            claims,
            profile,
            drain_deadline: Cell::new(None),
            wake_failures: Cell::new(0),
            silent_checks: 0,
            watch_note: RefCell::new(String::new()),
            events: Vec::new(),
        })
    }
    /// A saved key or timeout may change while a hold is owed; the server's
    /// address may not.
    pub fn reconfigure(&mut self, profile: &CustomProfile) -> Result<()> {
        if *profile == self.profile {
            return Ok(());
        }
        profile.validate_enabled()?;
        let client = Client::new(profile)?;
        if !profile.holds_through_api() || client.endpoint() != self.client.endpoint() {
            bail!("Basalt's address changed while its hold is pending; recovery retained");
        }
        self.client = client;
        self.profile = profile.clone();
        Ok(())
    }
    /// Protection-gap messages since the last call, for the worker log.
    pub fn take_events(&mut self) -> Vec<String> {
        std::mem::take(&mut self.events)
    }

    fn report_gap(&mut self, reason: GapReason) {
        self.events.push(format!(
            "{}: protection gap: {}",
            self.profile.name,
            reason.text()
        ));
    }
    fn instance(&self, status: &Status, pid: u32) -> Result<Instance> {
        let engine = match self.client.version(status)? {
            Some(version) if version >= MINIMUM_VERSION => version,
            Some(version) => bail!(
                "Basalt {version} is too old for API holds; version {MINIMUM_VERSION} or later is required"
            ),
            None => bail!(
                "Basalt did not report its version; API holds require version {MINIMUM_VERSION} or later. If it is new enough, load a model once"
            ),
        };
        Ok(Instance {
            engine: engine.to_string(),
            started: status.started,
            loaded: status.residency.loaded,
            already_paused: status.residency.paused,
            pid,
            observed_at: unix_now(),
        })
    }
    /// The one process that would receive the API key, or a fault.
    fn listener(&mut self) -> std::result::Result<u32, Fault> {
        match self.os.endpoint_owners(self.client.port()).as_deref() {
            Ok([pid]) => Ok(*pid),
            Ok([]) => Err(Fault::NotListening),
            _ => Err(Fault::Listener),
        }
    }
    fn status(&mut self) -> std::result::Result<(Status, u32), Fault> {
        let pid = self.listener()?;
        let status = self.client.status()?;
        // The answer belongs to this process only if it still listens.
        if self.listener()? != pid {
            return Err(Fault::Listener);
        }
        Ok((status, pid))
    }
    fn look(&mut self, last: Option<&Instance>) -> Result<Look> {
        match self.status() {
            Ok((status, pid)) => Ok(Look::Server(Box::new(status), pid)),
            Err(Fault::NotListening)
                if last.is_none_or(|last| self.os.process_gone(last.pid, last.observed_at)) =>
            {
                Ok(Look::Gone)
            }
            Err(fault) => Err(fault.into()),
        }
    }

    fn plan_pause(&mut self, snapshot: &mut HoldSnapshot) -> Result<Operation> {
        if snapshot.stage == HoldStage::Foreign {
            return Ok(Operation::Settle);
        }
        let last = snapshot.held.clone().or_else(|| snapshot.original.clone());
        let (status, pid) = match self.look(last.as_ref())? {
            Look::Server(status, pid) => (status, pid),
            Look::Gone => {
                if snapshot.stage == HoldStage::Held {
                    snapshot.lose(GapReason::Stopped);
                    self.report_gap(GapReason::Stopped);
                } else if snapshot.stage != HoldStage::Absent {
                    snapshot.stage = HoldStage::Lost;
                }
                return Ok(Operation::Settle);
            }
        };
        let same = snapshot
            .held
            .as_ref()
            .is_some_and(|held| status.same_server(held.started));
        if same && snapshot.held() && status.residency.paused {
            if snapshot.stage == HoldStage::Held && status.residency.held() {
                return Ok(Operation::Verify);
            }
            snapshot.stage = HoldStage::PauseIntent;
            return Ok(Operation::Pause);
        }
        // Whatever is found now has no hold of ours. Adopt it, unless it is
        // too old to hold or belongs to another controller.
        let instance = self.instance(&status, pid)?;
        if snapshot.stage == HoldStage::Held {
            let reason = if same {
                GapReason::Released
            } else {
                GapReason::Restarted
            };
            snapshot.gap(reason);
            self.report_gap(reason);
        }
        if snapshot.original.is_none() {
            snapshot.original = Some(instance.clone());
        }
        snapshot.loaded_after_wake = None;
        if instance.already_paused {
            snapshot.stage = HoldStage::Foreign;
            return Ok(Operation::Settle);
        }
        if !same {
            snapshot.held = Some(instance);
        }
        snapshot.stage = HoldStage::PauseIntent;
        Ok(Operation::Pause)
    }

    fn plan_restore(&mut self, snapshot: &mut HoldSnapshot) -> Result<Operation> {
        if snapshot.restore_finished() {
            return Ok(Operation::Finish);
        }
        let held = snapshot.held.clone();
        let confirmed = snapshot.stage == HoldStage::Held;
        let ended = match self.look(held.as_ref())? {
            Look::Gone => GapReason::Stopped,
            Look::Server(status, _)
                if !held.is_some_and(|held| status.same_server(held.started)) =>
            {
                GapReason::Restarted
            }
            Look::Server(status, _) if status.residency.paused => {
                snapshot.stage = HoldStage::WakeIntent;
                return Ok(Operation::Wake);
            }
            Look::Server(status, _) => {
                if confirmed {
                    snapshot.gap(GapReason::Released);
                    self.report_gap(GapReason::Released);
                }
                snapshot.loaded_after_wake = Some(status.residency.loaded);
                snapshot.stage = HoldStage::Released;
                return Ok(Operation::Finish);
            }
        };
        // Another server process, or none: never wake it for the old hold.
        if confirmed {
            snapshot.lose(ended);
            self.report_gap(ended);
        } else {
            snapshot.stage = HoldStage::Lost;
        }
        Ok(Operation::Finish)
    }

    /// Admission is closed, but the GPU may still be in use.
    fn draining(&mut self, why: &str) -> anyhow::Error {
        let counts = self
            .status()
            .ok()
            .and_then(|(status, _)| Some((status.running?, status.queued?)))
            .map_or_else(String::new, |(running, queued)| {
                format!(" ({running} running, {queued} queued)")
            });
        let name = &self.profile.name;
        let now = self.clock.now();
        let deadline = self.drain_deadline.get().unwrap_or(now + DRAIN_BUDGET);
        self.drain_deadline.set(Some(deadline));
        if now >= deadline {
            self.drain_deadline.set(None);
            return ManualRetryRequired(format!(
                "{name} did not finish its work within {} seconds{counts}. It refuses new requests but may still use the GPU. Use Pause AI to try again",
                DRAIN_BUDGET.as_secs()
            ))
            .into();
        }
        Draining::error(format!(
            "{name} is draining{counts}: {why}; the GPU is not free yet"
        ))
    }

    fn verify_hold(&mut self, snapshot: &mut HoldSnapshot) -> Result<()> {
        let health = self.client.health()?;
        if !health.paused {
            bail!("Basalt's state is unknown: it accepted the pause but does not report it");
        }
        if !health.held() {
            return Err(self.draining("a model is still loaded"));
        }
        // `/health` carries no identity, so confirm who gave that answer.
        let (status, _) = self.status()?;
        if !snapshot
            .held
            .as_ref()
            .is_some_and(|held| status.same_server(held.started))
        {
            bail!("Basalt restarted while it was being paused");
        }
        if !status.residency.held() {
            return Err(self.draining("a model is still loaded"));
        }
        self.drain_deadline.set(None);
        self.silent_checks = 0;
        self.watch_note.take();
        snapshot.stage = HoldStage::Held;
        snapshot.pause_complete = true;
        Ok(())
    }

    /// Where the server's own account of a failure is.
    fn server_log(&self) -> String {
        if self.profile.managed_start.enabled {
            format!(
                "Server log: {} in the data folder",
                crate::supervisor::log_name(&self.binding.id)
            )
        } else {
            "The server's own log has the details".into()
        }
    }
    fn wake(&mut self, snapshot: &mut HoldSnapshot) -> Result<()> {
        self.listener()?;
        match self.client.wake() {
            Ok(Wake::Busy) => {
                bail!("Basalt is busy and kept its hold; release will be tried again")
            }
            Ok(Wake::Failed(why)) => {
                bail!("the model did not load: {why}. {}", self.server_log())
            }
            Err(fault @ (Fault::Refused(_) | Fault::NoRoute | Fault::Key)) => {
                return Err(fault.into());
            }
            // A missing or unclear answer is settled by the server's state.
            Ok(Wake::Awake) | Err(_) => (),
        }
        let (status, _) = self.status()?;
        if !snapshot
            .held
            .as_ref()
            .is_some_and(|held| status.same_server(held.started))
        {
            bail!("Basalt restarted while it was being released");
        }
        if status.residency.paused {
            bail!(
                "Basalt still reports its hold after the release request; release will be tried again"
            );
        }
        snapshot.loaded_after_wake = Some(status.residency.loaded);
        snapshot.stage = HoldStage::Released;
        self.wake_failures.set(0);
        Ok(())
    }

    /// One read-only check while a pause is in effect. Returns the updated
    /// payload when the hold no longer protects the GPU, so the caller can
    /// persist that and pause again at once.
    pub fn watch(&mut self, snapshot: &HoldSnapshot) -> Option<HoldSnapshot> {
        if !snapshot.pause_complete {
            return None;
        }
        let mut lost = snapshot.clone();
        match snapshot.stage {
            HoldStage::Held => (),
            // A server GamePause may start is expected to appear; any other
            // that was absent at capture stays outside this session.
            HoldStage::Absent if !self.profile.managed_start.enabled => return None,
            HoldStage::Lost | HoldStage::Absent => {
                // The server was down. Anything listening again needs a pause.
                return (self.listener() != Err(Fault::NotListening)).then(|| {
                    lost.pause_complete = false;
                    lost
                });
            }
            HoldStage::Foreign => {
                let released = self
                    .status()
                    .is_ok_and(|(status, _)| !status.residency.paused);
                self.watch_note.replace(if released {
                    "The other controller released its hold; GamePause is not holding this server."
                        .into()
                } else {
                    String::new()
                });
                return None;
            }
            _ => return None,
        }
        let held = snapshot.held.as_ref()?;
        let reason = match self.look(Some(held)) {
            Ok(Look::Gone) => GapReason::Stopped,
            Ok(Look::Server(status, _)) if !status.same_server(held.started) => {
                GapReason::Restarted
            }
            Ok(Look::Server(status, _)) if !status.residency.paused => GapReason::Released,
            Ok(Look::Server(status, _)) if !status.residency.held() => GapReason::Loaded,
            Ok(Look::Server(..)) => {
                self.silent_checks = 0;
                self.watch_note.take();
                return None;
            }
            Err(error) => {
                self.silent_checks += 1;
                self.watch_note
                    .replace(format!("The hold could not be checked: {error:#}."));
                if self.silent_checks < MAX_SILENT_CHECKS {
                    return None;
                }
                self.silent_checks = 0;
                lost.pause_complete = false;
                return Some(lost);
            }
        };
        if reason == GapReason::Loaded {
            // Same hold, same server: it only has to unload again.
            lost.gap(reason);
            lost.stage = HoldStage::PauseIntent;
        } else {
            lost.lose(reason);
        }
        self.report_gap(reason);
        Some(lost)
    }
}
impl<O: HoldOs, C: Clock> Runtime for HoldAdapter<O, C> {
    type Payload = HoldSnapshot;
    type Work = HoldWork;

    fn capture(&mut self, binding: &Binding, _: &[Game]) -> Result<Entry<HoldSnapshot>> {
        if *binding != self.binding {
            bail!("Basalt hold binding mismatch; control refused");
        }
        self.claims.claim(binding, &self.profile)?;
        let mut snapshot = HoldSnapshot {
            version: VERSION,
            provider_id: binding.id.clone(),
            endpoint: self.client.endpoint().into(),
            stage: HoldStage::Absent,
            original: None,
            held: None,
            gaps: 0,
            last_gap: None,
            loaded_after_wake: None,
            pause_complete: false,
        };
        if let Look::Server(status, pid) = self.look(None)? {
            let instance = self.instance(&status, pid)?;
            snapshot.stage = if instance.already_paused {
                HoldStage::Foreign
            } else {
                HoldStage::Captured
            };
            snapshot.original = Some(instance);
        }
        snapshot.validate()?;
        Ok(Entry {
            binding: binding.clone(),
            payload: snapshot,
            restore_complete: false,
        })
    }
    fn validate(&self, entry: &Entry<HoldSnapshot>, _: &[Game]) -> Result<()> {
        if entry.binding != self.binding || entry.payload.endpoint != self.client.endpoint() {
            bail!("Basalt's address changed while its hold is pending; recovery retained");
        }
        validate_entry(entry)
    }
    fn validate_transition(&self, old: &HoldSnapshot, new: &HoldSnapshot) -> Result<()> {
        old.validate_transition(new)
    }
    fn begin(&self, payload: &mut HoldSnapshot, _: Intent) -> Result<()> {
        payload.begin();
        self.drain_deadline.set(None);
        self.wake_failures.set(0);
        Ok(())
    }
    fn complete(&self, payload: &HoldSnapshot, intent: Intent) -> bool {
        intent == Intent::Pause && payload.pause_complete
    }
    fn note(&self, payload: &HoldSnapshot) -> String {
        let note = payload.note();
        let seen = self.watch_note.borrow();
        if !payload.pause_complete || seen.is_empty() {
            note
        } else {
            format!("{note} {seen}")
        }
    }
    fn retry_delay(&self, _: &Binding, error: &anyhow::Error, usual: Duration) -> Duration {
        if error.downcast_ref::<Fault>() == Some(&Fault::Starting)
            || error.downcast_ref::<InferenceBusy>().is_some()
        {
            return DRAIN_RETRY.min(usual);
        }
        let doublings = self.wake_failures.get().saturating_sub(1).min(8);
        usual
            .saturating_mul(1 << doublings)
            .min(MAX_WAKE_RETRY.max(usual))
    }
    fn plan(
        &mut self,
        entry: &Entry<HoldSnapshot>,
        intent: Intent,
    ) -> Result<Planned<HoldSnapshot, HoldWork>> {
        self.validate(entry, &[])?;
        self.claims.claim(&self.binding, &self.profile)?;
        let mut snapshot = entry.payload.clone();
        snapshot.pause_complete = false;
        let operation = match intent {
            Intent::Reconcile => bail!("Basalt control requires a reconciled direction"),
            Intent::Pause => self.plan_pause(&mut snapshot)?,
            Intent::Restore => self.plan_restore(&mut snapshot)?,
        };
        Ok(Planned {
            checkpoint: snapshot.clone(),
            work: HoldWork {
                snapshot,
                operation,
            },
        })
    }
    fn execute(&mut self, binding: &Binding, work: HoldWork) -> Result<Outcome<HoldSnapshot>> {
        if *binding != self.binding {
            bail!("Basalt hold binding mismatch; control refused");
        }
        let HoldWork {
            mut snapshot,
            operation,
        } = work;
        let restore_complete = matches!(operation, Operation::Wake | Operation::Finish);
        match operation {
            Operation::Settle => snapshot.pause_complete = true,
            Operation::Finish => (),
            Operation::Verify => self.verify_hold(&mut snapshot)?,
            Operation::Pause => {
                self.listener()?;
                match self.client.pause()? {
                    Pause::Busy => {
                        return Err(self.draining("it is finishing requests it already accepted"));
                    }
                    Pause::Unloaded => self.verify_hold(&mut snapshot)?,
                }
            }
            Operation::Wake => {
                let result = self.wake(&mut snapshot);
                if result.is_err() {
                    self.wake_failures
                        .set(self.wake_failures.get().saturating_add(1));
                }
                result?;
            }
        }
        Ok(Outcome {
            payload: snapshot,
            restore_complete,
        })
    }
}

/// Rules for a journal entry that hold without an adapter.
pub fn validate_entry(entry: &Entry<HoldSnapshot>) -> Result<()> {
    entry.payload.validate()?;
    if entry.payload.provider_id != entry.binding.id
        || entry.binding != hold_binding(&entry.binding.id)
        || (entry.restore_complete
            && (entry.payload.pause_complete || !entry.payload.restore_finished()))
    {
        bail!("Basalt hold binding/progress mismatch; recovery retained");
    }
    Ok(())
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests;
