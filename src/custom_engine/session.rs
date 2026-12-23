//! Checkpointed custom-engine adapter (ticket-05).
//!
//! The custom-engine facade owns the typed profile, the exact-identity process
//! boundary and the bounded read-only probe. This module wires them into the
//! coordinator's checkpointed [`Runtime`] contract so one user-configured local
//! engine can be paused and restored without losing its captured evidence
//! across a crash or an application restart.
//!
//! Rules this adapter holds to:
//! * Capture is read-only. It validates the profile and binding, acquires
//!   ownership, observes the exact target and configured listener, validates
//!   the launcher and stop command, and seals immutable evidence. Nothing is
//!   mutated.
//! * `StopIntent` and `StartIntent` are checkpointed before their effect is
//!   dispatched, so a crash between checkpoint and effect leaves a recoverable
//!   stage instead of a silent gap.
//! * Direction changes (`begin`) and retries (`retry`) preserve durable stage
//!   and receipt evidence so an uncertain stop or launch is reconciled against
//!   live OS state rather than silently repeated.
//! * Busy is a deferred decision: [`InferenceBusy`] holds the pause within the
//!   drain budget; [`ManualRetryRequired`] surfaces uncertainty only the user
//!   can resolve. A probe failure is never idle and never falls back to
//!   unmonitored interruption or force termination.
//! * No sleeps happen inside the adapter. Deadlines use an injectable
//!   monotonic [`Clock`] re-checked across coordinator steps.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::coordinator::{Outcome, Planned, Runtime};
use crate::custom_engine::ROUTE;
use crate::discovery::Game;
use crate::process_session::{Found, open, open_value, same_launch, seal, seal_value};
use crate::provider::{Guarantee, InferenceBusy, Kind, ManualRetryRequired};
use crate::recovery::{Binding, Entry, Intent};

use super::config::{CustomProfile, StopMethod};
use super::launch::LauncherEvidence;
use super::probe::{BusyObservation, Probe, ProbeCategory, ReadyObservation};
use super::target::{
    Captured, Confirmation, EngineOs, Helper, HelperState, Observation, StopResult, capture_target,
    confirm_stop, pid_in_tree, same_instance, stop_target,
};

/// Adapter-owned payload version. Bumped only alongside a migration.
pub const VERSION: u32 = 1;
/// Binding payload version a custom provider must carry.
pub const PAYLOAD_VERSION: u32 = 1;
/// Default drain budget: how long a busy or unobservable engine is waited for
/// from the first relevant probe before pausing is surfaced as manual attention.
pub const DRAIN_BUDGET: Duration = Duration::from_secs(60);

/// Construct the canonical binding for a custom engine provider ID.
pub fn binding(id: &str) -> Binding {
    Binding {
        id: id.into(),
        kind: Kind::Custom,
        endpoint: ROUTE.into(),
        configured_endpoint: ROUTE.into(),
        payload_version: PAYLOAD_VERSION,
        guarantee: Guarantee::ProcessRelaunch,
    }
}

/// Injectable monotonic clock so drain, stop and startup budgets can be tested
/// deterministically without sleeping.
pub trait Clock {
    fn now(&self) -> Duration;
}

/// Production monotonic clock anchored when the adapter is created.
pub struct SystemClock {
    start: Instant,
}
impl Default for SystemClock {
    fn default() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}
impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.start.elapsed()
    }
}

/// Ownership acquisition boundary. Capture and mutations must hold ownership
/// before touching processes or listeners; injected so tests can stand in for
/// the shared cross-process claim store.
pub trait ClaimBoundary: Send {
    fn claim(&self, binding: &Binding, profile: &CustomProfile) -> Result<()>;
}

/// Fail-closed ownership boundary used until real shared claims are installed.
pub struct RefuseClaims;
impl ClaimBoundary for RefuseClaims {
    fn claim(&self, _binding: &Binding, _profile: &CustomProfile) -> Result<()> {
        bail!("Custom-engine ownership claims are not wired; control refused");
    }
}

/// Permissive claim boundary for isolated unit tests only.
pub struct NoClaims;
impl ClaimBoundary for NoClaims {
    fn claim(&self, _binding: &Binding, _profile: &CustomProfile) -> Result<()> {
        Ok(())
    }
}

/// Adapter lifecycle stage for one custom engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stage {
    /// The target was absent at capture; there is no restore obligation.
    Absent,
    /// Exact target identity captured; stop not yet dispatched.
    Captured,
    /// Stop intent checkpointed before dispatch.
    StopIntent,
    /// Stop dispatched; absence not yet confirmed.
    StopDispatched,
    /// Original confirmed gone; the pause may complete.
    StoppedVerified,
    /// Start intent checkpointed before the launcher is created.
    StartIntent,
    /// Launcher dispatched (or existing matching process found); readiness pending.
    StartDispatched,
    /// Engine verified running (and ready if a readiness probe is configured).
    ReadyVerified,
}

/// Process receipt persisted at dispatch so a crash cannot lose the PID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub pid: u32,
    pub created_at: u64,
}

/// A verified engine instance observed after restoration (or confirmed still
/// running when no stop was issued).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replacement {
    pub pid: u32,
    pub created_at: u64,
    pub path: String,
}

/// Sealed, checkpointed state of one custom engine. Every field except the
/// mutable progress (`stage`, `pause_complete`, `launch_receipt`,
/// `stop_receipt`, `replacement`) is immutable evidence captured once and
/// never changed by a transition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub version: u32,
    pub provider_id: String,
    /// Absolute path of the actual engine executable, not a launcher.
    pub target_exe: String,
    /// Sealed [`CustomProfile`], including probe config and bearer reference.
    pub sealed_profile: String,
    /// Exact captured target identity. Zero only when the target was absent.
    pub original_pid: u32,
    pub original_created_at: u64,
    /// Sealed original `Launch` for matching a replacement; empty when absent.
    pub sealed_launch: String,
    /// Sealed stop method that must stop this instance.
    pub sealed_stop: String,
    /// Sealed launcher evidence used to verify the launcher at restore; empty when absent.
    pub sealed_evidence: String,
    /// Sealed stop-command evidence when stop method is `Command`; empty otherwise.
    pub sealed_stop_evidence: String,
    /// Launcher receipt, present once a restore launch has been dispatched.
    pub launch_receipt: Option<Receipt>,
    /// Stop-command receipt, present once a stop command has been dispatched.
    pub stop_receipt: Option<Receipt>,
    /// Verified engine observed after restoration.
    pub replacement: Option<Replacement>,
    /// Verified descendants journaled for tree-scoped termination, verified
    /// absent before `StoppedVerified` is claimed.
    pub captured_descendants: Vec<Replacement>,
    pub stage: Stage,
    pub pause_complete: bool,
}

fn check_sealed(value: &str, what: &str) -> Result<()> {
    if value.is_empty() {
        bail!("Custom-engine snapshot is missing its sealed {what}");
    }
    if !value.len().is_multiple_of(2) || !value.bytes().all(|c| c.is_ascii_hexdigit()) {
        bail!("Custom-engine snapshot's sealed {what} is not valid hex");
    }
    Ok(())
}

impl Snapshot {
    /// Whether this snapshot captured an actual running engine obligation.
    pub fn held(&self) -> bool {
        self.stage != Stage::Absent
    }

    /// Upper bound on coordinator units needed to complete one pass.
    pub fn units(&self) -> usize {
        if self.stage == Stage::Absent { 1 } else { 6 }
    }

