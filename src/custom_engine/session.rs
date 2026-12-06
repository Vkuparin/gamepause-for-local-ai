//! Checkpointed custom-engine adapter (ticket-05).
//!
//! The custom-engine facade owns the typed profile, the exact-identity process
//! boundary and the bounded read-only probe. This module wires them into the
//! coordinator's checkpointed [`Runtime`] contract so one user-configured local
//! engine can be paused and restored without losing its captured evidence
//! across a crash or an application restart.
//!
//! Rules this adapter holds to:
//! * Capture is read-only. It acquires ownership, validates the launcher,
//!   observes the exact target and seals the target identity, the original
//!   launch, the stop method and the whole profile. Nothing is mutated.
//! * `StopIntent` and `StartIntent` are checkpointed before their effect is
//!   dispatched, so a crash between checkpoint and effect leaves a recoverable
//!   stage instead of a silent gap.
//! * A single target is observed, stopped and relaunched by exact identity
//!   (pid + creation time + executable path), never by name.
//! * Busy is a deferred decision: [`InferenceBusy`] holds the pause until the
//!   engine is provably idle; [`ManualRetryRequired`] surfaces uncertainty only
//!   the user can resolve. Neither is ever guessed, and a probe failure is
//!   never idle.
//! * No sleeps happen inside the adapter. Deadlines are monotonic instants the
//!   coordinator's scheduler re-checks across retries.

use std::cell::Cell;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::coordinator::{Outcome, Planned, Runtime};
use crate::custom_engine::ROUTE;
use crate::discovery::Game;
use crate::process_session::{Found, open, open_value, seal, seal_value};
use crate::provider::{Guarantee, InferenceBusy, ManualRetryRequired};
use crate::recovery::{Binding, Entry, Intent};

use super::config::CustomProfile;
use super::launch::{LauncherEvidence, capture_evidence, verify_evidence};
use super::native::resolve_plan;
use super::probe::{BusyObservation, Probe, ReadyObservation};
use super::target::{
    Captured, Confirmation, EngineOs, Helper, Observation, capture_target, confirm_gone,
    confirm_stop, stop_target,
};

/// Adapter-owned payload version. Bumped only alongside a migration.
pub const VERSION: u32 = 1;
/// Binding payload version a custom provider must carry.
pub const PAYLOAD_VERSION: u32 = 1;
/// Default drain budget: how long a busy engine is waited for from the first
/// relevant probe before the pause is surfaced instead of deferred forever.
const DRAIN_BUDGET: Duration = Duration::from_secs(60);

/// Ownership acquisition boundary. Capture must acquire ownership before any
/// stop; it is injected so tests can stand in for the shared claim store.
pub trait ClaimBoundary {
    fn claim(&self, binding: &Binding) -> Result<()>;
}

/// Default boundary for a single-user installation: there is no external
/// claim store, so ownership is granted and recorded locally.
pub struct NoClaims;
impl ClaimBoundary for NoClaims {
    fn claim(&self, _binding: &Binding) -> Result<()> {
        Ok(())
    }
}

/// Adapter lifecycle stage for one custom engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stage {
    /// The target was absent at capture; there is no obligation.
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
    /// Launcher dispatched; readiness not yet confirmed.
    StartDispatched,
    /// Engine relaunched and verified; the restore may complete.
    ReadyVerified,
}

/// Launcher receipt persisted at dispatch so a crash cannot lose the pid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub pid: u32,
    pub created_at: u64,
}

/// A verified engine instance observed after restoration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replacement {
    pub pid: u32,
    pub created_at: u64,
    pub path: String,
}

/// Sealed, checkpointed state of one custom engine. Every field except the
/// mutable progress (`stage`, `pause_complete`, `launch_receipt`,
/// `replacement`) is immutable evidence captured once and never changed by a
/// transition.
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
    /// Sealed launcher evidence used to verify the launcher at restore.
    pub sealed_evidence: String,
    /// Launcher receipt, present once a restore has been dispatched.
    pub launch_receipt: Option<Receipt>,
    /// Verified engine observed after restoration.
    pub replacement: Option<Replacement>,
    pub stage: Stage,
    pub pause_complete: bool,
}

fn check_sealed(value: &str, what: &str) -> Result<()> {
    if value.is_empty() {
        bail!("Custom-engine snapshot is missing its sealed {what}");
    }
    if !value.bytes().all(|c| c.is_ascii_hexdigit()) {
        bail!("Custom-engine snapshot's sealed {what} is not valid hex");
    }
    Ok(())
}

impl Snapshot {
    /// Reset mutable progress when the direction changes; keep immutable
    /// evidence. An absent engine stays absent.
    pub fn begin(&mut self) {
        if self.stage != Stage::Absent {
            self.stage = Stage::Captured;
        }
        self.pause_complete = false;
        self.launch_receipt = None;
        self.replacement = None;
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
        check_sealed(&self.sealed_evidence, "launcher evidence")?;
        match self.stage {
            Stage::Absent => {
                if self.original_pid != 0 {
                    bail!("An absent custom engine must not carry an original pid");
                }
                if !self.sealed_launch.is_empty() {
                    bail!("An absent custom engine must not carry a sealed launch");
                }
            }
            _ => {
                if self.original_pid == 0 {
                    bail!("Custom-engine snapshot is missing its original pid");
                }
                check_sealed(&self.sealed_launch, "launch")?;
            }
        }
        if self.pause_complete && self.stage != Stage::StoppedVerified {
            bail!("pause_complete is set before the pause reached a terminal stage");
        }
        Ok(())
    }

    /// Immutable evidence must survive every transition untouched.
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
        {
            bail!("Custom-engine captured evidence changed across a transition");
        }
        new.validate()?;
        Ok(())
    }

    /// The profile this snapshot was captured from.
    pub fn profile(&self) -> Result<CustomProfile> {
        open_value(&self.sealed_profile)
    }
}

/// Rebuild the exact captured instance from sealed evidence. Absence carries
/// no instance, so this refuses rather than inventing one.
fn reconstruct_captured(snapshot: &Snapshot) -> Result<Captured> {
    if snapshot.stage == Stage::Absent {
        bail!("An absent custom engine has no captured instance");
    }
    let launch = open(&snapshot.sealed_launch)
        .context("The captured launch details cannot be read on this Windows account")?;
    Ok(Captured {
        found: Found {
            pid: snapshot.original_pid,
            created_at: snapshot.original_created_at,
            // Parent is not part of the exact-target identity and is never
            // compared; reconstruction keeps the field well-formed.
            parent: 0,
            path: snapshot.target_exe.clone(),
        },
        launch,
    })
}

#[derive(Clone, Copy)]
enum Operation {
    DispatchStop,
    VerifyStop,
    DispatchLaunch,
    VerifyReady,
    VerifyRestore,
}

pub struct Work {
    snapshot: Snapshot,
    operation: Operation,
}

pub struct Adapter<O> {
    pub os: O,
    binding: Binding,
    profile: CustomProfile,
    claims: Box<dyn ClaimBoundary>,
    /// A stop-command receipt kept alive until its exit is confirmed.
    stop_helper: Option<Helper>,
    /// A retry re-plans the current obligation from its checkpoint.
    retry: Cell<bool>,
    /// Monotonic drain deadline, set on the first busy observation.
    drain_deadline: Cell<Option<Instant>>,
    /// Monotonic startup deadline, set when a restore is dispatched.
    startup_deadline: Cell<Option<Instant>>,
}

impl<O: EngineOs> Adapter<O> {
    pub fn new(
        os: O,
        binding: Binding,
        profile: CustomProfile,
        claims: Box<dyn ClaimBoundary>,
    ) -> Result<Self> {
        // Kind::Custom arrives with provider routing (ticket-06a); until then the
        // custom binding is identified by its fixed route, payload version and
        // guarantee rather than by a Kind variant.
        if binding.guarantee != Guarantee::ProcessRelaunch
            || binding.payload_version != PAYLOAD_VERSION
            || binding.endpoint != ROUTE
            || binding.configured_endpoint != ROUTE
        {
            bail!("Invalid custom-engine adapter binding");
        }
        Ok(Self {
            os,
            binding,
            profile,
            claims,
            stop_helper: None,
            retry: Cell::new(false),
            drain_deadline: Cell::new(None),
            startup_deadline: Cell::new(None),
        })
    }

    fn guard(&self, binding: &Binding) -> Result<()> {
        if *binding != self.binding {
            bail!("Custom-engine provider binding changed; recovery retained");
        }
        Ok(())
    }