    /// Whether restoration reached a verified terminal stage.
    pub fn restore_finished(&self) -> bool {
        matches!(self.stage, Stage::Absent | Stage::ReadyVerified)
    }

    /// Prepare durable state for a direction change without erasing durable
    /// progress, receipts, or immutable evidence.
    pub fn begin(&mut self, _intent: Intent) {
        self.pause_complete = false;
    }

    /// Structural validation of a captured or loaded snapshot.
    pub fn validate(&self) -> Result<()> {
        if self.version != VERSION {
            bail!(
                "Unsupported custom-engine snapshot version {}",
                self.version
            );
        }
        if self.provider_id.is_empty() {
            bail!("Custom-engine snapshot is missing its provider id");
        }
        if self.target_exe.is_empty() {
            bail!("Custom-engine snapshot is missing its target executable");
        }
        check_sealed(&self.sealed_profile, "profile")?;
        check_sealed(&self.sealed_stop, "stop method")?;
        match self.stage {
            Stage::Absent => {
                if self.original_pid != 0 || self.original_created_at != 0 {
                    bail!("An absent custom engine must not carry an original identity");
                }
                if !self.sealed_launch.is_empty()
                    || !self.sealed_evidence.is_empty()
                    || !self.sealed_stop_evidence.is_empty()
                {
                    bail!("An absent custom engine must not carry launch or stop evidence");
                }
                if self.launch_receipt.is_some()
                    || self.stop_receipt.is_some()
                    || self.replacement.is_some()
                    || !self.captured_descendants.is_empty()
                {
                    bail!(
                        "An absent custom engine must not carry dispatch receipts or replacement"
                    );
                }
            }
            _ => {
                if self.original_pid == 0 || self.original_created_at == 0 {
                    bail!("Custom-engine snapshot is missing its original identity");
                }
                check_sealed(&self.sealed_launch, "launch")?;
                check_sealed(&self.sealed_evidence, "launcher evidence")?;
                if !self.sealed_stop_evidence.is_empty() {
                    check_sealed(&self.sealed_stop_evidence, "stop command evidence")?;
                }
            }
        }
        if self.pause_complete && !matches!(self.stage, Stage::Absent | Stage::StoppedVerified) {
            bail!("pause_complete is set before the pause reached a terminal stage");
        }
        if self.stage == Stage::Captured
            && (self.launch_receipt.is_some()
                || self.stop_receipt.is_some()
                || self.replacement.is_some())
        {
            bail!("Captured stage must not carry dispatch receipts or replacement");
        }
        if matches!(
            self.stage,
            Stage::StopIntent | Stage::StopDispatched | Stage::StoppedVerified
        ) && self.launch_receipt.is_some()
        {
            bail!("Pause stage must not carry a launch receipt");
        }
        if self.stage == Stage::StoppedVerified && self.replacement.is_some() {
            bail!("StoppedVerified must not carry a live replacement");
        }
        if self.stage == Stage::ReadyVerified && self.replacement.is_none() {
            bail!("ReadyVerified requires a verified running instance");
        }
        Ok(())
    }

    /// Immutable evidence must survive every transition untouched, and stage
    /// transitions must follow the legal checkpoint graph.
    pub fn validate_transition(&self, new: &Self) -> Result<()> {
        if self.version != new.version
            || self.provider_id != new.provider_id
            || self.target_exe != new.target_exe
            || self.sealed_profile != new.sealed_profile
            || self.original_pid != new.original_pid
            || self.original_created_at != new.original_created_at
            || self.sealed_launch != new.sealed_launch
            || self.sealed_stop != new.sealed_stop
            || self.sealed_evidence != new.sealed_evidence
            || self.sealed_stop_evidence != new.sealed_stop_evidence
        {
            bail!("Custom-engine captured evidence changed across a transition");
        }
        let legal = matches!(
            (self.stage, new.stage),
            (Stage::Absent, Stage::Absent)
                | (
                    Stage::Captured,
                    Stage::Captured
                        | Stage::StopIntent
                        | Stage::StopDispatched
                        | Stage::ReadyVerified
                )
                | (
                    Stage::StopIntent,
                    Stage::StopIntent
                        | Stage::StopDispatched
                        | Stage::StoppedVerified
                        | Stage::ReadyVerified
                )
                | (
                    Stage::StopDispatched,
                    Stage::StopDispatched | Stage::StoppedVerified
                )
                | (
                    Stage::StoppedVerified,
                    Stage::StoppedVerified | Stage::StartIntent | Stage::StartDispatched
                )
                | (
                    Stage::StartIntent,
                    Stage::StartIntent | Stage::StartDispatched
                )
                | (
                    Stage::StartDispatched,
                    Stage::StartDispatched | Stage::ReadyVerified
                )
                | (
                    Stage::ReadyVerified,
                    Stage::ReadyVerified | Stage::StopIntent | Stage::StopDispatched
                )
        );
        if !legal {
            bail!(
                "Illegal custom-engine stage transition {:?} -> {:?}",
                self.stage,
                new.stage
            );
        }
        new.validate()?;
        Ok(())
    }

    /// The profile this snapshot was captured from.
    pub fn profile(&self) -> Result<CustomProfile> {
        open_value(&self.sealed_profile)
    }
}

/// Rebuild the active target instance (verified replacement when repausing,
/// otherwise original captured instance) together with the sealed original
/// `Launch`.
fn active_captured(snapshot: &Snapshot) -> Result<Captured> {
    if snapshot.stage == Stage::Absent {
        bail!("An absent custom engine has no captured instance");
    }
    let launch = open(&snapshot.sealed_launch)
        .context("The captured launch details cannot be read on this Windows account")?;
    let found = match &snapshot.replacement {
        Some(rep) => Found {
            pid: rep.pid,
            created_at: rep.created_at,
            parent: 0,
            path: rep.path.clone(),
        },
        None => Found {
            pid: snapshot.original_pid,
            created_at: snapshot.original_created_at,
            parent: 0,
            path: snapshot.target_exe.clone(),
        },
    };
    Ok(Captured { found, launch })
}