    /// Read-only busy gate. Only a provably idle engine may be paused; a busy
    /// engine defers within the drain budget, and an unmonitored engine needs
    /// the user's explicit permission.
    fn busy_gate(&mut self, expected_pid: u32) -> Result<()> {
        let probe = Probe::new(&self.profile)?;
        let check = probe.busy(&self.profile, &mut self.os, expected_pid);
        match check.observation {
            BusyObservation::Idle => {
                self.drain_deadline.set(None);
                Ok(())
            }
            BusyObservation::Busy => {
                if self.drain_expired() {
                    bail!("The engine has stayed busy past the drain budget; pause is deferred");
                }
                Err(InferenceBusy.into())
            }
            // No usable evidence is never idle. Defer within the drain budget,
            // then surface an actionable failure instead of pausing on a guess
            // or deferring forever: an unobservable engine is genuine
            // uncertainty, so it needs the user, not another silent retry.
            BusyObservation::Unknown(_) => {
                if self.drain_expired() {
                    Err(ManualRetryRequired(
                        "The engine's busy state could not be determined within the drain budget; \
                         resolve it manually before pausing"
                            .into(),
                    )
                    .into())
                } else {
                    Err(InferenceBusy.into())
                }
            }
            BusyObservation::Unmonitored => {
                if self.profile.allow_unmonitored_interrupt {
                    Ok(())
                } else {
                    bail!(
                        "The engine has no busy probe and unmonitored interrupts are not allowed; \
                         pause is deferred"
                    );
                }
            }
        }
    }

    /// Set the drain deadline on the first relevant probe and report whether
    /// the budget has elapsed. The deadline lives on the adapter, so unrelated
    /// work never resets it, and it is cleared on expiry so a later probe starts
    /// a fresh budget. Returns `true` once the 60 s drain budget has passed
    /// since the first busy or unobservable observation.
    fn drain_expired(&mut self) -> bool {
        let now = Instant::now();
        if self.drain_deadline.get().is_none() {
            self.drain_deadline.set(Some(now + DRAIN_BUDGET));
        }
        let deadline = self.drain_deadline.get().unwrap_or(now);
        if now >= deadline {
            self.drain_deadline.set(None);
            true
        } else {
            false
        }
    }

    /// Resolve and verify the launcher, then dispatch it as a new engine.
    fn dispatch_launch(&mut self, snapshot: &mut Snapshot) -> Result<()> {
        let stored: LauncherEvidence = open_value(&snapshot.sealed_evidence)
            .context("The launcher evidence cannot be read on this Windows account")?;
        let plan = resolve_plan(
            &self.profile.launcher.path,
            self.profile.launcher.working_dir.as_deref(),
        )
        .context("The launcher cannot be resolved; restore is held")?;
        verify_evidence(&stored, &plan)
            .context("The launcher changed since capture; manual resolution is required")?;

        // Reconcile first: a single already-running instance of the configured
        // executable satisfies restoration without another launch.
        match self.os.observe(&self.profile.target_exe)? {
            Observation::One(found) => {
                snapshot.replacement = Some(Replacement {
                    pid: found.pid,
                    created_at: found.created_at,
                    path: found.path,
                });
                snapshot.launch_receipt = Some(Receipt {
                    pid: found.pid,
                    created_at: found.created_at,
                });
                snapshot.stage = Stage::StartDispatched;
                self.startup_deadline.set(Some(
                    Instant::now()
                        + Duration::from_secs(u64::from(self.profile.startup_timeout_secs)),
                ));
                Ok(())
            }
            Observation::Absent => {
                let (_helper, receipt) = self
                    .os
                    .start_launcher(&plan)
                    .context("The engine launcher could not be started")?;
                snapshot.launch_receipt = Some(Receipt {
                    pid: receipt.pid,
                    created_at: receipt.created_at,
                });
                snapshot.stage = Stage::StartDispatched;
                self.startup_deadline.set(Some(
                    Instant::now()
                        + Duration::from_secs(u64::from(self.profile.startup_timeout_secs)),
                ));
                Ok(())
            }
            Observation::Ambiguous(instances) => Err(ManualRetryRequired(format!(
                "{} processes match the engine; restore is held for manual resolution",
                instances.len()
            ))
            .into()),
            Observation::Unknown(reason) => Err(ManualRetryRequired(format!(
                "The engine cannot be verified before launch: {reason}"
            ))
            .into()),
        }
    }
}

impl<O: EngineOs> Runtime for Adapter<O> {
    type Payload = Snapshot;
    type Work = Work;