fn endpoint_port(profile: &CustomProfile) -> Result<Option<u16>> {
    let Some(endpoint) = &profile.endpoint else {
        return Ok(None);
    };
    let normalized = crate::config::normalized_endpoint(&endpoint.address)?;
    let port = normalized
        .rsplit_once(':')
        .and_then(|(_, port)| port.parse::<u16>().ok())
        .context("Custom engine endpoint has no valid port")?;
    Ok(Some(port))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operation {
    VerifyAbsentPause,
    DispatchStop,
    ReconcileStop,
    VerifyStop,
    VerifyOriginalRunning,
    ReconcileStopForRestore,
    DispatchLaunch,
    ReconcileStart,
    VerifyReady,
    VerifyRestore,
}

pub struct Work {
    snapshot: Snapshot,
    operation: Operation,
    intent: Intent,
}

pub struct Adapter<O, C = SystemClock> {
    pub os: O,
    clock: C,
    binding: Binding,
    profile: CustomProfile,
    claims: Box<dyn ClaimBoundary>,
    /// Stop-command receipt kept alive until its exit is confirmed.
    stop_helper: Option<Helper>,
    /// Launcher receipt kept alive so a still-running wrapper blocks duplicate launch.
    launch_helper: Option<Helper>,
    /// Explicit retry requested after a failure/deferral (never resets stage blindly).
    explicit_retry: Cell<bool>,
    /// Process-local proof that a checkpointed `StopIntent` deferred BEFORE calling OS stop.
    stop_not_issued: Cell<bool>,
    /// Process-local proof that a checkpointed `StartIntent` failed BEFORE calling OS launch.
    launch_not_issued: Cell<bool>,
    /// Monotonic drain deadline set on the first busy/unknown probe.
    drain_deadline: Cell<Option<Duration>>,
    /// Monotonic stop deadline set when a stop is dispatched.
    stop_deadline: Cell<Option<Duration>>,
    /// Monotonic startup deadline set when a restore is dispatched.
    startup_deadline: Cell<Option<Duration>>,
    /// Factual note surfaced after completion (e.g. external start while absent).
    runtime_note: RefCell<String>,
    /// The user stopped AI for updates; a program at the same path is accepted.
    updated: Cell<bool>,
}

impl<O: EngineOs> Adapter<O, SystemClock> {
    pub fn new(
        os: O,
        binding: Binding,
        profile: CustomProfile,
        claims: Box<dyn ClaimBoundary>,
    ) -> Result<Self> {
        Self::with_clock(os, SystemClock::default(), binding, profile, claims)
    }
}

impl<O: EngineOs, C: Clock> Adapter<O, C> {
    pub fn with_clock(
        os: O,
        clock: C,
        binding: Binding,
        profile: CustomProfile,
        claims: Box<dyn ClaimBoundary>,
    ) -> Result<Self> {
        if binding.kind != Kind::Custom
            || binding.guarantee != Guarantee::ProcessRelaunch
            || binding.payload_version != PAYLOAD_VERSION
            || binding.endpoint != ROUTE
            || binding.configured_endpoint != ROUTE
        {
            bail!("Invalid custom-engine adapter binding");
        }
        if profile.holds_through_api() {
            bail!("An API hold never uses the process adapter");
        }
        Ok(Self {
            os,
            clock,
            binding,
            profile,
            claims,
            stop_helper: None,
            launch_helper: None,
            explicit_retry: Cell::new(false),
            stop_not_issued: Cell::new(false),
            launch_not_issued: Cell::new(false),
            drain_deadline: Cell::new(None),
            stop_deadline: Cell::new(None),
            startup_deadline: Cell::new(None),
            runtime_note: RefCell::new(String::new()),
            updated: Cell::new(false),
        })
    }

    pub fn accept_updates(&self, accept: bool) {
        self.updated.set(accept);
    }

    /// The launcher is the captured one. After a stop for updates, a replaced
    /// program at the same path is too; a changed script still is not, because
    /// the command it runs is what recovery verifies.
    pub(super) fn same_launcher(
        &self,
        current: &LauncherEvidence,
        stored: &LauncherEvidence,
    ) -> bool {
        current.matches(stored)
            || (self.updated.get()
                && stored.fingerprint.content.is_none()
                && current.fingerprint.content.is_none()
                && current.launcher == stored.launcher
                && current.working_dir == stored.working_dir)
    }

    pub fn profile(&self) -> &CustomProfile {
        &self.profile
    }

    fn guard(&self, binding: &Binding) -> Result<()> {
        if *binding != self.binding {
            bail!("Custom-engine provider binding changed; recovery retained");
        }
        Ok(())
    }

    /// Ensure the immutable captured profile still matches the saved profile
    /// before executing any mutation or recovery step.
    fn guard_profile(&self, snapshot: &Snapshot) -> Result<()> {
        let captured = snapshot
            .profile()
            .context("Captured custom-engine profile cannot be opened on this Windows account")?;
        if captured != self.profile {
            bail!(
                "Custom-engine profile changed while recovery is pending; restore the original \
                 settings before continuing"
            );
        }
        Ok(())
    }

    /// Check configured endpoint listener ownership:
    /// - If `expected_root` is `Some(root)`: either no listener yet or every
    ///   listener belongs to `root` or a verified descendant in `root`'s tree.
    /// - If `expected_root` is `None`: no process may listen on the configured port.
    fn check_listener(&mut self, expected_root: Option<&Found>) -> Result<()> {
        let Some(port) = endpoint_port(&self.profile)? else {
            return Ok(());
        };
        let owners = self
            .os
            .listener_owners(port)
            .context("Configured endpoint listener ownership could not be verified")?;
        match expected_root {
            None => {
                if !owners.is_empty() {
                    bail!(
                        "Another process is listening on the configured endpoint port {port}; \
                         recovery retained"
                    );
                }
            }
            Some(root) => {
                for &owner in &owners {
                    if !pid_in_tree(&mut self.os, root, owner)? {
                        bail!(
                            "Port {port} is owned by a process outside the configured engine's \
                             process tree; check the endpoint port (control refused)"
                        );
                    }
                }
            }
        }
        Ok(())
    }

    /// Read-only busy gate. Only a provably idle engine (or an unmonitored
    /// engine with explicit permission) may proceed to stop.
    fn busy_gate(&mut self, root: &Found) -> Result<()> {
        if self.profile.busy.is_none() {
            if self.profile.allow_unmonitored_interrupt {
                return Ok(());
            }
            return Err(ManualRetryRequired(
                "The engine has no busy probe and unmonitored interrupts are not allowed; \
                 pause is deferred"
                    .into(),
            )
            .into());
        }
        let probe = Probe::new(&self.profile)?;
        let check = probe.busy_in_tree(&self.profile, &mut self.os, root);
        match check.observation {
            BusyObservation::Idle => {
                self.drain_deadline.set(None);
                Ok(())
            }
            BusyObservation::Busy => {
                if self.drain_expired() {
                    return Err(ManualRetryRequired(
                        "The engine stayed busy past the 60s drain budget; pause deferred".into(),
                    )
                    .into());
                }
                Err(InferenceBusy.into())
            }
            BusyObservation::Unknown(category) => {
                if self.drain_expired() {
                    return Err(ManualRetryRequired(format!(
                        "The engine's busy state could not be determined ({category:?}) within \
                         the 60s drain budget; resolve it manually before pausing"
                    ))
                    .into());
                }
                Err(InferenceBusy.into())
            }
            BusyObservation::Unmonitored => {
                if self.profile.allow_unmonitored_interrupt {
                    Ok(())
                } else {
                    Err(ManualRetryRequired(
                        "The engine has no busy probe and unmonitored interrupts are not allowed"
                            .into(),
                    )
                    .into())
                }
            }
        }
    }

    fn drain_expired(&self) -> bool {
        let now = self.clock.now();
        let deadline = match self.drain_deadline.get() {
            Some(deadline) => deadline,
            None => {
                let deadline = now + DRAIN_BUDGET;
                self.drain_deadline.set(Some(deadline));
                deadline
            }
        };
        if now >= deadline {
            self.drain_deadline.set(None);
            true
        } else {
            false
        }
    }

    fn stop_expired(&self) -> bool {
        let now = self.clock.now();
        let budget = Duration::from_secs(u64::from(self.profile.stop_timeout_secs));
        let deadline = match self.stop_deadline.get() {
            Some(deadline) => deadline,
            None => {
                let deadline = now + budget;
                self.stop_deadline.set(Some(deadline));
                deadline
            }
        };
        if now >= deadline {
            self.stop_deadline.set(None);
            true
        } else {
            false
        }
    }

    fn startup_expired(&self) -> bool {
        let now = self.clock.now();
        let budget = Duration::from_secs(u64::from(self.profile.startup_timeout_secs));
        let deadline = match self.startup_deadline.get() {
            Some(deadline) => deadline,
            None => {
                let deadline = now + budget;
                self.startup_deadline.set(Some(deadline));
                deadline
            }
        };
        if now >= deadline {
            self.startup_deadline.set(None);
            true
        } else {
            false
        }
    }

    /// Check whether a live process matches the captured original invocation
    /// and does not conflict on the configured endpoint.
    fn verify_matching_invocation(&mut self, found: &Found, captured: &Captured) -> Result<()> {
        let live_launch = self.os.launch_details(found).map_err(|e| {
            ManualRetryRequired(format!(
                "Running engine start details could not be read ({e:#}); manual resolution required"
            ))
        })?;
        if !same_launch(&live_launch, &captured.launch) {
            return Err(ManualRetryRequired(
                "A different engine invocation is running at the configured path; resolve \
                 manually before continuing"
                    .into(),
            )
            .into());
        }
        if let Err(err) = self.check_listener(Some(found)) {
            return Err(ManualRetryRequired(format!("{err:#}")).into());
        }
        Ok(())
    }

    /// Run readiness probe if configured, otherwise report `ProcessOnly`.
    fn probe_readiness(&mut self, root: &Found) -> Result<ReadyObservation> {
        if self.profile.ready.is_none() {
            return Ok(ReadyObservation::ProcessOnly);
        }
        let probe = Probe::new(&self.profile)?;
        Ok(probe
            .ready_in_tree(&self.profile, &mut self.os, root)
            .observation)
    }

    /// Execute `DispatchStop` with full mutation-boundary rechecks.
    fn execute_dispatch_stop(&mut self, snapshot: &mut Snapshot) -> Result<()> {
        self.guard_profile(snapshot)?;
        self.claims.claim(&self.binding, &self.profile)?;
        let captured = active_captured(snapshot)?;
        // Mutation-boundary observation: target must still be the exact instance.
        let live = match self.os.observe(&self.profile.target_exe)? {
            Observation::One(found) if same_instance(&found, &captured.found) => found,
            Observation::Absent => {
                self.stop_not_issued.set(true);
                return Err(ManualRetryRequired(
                    "The engine exited before GamePause issued a stop; resolve manually".into(),
                )
                .into());
            }
            Observation::One(_) => {
                self.stop_not_issued.set(true);
                return Err(ManualRetryRequired(
                    "A different engine instance is running; stop refused".into(),
                )
                .into());
            }
            Observation::Ambiguous(instances) => {
                self.stop_not_issued.set(true);
                return Err(ManualRetryRequired(format!(
                    "{} processes match the engine; stop refused",
                    instances.len()
                ))
                .into());
            }
            Observation::Unknown(reason) => {
                self.stop_not_issued.set(true);
                return Err(ManualRetryRequired(format!(
                    "The engine cannot be verified before stop: {reason}"
                ))
                .into());
            }
        };
        if let Err(err) = self.verify_matching_invocation(&live, &captured) {
            self.stop_not_issued.set(true);
            return Err(err);
        }
        // If a stop command is configured, verify its immutable fingerprint before running.
        if let Some(StopMethod::Command { path, working_dir }) = &self.profile.stop {
            let stored: LauncherEvidence = open_value(&snapshot.sealed_stop_evidence)
                .context("The stop command evidence cannot be read on this Windows account")?;
            let (_plan, current) = self
                .os
                .resolve_launcher(path, working_dir.as_deref())
                .map_err(|e| {
                    self.stop_not_issued.set(true);
                    ManualRetryRequired(format!(
                        "The stop command cannot be resolved ({e:#}); stop refused"
                    ))
                })?;
            if !current.matches(&stored) {
                self.stop_not_issued.set(true);
                return Err(ManualRetryRequired(
                    "The stop command changed since capture; resolve the change before pausing"
                        .into(),
                )
                .into());
            }
        }
        // Recheck busy state right at the mutation boundary.
        if let Err(err) = self.busy_gate(&live) {
            self.stop_not_issued.set(true);
            return Err(err);
        }
        // Record verified descendants before tree-scoped termination so
        // VerifyStop confirms every captured member actually exited.
        if matches!(self.profile.stop, Some(StopMethod::Terminate)) && self.profile.stop_descendants
        {
            let desc = self.os.descendants(&live).map_err(|e| {
                self.stop_not_issued.set(true);
                ManualRetryRequired(format!(
                    "Could not enumerate engine child processes before stop: {e:#}"
                ))
            })?;
            snapshot.captured_descendants = desc
                .into_iter()
                .map(|d| Replacement {
                    pid: d.pid,
                    created_at: d.created_at,
                    path: d.path,
                })
                .collect();
        }
        // Past all pre-dispatch checks: clear stop_not_issued before mutating.
        self.stop_not_issued.set(false);
        self.stop_helper = None;
        let stop_result = stop_target(&mut self.os, &self.profile, &captured)
            .map_err(|e| ManualRetryRequired(format!("{e:#}")))?;
        match stop_result {
            StopResult::AlreadyGone | StopResult::TerminateIssued => {
                snapshot.stage = Stage::StopDispatched;
            }
            StopResult::CommandIssued(helper) => {
                snapshot.stop_receipt = Some(Receipt {
                    pid: helper.pid(),
                    created_at: helper.created_at(),
                });
                self.stop_helper = Some(helper);
                snapshot.stage = Stage::StopDispatched;
            }
        }
        self.stop_deadline.set(Some(
            self.clock.now() + Duration::from_secs(u64::from(self.profile.stop_timeout_secs)),
        ));
        Ok(())
    }

    /// Reconcile a `StopIntent` whose effect is unknown (e.g. crash/restart).
    fn execute_reconcile_stop(&mut self, snapshot: &mut Snapshot) -> Result<()> {
        self.guard_profile(snapshot)?;
        let captured = active_captured(snapshot)?;
        match self.os.observe(&self.profile.target_exe)? {
            Observation::Absent => {
                if self.os.alive(&captured.found)? {
                    return Err(ManualRetryRequired(
                        "Engine liveness conflicts with process observation; recovery retained"
                            .into(),
                    )
                    .into());
                }
                if let Err(err) = self.check_listener(None) {
                    return Err(ManualRetryRequired(format!("{err:#}")).into());
                }
                snapshot.stage = Stage::StoppedVerified;
                snapshot.pause_complete = true;
                snapshot.replacement = None;
                snapshot.launch_receipt = None;
                self.stop_helper = None;
                self.stop_deadline.set(None);
                Ok(())
            }
            Observation::One(found) if same_instance(&found, &captured.found) => {
                // On crash recovery at StopIntent, never repeat a stop command
                // automatically; require manual confirmation. Even for
                // Terminate, require explicit retry so nothing kills blindly
                // without fresh confirmation.
                if self.explicit_retry.replace(false) {
                    return self.execute_dispatch_stop(snapshot);
                }
                Err(ManualRetryRequired(
                    "Stop outcome is unknown after restart while the engine is still running; \
                     verify it is safe and retry"
                        .into(),
                )
                .into())
            }
            Observation::One(_) => Err(ManualRetryRequired(
                "A different engine instance is running after an interrupted stop; resolve manually"
                    .into(),
            )
            .into()),
            Observation::Ambiguous(instances) => Err(ManualRetryRequired(format!(
                "{} processes match the engine after an interrupted stop; resolve manually",
                instances.len()
            ))
            .into()),
            Observation::Unknown(reason) => Err(ManualRetryRequired(format!(
                "The engine cannot be verified after an interrupted stop: {reason}"
            ))
            .into()),
        }
    }

    /// Verify that a dispatched stop actually removed the exact target with no
    /// replacement, unresolved children or conflicting listener.
    fn execute_verify_stop(&mut self, snapshot: &mut Snapshot) -> Result<()> {
        self.guard_profile(snapshot)?;
        let captured = active_captured(snapshot)?;
        if let Some(helper) = self.stop_helper.as_ref() {
            match confirm_stop(&mut self.os, &self.profile, &captured, helper) {
                Ok(Confirmation::Stopped) => {
                    if let Err(err) = self.check_listener(None) {
                        return Err(ManualRetryRequired(format!("{err:#}")).into());
                    }
                    snapshot.stage = Stage::StoppedVerified;
                    snapshot.pause_complete = true;
                    snapshot.replacement = None;
                    snapshot.launch_receipt = None;
                    self.stop_helper = None;
                    self.stop_deadline.set(None);
                    self.drain_deadline.set(None);
                    return Ok(());
                }
                Ok(Confirmation::Running) => {
                    if self.stop_expired() {
                        return Err(ManualRetryRequired(
                            "The stop command did not finish within the stop timeout; recovery \
                             retained and termination was not attempted"
                                .into(),
                        )
                        .into());
                    }
                    return Err(InferenceBusy.into());
                }
                Ok(Confirmation::CommandExitedStillRunning) => {
                    if self.stop_expired() {
                        self.stop_helper = None;
                        return Err(ManualRetryRequired(
                            "The stop command exited cleanly but the engine is still running \
                             after the stop timeout; recovery retained and termination was not \
                             attempted"
                                .into(),
                        )
                        .into());
                    }
                    return Err(InferenceBusy.into());
                }
                Err(err) => {
                    self.stop_helper = None;
                    self.stop_deadline.set(None);
                    return Err(ManualRetryRequired(format!("{err:#}")).into());
                }
            }
        }

        // No held stop helper (Terminate, or recovered after restart).
        match self.os.observe(&self.profile.target_exe)? {
            Observation::Absent => {
                if self.os.alive(&captured.found)? {
                    if self.stop_expired() {
                        return Err(ManualRetryRequired(
                            "The engine process has not finished exiting; recovery retained".into(),
                        )
                        .into());
                    }
                    return Err(InferenceBusy.into());
                }
                if matches!(self.profile.stop, Some(StopMethod::Terminate)) {
                    for child in &snapshot.captured_descendants {
                        let child_found = Found {
                            pid: child.pid,
                            created_at: child.created_at,
                            parent: 0,
                            path: child.path.clone(),
                        };
                        if self.os.alive(&child_found)? {
                            if self.stop_expired() {
                                return Err(ManualRetryRequired(
                                    "An engine child process did not exit within the stop \
                                     timeout; recovery retained"
                                        .into(),
                                )
                                .into());
                            }
                            return Err(InferenceBusy.into());
                        }
                    }
                    let remaining = self.os.descendants(&captured.found).map_err(|e| {
                        ManualRetryRequired(format!(
                            "Could not verify child processes after stop: {e:#}"
                        ))
                    })?;
                    if !remaining.is_empty() {
                        return Err(ManualRetryRequired(
                            "Live child processes remain after stopping the engine; recovery \
                             retained"
                                .into(),
                        )
                        .into());
                    }
                }
                if let Err(err) = self.check_listener(None) {
                    return Err(ManualRetryRequired(format!("{err:#}")).into());
                }
                snapshot.stage = Stage::StoppedVerified;
                snapshot.pause_complete = true;
                snapshot.replacement = None;
                snapshot.launch_receipt = None;
                snapshot.captured_descendants.clear();
                self.stop_deadline.set(None);
                self.drain_deadline.set(None);
                Ok(())
            }
            Observation::One(found)
                if is_captured_or_descendant(
                    &found,
                    &captured.found,
                    &snapshot.captured_descendants,
                ) =>
            {
                if self.stop_expired() {
                    return Err(ManualRetryRequired(
                        "The engine did not exit within its stop timeout; recovery retained".into(),
                    )
                    .into());
                }
                Err(InferenceBusy.into())
            }
            Observation::One(_) => Err(ManualRetryRequired(
                "A new engine instance appeared during pause (restarted externally); pause \
                 halted and recovery retained"
                    .into(),
            )
            .into()),
            Observation::Ambiguous(instances)
                if !instances.is_empty()
                    && instances.iter().all(|found| {
                        is_captured_or_descendant(
                            found,
                            &captured.found,
                            &snapshot.captured_descendants,
                        )
                    }) =>
            {
                if self.stop_expired() {
                    return Err(ManualRetryRequired(
                        "The engine tree did not exit within its stop timeout; recovery retained"
                            .into(),
                    )
                    .into());
                }
                Err(InferenceBusy.into())
            }
            Observation::Ambiguous(instances) => Err(ManualRetryRequired(format!(
                "{} processes match the engine during stop verification; recovery retained",
                instances.len()
            ))
            .into()),
            Observation::Unknown(reason) => Err(ManualRetryRequired(format!(
                "The engine cannot be verified during stop: {reason}; recovery retained"
            ))
            .into()),
        }
    }

    /// Restore when a game ended before any stop was ever issued (`Stage::Captured`).
    fn execute_verify_original_running(&mut self, snapshot: &mut Snapshot) -> Result<bool> {
        self.guard_profile(snapshot)?;
        let captured = active_captured(snapshot)?;
        match self.os.observe(&self.profile.target_exe)? {
            Observation::One(found) if same_instance(&found, &captured.found) => {
                self.verify_matching_invocation(&found, &captured)?;
                snapshot.replacement = Some(Replacement {
                    pid: found.pid,
                    created_at: found.created_at,
                    path: found.path,
                });
                snapshot.stage = Stage::ReadyVerified;
                Ok(true)
            }
            Observation::Absent => Err(ManualRetryRequired(
                "The engine was never stopped by GamePause but is no longer running; start it \
                 manually or resolve recovery"
                    .into(),
            )
            .into()),
            Observation::One(_) => Err(ManualRetryRequired(
                "A different engine instance is running than the one captured; resolve manually"
                    .into(),
            )
            .into()),
            Observation::Ambiguous(instances) => Err(ManualRetryRequired(format!(
                "{} processes match the engine; resolve manually",
                instances.len()
            ))
            .into()),
            Observation::Unknown(reason) => {
                Err(ManualRetryRequired(format!("The engine cannot be verified: {reason}")).into())
            }
        }
    }

    /// Direction changed to `Restore` while a stop was in flight (`StopIntent` / `StopDispatched`).
    /// Reconcile whether the stop actually took effect before deciding whether to relaunch.
    fn execute_reconcile_stop_for_restore(&mut self, snapshot: &mut Snapshot) -> Result<bool> {
        self.guard_profile(snapshot)?;
        let captured = active_captured(snapshot)?;
        if snapshot.stage == Stage::StopIntent && self.stop_not_issued.get() {
            // Stop was never issued: leave the untouched original running.
            self.stop_not_issued.set(false);
            return self.execute_verify_original_running(snapshot);
        }
        if let Some(helper) = self.stop_helper.as_ref() {
            match self.os.helper_exited(helper) {
                Ok(HelperState::Running) => {
                    if self.stop_expired() {
                        return Err(ManualRetryRequired(
                            "A stop command is still running after the stop timeout; resolve \
                             before restoring"
                                .into(),
                        )
                        .into());
                    }
                    return Err(InferenceBusy.into());
                }
                Ok(HelperState::Exited(_)) => {
                    self.stop_helper = None;
                }
                Err(err) => {
                    return Err(ManualRetryRequired(format!(
                        "Stop command state could not be verified before restore: {err:#}"
                    ))
                    .into());
                }
            }
        }
        match self.os.observe(&self.profile.target_exe)? {
            Observation::Absent => {
                if let Err(err) = self.check_listener(None) {
                    return Err(ManualRetryRequired(format!("{err:#}")).into());
                }
                // Confirmed stopped; next coordinator unit will checkpoint StartIntent & launch.
                snapshot.stage = Stage::StoppedVerified;
                snapshot.replacement = None;
                snapshot.launch_receipt = None;
                self.stop_deadline.set(None);
                Ok(false)
            }
            Observation::One(found) if same_instance(&found, &captured.found) => {
                if snapshot.stage == Stage::StopDispatched && !self.stop_expired() {
                    // Stop was dispatched and may still be exiting; wait within stop_timeout_secs.
                    return Err(InferenceBusy.into());
                }
                Err(ManualRetryRequired(
                    "The original engine is still running after a pending stop; verify its state \
                     before restoring"
                        .into(),
                )
                .into())
            }
            Observation::One(_) => Err(ManualRetryRequired(
                "A different engine instance is running during stop reconciliation; resolve \
                 manually"
                    .into(),
            )
            .into()),
            Observation::Ambiguous(instances) => Err(ManualRetryRequired(format!(
                "{} processes match the engine during stop reconciliation; resolve manually",
                instances.len()
            ))
            .into()),
            Observation::Unknown(reason) => Err(ManualRetryRequired(format!(
                "Engine state is unknown during stop reconciliation: {reason}"
            ))
            .into()),
        }
    }

    /// Resolve and verify launcher evidence, reconcile any already-running
    /// matching engine, or dispatch the launcher once.
    fn execute_dispatch_launch(&mut self, snapshot: &mut Snapshot) -> Result<()> {
        self.guard_profile(snapshot)?;
        self.claims.claim(&self.binding, &self.profile)?;
        let captured = active_captured(snapshot)?;
        let stored: LauncherEvidence = open_value(&snapshot.sealed_evidence)
            .context("The launcher evidence cannot be read on this Windows account")?;
        let (plan, current) = self
            .os
            .resolve_launcher(
                &self.profile.launcher.path,
                self.profile.launcher.working_dir.as_deref(),
            )
            .map_err(|e| {
                self.launch_not_issued.set(true);
                ManualRetryRequired(format!(
                    "The launcher cannot be resolved ({e:#}); restore is held"
                ))
            })?;
        if !self.same_launcher(&current, &stored) {
            self.launch_not_issued.set(true);
            return Err(ManualRetryRequired(
                "The launcher changed since capture; resolve the change before restoring".into(),
            )
            .into());
        }

        // Reconcile first: a single already-running matching invocation
        // satisfies launch without starting a duplicate.
        match self.os.observe(&self.profile.target_exe)? {
            Observation::One(found) => {
                self.verify_matching_invocation(&found, &captured)?;
                self.launch_not_issued.set(false);
                snapshot.replacement = Some(Replacement {
                    pid: found.pid,
                    created_at: found.created_at,
                    path: found.path,
                });
                snapshot.stage = Stage::StartDispatched;
                self.startup_deadline.set(Some(
                    self.clock.now()
                        + Duration::from_secs(u64::from(self.profile.startup_timeout_secs)),
                ));
                Ok(())
            }
            Observation::Absent => {
                if let Err(err) = self.check_listener(None) {
                    self.launch_not_issued.set(true);
                    return Err(ManualRetryRequired(format!("{err:#}")).into());
                }
                self.launch_not_issued.set(false);
                let (helper, receipt) = self.os.start_launcher(&plan).map_err(|e| {
                    ManualRetryRequired(format!("The engine launcher could not be started: {e:#}"))
                })?;
                self.launch_helper = Some(helper);
                snapshot.launch_receipt = Some(Receipt {
                    pid: receipt.pid,
                    created_at: receipt.created_at,
                });
                snapshot.stage = Stage::StartDispatched;
                self.startup_deadline.set(Some(
                    self.clock.now()
                        + Duration::from_secs(u64::from(self.profile.startup_timeout_secs)),
                ));
                Ok(())
            }
            Observation::Ambiguous(instances) => {
                self.launch_not_issued.set(true);
                Err(ManualRetryRequired(format!(
                    "{} processes match the engine; restore is held for manual resolution",
                    instances.len()
                ))
                .into())
            }
            Observation::Unknown(reason) => {
                self.launch_not_issued.set(true);
                Err(ManualRetryRequired(format!(
                    "The engine cannot be verified before launch: {reason}"
                ))
                .into())
            }
        }
    }

    /// Reconcile a `StartIntent` whose launch receipt was lost (e.g. crash
    /// between `StartIntent` persistence and `StartDispatched` persistence).
    fn execute_reconcile_start(&mut self, snapshot: &mut Snapshot) -> Result<()> {
        self.guard_profile(snapshot)?;
        let captured = active_captured(snapshot)?;
        match self.os.observe(&self.profile.target_exe)? {
            Observation::One(found) => {
                if snapshot.launch_receipt.is_none() {
                    self.verify_matching_invocation(&found, &captured)?;
                } else if let Err(err) = self.check_listener(Some(&found)) {
                    return Err(ManualRetryRequired(format!("{err:#}")).into());
                }
                snapshot.replacement = Some(Replacement {
                    pid: found.pid,
                    created_at: found.created_at,
                    path: found.path,
                });
                snapshot.stage = Stage::StartDispatched;
                self.startup_deadline.set(Some(
                    self.clock.now()
                        + Duration::from_secs(u64::from(self.profile.startup_timeout_secs)),
                ));
                Ok(())
            }
            Observation::Absent => {
                if self.explicit_retry.replace(false) {
                    return self.execute_dispatch_launch(snapshot);
                }
                Err(ManualRetryRequired(
                    "A launch may already have been started before restart; confirm no launcher \
                     or engine is starting, then retry"
                        .into(),
                )
                .into())
            }
            Observation::Ambiguous(instances) => Err(ManualRetryRequired(format!(
                "{} processes match the engine after restart; resolve manually",
                instances.len()
            ))
            .into()),
            Observation::Unknown(reason) => Err(ManualRetryRequired(format!(
                "The engine cannot be verified after restart: {reason}"
            ))
            .into()),
        }
    }

    /// Observe the restarted engine and verify matching invocation + optional
    /// readiness probe. Never launches a second copy while a launcher or
    /// loading engine is pending.
    fn execute_verify_ready(&mut self, snapshot: &mut Snapshot) -> Result<bool> {
        self.guard_profile(snapshot)?;
        let captured = active_captured(snapshot)?;
        let mut wrapper_running = false;
        let mut wrapper_failed: Option<u32> = None;
        if let Some(helper) = self.launch_helper.as_ref() {
            match self.os.helper_exited(helper) {
                Ok(HelperState::Running) => wrapper_running = true,
                Ok(HelperState::Exited(0)) => {
                    self.launch_helper = None;
                }
                Ok(HelperState::Exited(code)) => {
                    self.launch_helper = None;
                    wrapper_failed = Some(code);
                }
                Err(_) => {
                    // Unreadable helper exit is not proof nothing started; keep observing target.
                    self.launch_helper = None;
                }
            }
        }

        match self.os.observe(&self.profile.target_exe)? {
            Observation::One(found) => {
                if snapshot.launch_receipt.is_none() {
                    self.verify_matching_invocation(&found, &captured)?;
                } else if let Err(err) = self.check_listener(Some(&found)) {
                    return Err(ManualRetryRequired(format!("{err:#}")).into());
                }
                snapshot.replacement = Some(Replacement {
                    pid: found.pid,
                    created_at: found.created_at,
                    path: found.path.clone(),
                });
                match self.probe_readiness(&found)? {
                    ReadyObservation::Ready | ReadyObservation::ProcessOnly => {
                        snapshot.stage = Stage::ReadyVerified;
                        self.startup_deadline.set(None);
                        self.launch_helper = None;
                        Ok(true)
                    }
                    ReadyObservation::NotReady
                    | ReadyObservation::Unknown(
                        ProbeCategory::ListenerMismatch
                        | ProbeCategory::Transport
                        | ProbeCategory::Timeout,
                    ) => {
                        if self.startup_expired() {
                            return Err(ManualRetryRequired(
                                "The engine did not become ready within its startup timeout; \
                                 manual resolution is required"
                                    .into(),
                            )
                            .into());
                        }
                        Err(InferenceBusy.into())
                    }
                    ReadyObservation::Unknown(category) => Err(ManualRetryRequired(format!(
                        "Readiness could not be determined ({category:?}); restore held"
                    ))
                    .into()),
                }
            }
            Observation::Absent => {
                if let Some(code) = wrapper_failed
                    && !wrapper_running
                {
                    self.startup_deadline.set(None);
                    return Err(ManualRetryRequired(format!(
                        "The launcher exited with status {code} and no engine is running; check \
                         the launcher before retrying"
                    ))
                    .into());
                }
                if self.startup_expired() {
                    return Err(ManualRetryRequired(
                        "The engine did not start within its startup timeout; confirm no launch \
                         is still in progress before retrying"
                            .into(),
                    )
                    .into());
                }
                Err(InferenceBusy.into())
            }
            Observation::Ambiguous(instances) => Err(ManualRetryRequired(format!(
                "{} processes match the engine; restore is held for manual resolution",
                instances.len()
            ))
            .into()),
            Observation::Unknown(reason) => Err(ManualRetryRequired(format!(
                "The engine cannot be verified after launch: {reason}"
            ))
            .into()),
        }
    }

    /// Revalidate `ReadyVerified` (e.g. after a final journal clear failure)
    /// without starting another copy.
    fn execute_verify_restore(&mut self, snapshot: &mut Snapshot) -> Result<bool> {
        if snapshot.stage == Stage::Absent {
            if let Ok(Observation::One(_)) = self.os.observe(&self.profile.target_exe) {
                *self.runtime_note.borrow_mut() =
                    "Engine was not running at capture; externally started instance was left alone."
                        .into();
            }
            return Ok(true);
        }
        self.guard_profile(snapshot)?;
        let captured = active_captured(snapshot)?;
        match self.os.observe(&self.profile.target_exe)? {
            Observation::One(found) => {
                self.verify_matching_invocation(&found, &captured)?;
                match self.probe_readiness(&found)? {
                    ReadyObservation::Ready | ReadyObservation::ProcessOnly => {
                        snapshot.replacement = Some(Replacement {
                            pid: found.pid,
                            created_at: found.created_at,
                            path: found.path,
                        });
                        snapshot.stage = Stage::ReadyVerified;
                        Ok(true)
                    }
                    ReadyObservation::NotReady => Err(ManualRetryRequired(
                        "The engine is running but no longer reports ready; recovery retained"
                            .into(),
                    )
                    .into()),
                    ReadyObservation::Unknown(category) => Err(ManualRetryRequired(format!(
                        "Readiness could not be re-verified ({category:?}); recovery retained"
                    ))
                    .into()),
                }
            }
            _ => Err(ManualRetryRequired(
                "The engine is not running after its restart; recovery retained".into(),
            )
            .into()),
        }
    }
}

impl<O: EngineOs, C: Clock> Runtime for Adapter<O, C> {
    type Payload = Snapshot;
    type Work = Work;

    fn capture(&mut self, binding: &Binding, _: &[Game]) -> Result<Entry<Snapshot>> {
        self.guard(binding)?;
        self.profile.validate_enabled()?;
        if !self.profile.accept_launcher_model_state {
            bail!("The launcher model-state acknowledgment is required before capture");
        }
        let Some(stop_method) = self.profile.stop.clone() else {
            bail!("No stop method is configured; the engine cannot be paused safely");
        };
        // Acquire ownership before any observation or mutation.
        self.claims.claim(binding, &self.profile)?;
        // Observe the exact target. No mutation happens here.
        let captured = capture_target(&mut self.os, &self.profile)?;
        // Validate configured listener ownership (conflict refuses capture).
        self.check_listener(captured.as_ref().map(|c| &c.found))?;

        let sealed_profile = seal_value(&self.profile)?;
        let sealed_stop = seal_value(&Some(stop_method.clone()))?;

        let (
            original_pid,
            original_created_at,
            sealed_launch,
            sealed_evidence,
            sealed_stop_evidence,
            stage,
        ) = match &captured {
            Some(instance) => {
                let (_plan, launcher_evidence) = self
                    .os
                    .resolve_launcher(
                        &self.profile.launcher.path,
                        self.profile.launcher.working_dir.as_deref(),
                    )
                    .context("The launcher cannot be resolved; capture is refused")?;
                let sealed_evidence = seal_value(&launcher_evidence)?;
                let sealed_stop_evidence = match &stop_method {
                    StopMethod::Command { path, working_dir } => {
                        let (_stop_plan, stop_evidence) = self
                            .os
                            .resolve_launcher(path, working_dir.as_deref())
                            .context("The stop command cannot be resolved; capture is refused")?;
                        seal_value(&stop_evidence)?
                    }
                    StopMethod::Terminate => String::new(),
                    StopMethod::BasaltApi => {
                        bail!("An API hold never uses the process adapter")
                    }
                };
                (
                    instance.found.pid,
                    instance.found.created_at,
                    seal(&instance.launch)?,
                    sealed_evidence,
                    sealed_stop_evidence,
                    Stage::Captured,
                )
            }
            None => (
                0,
                0,
                String::new(),
                String::new(),
                String::new(),
                Stage::Absent,
            ),
        };
        *self.runtime_note.borrow_mut() = String::new();
        let snapshot = Snapshot {
            version: VERSION,
            provider_id: binding.id.clone(),
            target_exe: self.profile.target_exe.clone(),
            sealed_profile,
            original_pid,
            original_created_at,
            sealed_launch,
            sealed_stop,
            sealed_evidence,
            sealed_stop_evidence,
            launch_receipt: None,
            stop_receipt: None,
            replacement: None,
            captured_descendants: Vec::new(),
            stage,
            pause_complete: false,
        };
        snapshot.validate()?;
        Ok(Entry {
            binding: binding.clone(),
            payload: snapshot,
            restore_complete: false,
        })
    }

    fn validate(&self, entry: &Entry<Snapshot>, _: &[Game]) -> Result<()> {
        self.guard(&entry.binding)?;
        entry.payload.validate()?;
        if entry.payload.provider_id != entry.binding.id {
            bail!("Custom-engine snapshot provider ID does not match binding");
        }
        if entry.restore_complete
            && (entry.payload.pause_complete || !entry.payload.restore_finished())
        {
            bail!("Custom-engine completion conflicts with recovery progress");
        }
        Ok(())
    }

    fn validate_transition(&self, old: &Snapshot, new: &Snapshot) -> Result<()> {
        old.validate_transition(new)
    }

    fn begin(&self, payload: &mut Snapshot, intent: Intent) -> Result<()> {
        payload.begin(intent);
        self.drain_deadline.set(None);
        self.stop_deadline.set(None);
        self.startup_deadline.set(None);
        self.explicit_retry.set(false);
        Ok(())
    }

    fn complete(&self, payload: &Snapshot, intent: Intent) -> bool {
        intent == Intent::Pause && payload.pause_complete
    }

    fn note(&self, payload: &Snapshot) -> String {
        let extra = self.runtime_note.borrow();
        if !extra.is_empty() {
            return extra.clone();
        }
        if payload.stage != Stage::Absent && self.profile.ready.is_none() {
            return "Engine readiness is process-verified only; no readiness probe is configured."
                .to_string();
        }
        String::new()
    }

    fn retry(&self, _: &Binding) {
        // Active drain/stop/startup deadlines must survive automatic InferenceBusy
        // deferrals so a busy or hung engine cannot reset its budget indefinitely.
        // Deadlines clear on success, direction change (`begin`), or expiry.
        self.explicit_retry.set(true);
    }

    fn plan(&mut self, entry: &Entry<Snapshot>, intent: Intent) -> Result<Planned<Snapshot, Work>> {
        self.validate(entry, &[])?;
        let mut snapshot = entry.payload.clone();
        let operation = match intent {
            Intent::Reconcile => bail!("Custom-engine control requires a reconciled direction"),
            Intent::Pause => match snapshot.stage {
                Stage::Absent => Operation::VerifyAbsentPause,
                Stage::Captured | Stage::ReadyVerified => {
                    self.guard_profile(&snapshot)?;
                    self.claims.claim(&self.binding, &self.profile)?;
                    let active = active_captured(&snapshot)?;
                    match self.os.observe(&self.profile.target_exe)? {
                        Observation::One(live) if same_instance(&live, &active.found) => {
                            if let Some(StopMethod::Command { path, working_dir }) =
                                &self.profile.stop
                            {
                                let stored: LauncherEvidence =
                                    open_value(&snapshot.sealed_stop_evidence).context(
                                        "The stop command evidence cannot be read on this Windows \
                                         account",
                                    )?;
                                let (_plan, current) = self
                                    .os
                                    .resolve_launcher(path, working_dir.as_deref())
                                    .map_err(|e| {
                                        ManualRetryRequired(format!(
                                            "The stop command cannot be resolved ({e:#}); stop \
                                             refused"
                                        ))
                                    })?;
                                if !current.matches(&stored) {
                                    return Err(ManualRetryRequired(
                                        "The stop command changed since capture; resolve the \
                                         change before pausing"
                                            .into(),
                                    )
                                    .into());
                                }
                            }
                            self.busy_gate(&live)?;
                            snapshot.stage = Stage::StopIntent;
                            snapshot.launch_receipt = None;
                            self.stop_not_issued.set(false);
                            Operation::DispatchStop
                        }
                        Observation::Absent => {
                            return Err(ManualRetryRequired(
                                "The engine exited before GamePause stopped it; resolve manually"
                                    .into(),
                            )
                            .into());
                        }
                        Observation::One(_) => {
                            return Err(ManualRetryRequired(
                                "A different engine instance is running; pause refused".into(),
                            )
                            .into());
                        }
                        Observation::Ambiguous(instances) => {
                            return Err(ManualRetryRequired(format!(
                                "{} processes match the engine; pause refused",
                                instances.len()
                            ))
                            .into());
                        }
                        Observation::Unknown(reason) => {
                            return Err(ManualRetryRequired(format!(
                                "The engine cannot be verified before pause: {reason}"
                            ))
                            .into());
                        }
                    }
                }
                Stage::StopIntent => {
                    if self.stop_not_issued.get() {
                        Operation::DispatchStop
                    } else {
                        Operation::ReconcileStop
                    }
                }
                Stage::StopDispatched | Stage::StoppedVerified => Operation::VerifyStop,
                // Another game started during startup: finish reconciling the
                // outstanding launch first before pausing the verified replacement.
                Stage::StartIntent => Operation::ReconcileStart,
                Stage::StartDispatched => Operation::VerifyReady,
            },
            Intent::Restore => match snapshot.stage {
                Stage::Absent => Operation::VerifyRestore,
                Stage::Captured => Operation::VerifyOriginalRunning,
                Stage::StopIntent | Stage::StopDispatched => Operation::ReconcileStopForRestore,
                Stage::StoppedVerified => {
                    self.guard_profile(&snapshot)?;
                    self.claims.claim(&self.binding, &self.profile)?;
                    let stored: LauncherEvidence = open_value(&snapshot.sealed_evidence)
                        .context("The launcher evidence cannot be read on this Windows account")?;
                    let (_plan, current) = self
                        .os
                        .resolve_launcher(
                            &self.profile.launcher.path,
                            self.profile.launcher.working_dir.as_deref(),
                        )
                        .map_err(|e| {
                            ManualRetryRequired(format!(
                                "The launcher cannot be resolved ({e:#}); restore is held"
                            ))
                        })?;
                    if !self.same_launcher(&current, &stored) {
                        return Err(ManualRetryRequired(
                            "The launcher changed since capture; resolve the change before \
                             restoring"
                                .into(),
                        )
                        .into());
                    }
                    snapshot.stage = Stage::StartIntent;
                    self.launch_not_issued.set(false);
                    Operation::DispatchLaunch
                }
                Stage::StartIntent => {
                    if self.launch_not_issued.get() {
                        Operation::DispatchLaunch
                    } else {
                        Operation::ReconcileStart
                    }
                }
                Stage::StartDispatched => Operation::VerifyReady,
                Stage::ReadyVerified => Operation::VerifyRestore,
            },
        };
        Ok(Planned {
            checkpoint: snapshot.clone(),
            work: Work {
                snapshot,
                operation,
                intent,
            },
        })
    }

    fn execute(&mut self, binding: &Binding, work: Work) -> Result<Outcome<Snapshot>> {
        self.guard(binding)?;
        let mut snapshot = work.snapshot;
        snapshot.validate()?;
        let mut restore_complete = false;
        match work.operation {
            Operation::VerifyAbsentPause => {
                if let Ok(Observation::One(_)) = self.os.observe(&self.profile.target_exe) {
                    *self.runtime_note.borrow_mut() =
                        "Engine was not running at capture; externally started instance was left \
                         alone."
                            .into();
                }
                snapshot.pause_complete = true;
            }
            Operation::DispatchStop => {
                self.execute_dispatch_stop(&mut snapshot)?;
            }
            Operation::ReconcileStop => {
                self.execute_reconcile_stop(&mut snapshot)?;
            }
            Operation::VerifyStop => {
                self.execute_verify_stop(&mut snapshot)?;
            }
            Operation::VerifyOriginalRunning => {
                restore_complete = self.execute_verify_original_running(&mut snapshot)?;
            }
            Operation::ReconcileStopForRestore => {
                restore_complete = self.execute_reconcile_stop_for_restore(&mut snapshot)?;
            }
            Operation::DispatchLaunch => {
                self.execute_dispatch_launch(&mut snapshot)?;
            }
            Operation::ReconcileStart => {
                self.execute_reconcile_start(&mut snapshot)?;
            }
            Operation::VerifyReady => {
                let verified = self.execute_verify_ready(&mut snapshot)?;
                restore_complete = work.intent == Intent::Restore && verified;
            }
            Operation::VerifyRestore => {
                restore_complete = self.execute_verify_restore(&mut snapshot)?;
            }
        }
        Ok(Outcome {
            payload: snapshot,
            restore_complete,
        })
    }
}

fn is_captured_or_descendant(found: &Found, captured: &Found, descendants: &[Replacement]) -> bool {
    same_instance(found, captured)
        || descendants.iter().any(|child| {
            found.pid == child.pid
                && found.created_at == child.created_at
                && crate::discovery::same_path(&found.path, &child.path)
        })
}