    fn capture(&mut self, binding: &Binding, _: &[Game]) -> Result<Entry<Snapshot>> {
        self.guard(binding)?;
        if !self.profile.accept_launcher_model_state {
            bail!("The launcher model-state acknowledgment is required before capture");
        }
        if self.profile.stop.is_none() {
            bail!("No stop method is configured; the engine cannot be paused safely");
        }
        // Acquire ownership before any stop is possible.
        self.claims.claim(binding)?;
        // Validate the launcher and seal its evidence (read-only).
        let plan = resolve_plan(
            &self.profile.launcher.path,
            self.profile.launcher.working_dir.as_deref(),
        )
        .context("The launcher cannot be resolved; capture is refused")?;
        let evidence = capture_evidence(&plan).context("Launcher evidence capture failed")?;
        // Observe the exact target. No mutation happens here.
        let captured = capture_target(&mut self.os, &self.profile)?;
        let sealed_profile = seal_value(&self.profile)?;
        let sealed_stop = seal_value(&self.profile.stop)?;
        let sealed_evidence = seal_value(&evidence)?;
        let (original_pid, original_created_at, sealed_launch) = match &captured {
            Some(instance) => (
                instance.found.pid,
                instance.found.created_at,
                seal(&instance.launch)?,
            ),
            None => (0, 0, String::new()),
        };
        let stage = if captured.is_some() {
            Stage::Captured
        } else {
            Stage::Absent
        };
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
            launch_receipt: None,
            replacement: None,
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
        if entry.restore_complete
            && (entry.payload.pause_complete || entry.payload.stage != Stage::ReadyVerified)
        {
            bail!("Custom-engine completion conflicts with recovery progress");
        }
        Ok(())
    }

    fn validate_transition(&self, old: &Snapshot, new: &Snapshot) -> Result<()> {
        old.validate_transition(new)
    }

    fn begin(&self, payload: &mut Snapshot, _: Intent) -> Result<()> {
        payload.begin();
        self.drain_deadline.set(None);
        self.startup_deadline.set(None);
        Ok(())
    }

    fn complete(&self, payload: &Snapshot, intent: Intent) -> bool {
        intent == Intent::Pause && payload.pause_complete
    }

    fn note(&self, payload: &Snapshot) -> String {
        if payload.stage != Stage::Absent && self.profile.ready.is_none() {
            return "Engine readiness is process-verified only; no readiness probe is configured."
                .to_string();
        }
        String::new()
    }

    fn retry(&self, _: &Binding) {
        self.retry.set(true);
        self.drain_deadline.set(None);
        self.startup_deadline.set(None);
    }

    fn plan(&mut self, entry: &Entry<Snapshot>, intent: Intent) -> Result<Planned<Snapshot, Work>> {
        self.validate(entry, &[])?;
        let mut snapshot = entry.payload.clone();
        if self.retry.replace(false) {
            snapshot.begin();
        }
        let operation = match intent {
            Intent::Reconcile => bail!("Custom-engine control requires a reconciled direction"),
            Intent::Pause => match snapshot.stage {
                Stage::Absent => Operation::VerifyStop,
                Stage::Captured => {
                    self.busy_gate(snapshot.original_pid)?;
                    snapshot.stage = Stage::StopIntent;
                    Operation::DispatchStop
                }
                Stage::StopIntent => Operation::DispatchStop,
                Stage::StopDispatched => Operation::VerifyStop,
                Stage::StoppedVerified => Operation::VerifyStop,
                // A restore-stage engine being paused again is a direction
                // change the coordinator resolves with begin() first.
                Stage::StartIntent | Stage::StartDispatched | Stage::ReadyVerified => {
                    bail!("Cannot pause from a restore stage; reconcile the direction first")
                }
            },
            Intent::Restore => match snapshot.stage {
                Stage::Absent => Operation::VerifyRestore,
                Stage::StoppedVerified => {
                    snapshot.stage = Stage::StartIntent;
                    Operation::DispatchLaunch
                }
                Stage::StartIntent => Operation::DispatchLaunch,
                Stage::StartDispatched => Operation::VerifyReady,
                Stage::ReadyVerified => Operation::VerifyRestore,
                // Pausing mid-flight is a direction change the coordinator
                // resolves with begin() first.
                // begin() resets a direction change to Captured; the launcher
                // dispatch observes the real state and reconciles a running
                // instance or relaunches an absent one.
                Stage::Captured | Stage::StopIntent | Stage::StopDispatched => {
                    snapshot.stage = Stage::StartIntent;
                    Operation::DispatchLaunch
                }
            },
        };
        Ok(Planned {
            checkpoint: snapshot.clone(),
            work: Work {
                snapshot,
                operation,
            },
        })
    }

    fn execute(&mut self, binding: &Binding, work: Work) -> Result<Outcome<Snapshot>> {
        self.guard(binding)?;
        let mut snapshot = work.snapshot;
        snapshot.validate()?;
        let mut restore_complete = false;
        match work.operation {
            Operation::DispatchStop => {
                // A fresh stop replaces any previous stop-command receipt.
                self.stop_helper = None;
                let captured = reconstruct_captured(&snapshot)?;
                match stop_target(&mut self.os, &self.profile, &captured)? {
                    super::target::StopResult::AlreadyGone => {
                        snapshot.stage = Stage::StopDispatched;
                    }
                    super::target::StopResult::TerminateIssued => {
                        snapshot.stage = Stage::StopDispatched;
                    }
                    super::target::StopResult::CommandIssued(helper) => {
                        self.stop_helper = Some(helper);
                        snapshot.stage = Stage::StopDispatched;
                    }
                }
            }
            Operation::VerifyStop => {
                if snapshot.stage == Stage::Absent {
                    // Nothing was ever captured; the pause is trivially done.
                    snapshot.pause_complete = true;
                    return Ok(Outcome {
                        payload: snapshot,
                        restore_complete: false,
                    });
                }
                let captured = reconstruct_captured(&snapshot)?;
                let confirmation = match self.stop_helper.as_ref() {
                    Some(helper) => confirm_stop(&mut self.os, &self.profile, &captured, helper)?,
                    // Recovered without the stop-command handle: confirm by
                    // absence rather than re-running a non-idempotent command.
                    None => confirm_gone(&mut self.os, &captured)?,
                };
                match confirmation {
                    Confirmation::Stopped => {
                        snapshot.stage = Stage::StoppedVerified;
                        snapshot.pause_complete = true;
                        self.stop_helper = None;
                        self.drain_deadline.set(None);
                    }
                    Confirmation::Running => {
                        bail!("The engine is still running; pause incomplete");
                    }
                }
            }
            Operation::DispatchLaunch => {
                self.dispatch_launch(&mut snapshot)?;
            }
            Operation::VerifyReady => {
                let probe = Probe::new(&self.profile)?;
                let observed = match self.os.observe(&self.profile.target_exe)? {
                    Observation::One(found) => {
                        snapshot.replacement = Some(Replacement {
                            pid: found.pid,
                            created_at: found.created_at,
                            path: found.path,
                        });
                        probe
                            .ready(&self.profile, &mut self.os, found.pid)
                            .observation
                    }
                    Observation::Absent => ReadyObservation::NotReady,
                    Observation::Ambiguous(instances) => {
                        return Err(ManualRetryRequired(format!(
                            "{} processes match the engine; restore is held for manual resolution",
                            instances.len()
                        ))
                        .into());
                    }
                    Observation::Unknown(reason) => {
                        return Err(ManualRetryRequired(format!(
                            "The engine cannot be verified after launch: {reason}"
                        ))
                        .into());
                    }
                };
                match observed {
                    ReadyObservation::Ready | ReadyObservation::ProcessOnly => {
                        snapshot.stage = Stage::ReadyVerified;
                        self.startup_deadline.set(None);
                        restore_complete = true;
                    }
                    ReadyObservation::NotReady => {
                        if let Some(deadline) = self.startup_deadline.get()
                            && Instant::now() >= deadline
                        {
                            self.startup_deadline.set(None);
                            let message = "The engine did not become ready within its startup timeout; \
                                           manual resolution is required";
                            return Err(ManualRetryRequired(message.into()).into());
                        }
                        bail!("The engine is starting but not ready yet");
                    }
                    ReadyObservation::Unknown(category) => {
                        return Err(ManualRetryRequired(format!(
                            "Readiness could not be determined ({category:?}); restore held"
                        ))
                        .into());
                    }
                }
            }
            Operation::VerifyRestore => {
                if snapshot.stage == Stage::Absent {
                    // No obligation; restoration is complete with nothing to do.
                    return Ok(Outcome {
                        payload: snapshot,
                        restore_complete: true,
                    });
                }
                match self.os.observe(&self.profile.target_exe)? {
                    Observation::One(found) => {
                        snapshot.replacement = Some(Replacement {
                            pid: found.pid,
                            created_at: found.created_at,
                            path: found.path,
                        });
                        snapshot.stage = Stage::ReadyVerified;
                        restore_complete = true;
                    }
                    _ => {
                        return Err(ManualRetryRequired(
                            "The engine is not running after its restart; recovery retained".into(),
                        )
                        .into());
                    }
                }
            }
        }
        Ok(Outcome {
            payload: snapshot,
            restore_complete,
        })
    }
}
