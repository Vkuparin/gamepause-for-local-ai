//! Custom inference engines: user-configured local servers that GamePause
//! stops through their exact process identity and restarts with the user's
//! own launcher script. This facade delivers the typed profile, its
//! structural validators and pure preset templates, plus the process
//! boundary: identity-classified observation, exact capture, dispatch-only
//! stop and absence confirmation. Routing, runtime wiring and UI arrive
//! with later tickets; the bounded read-only HTTP observation helper is
//! here. The boundary itself is injectable and fully exercised against
//! stand-ins in tests.
mod activity;
mod basalt_api;
mod check;
mod config;
#[cfg(test)]
pub(crate) mod fake_basalt;
mod hold;
mod launch;
mod managed;
mod native;
mod presets;
mod probe;
mod session;
mod target;

/// Control route marker for custom engines. A custom provider's binding uses
/// this route for both `endpoint` and `configured_endpoint`; the real control
/// addresses live in the profile, not in a single shared route.
pub const ROUTE: &str = "local-custom";

pub use activity::{ServerActivity, answers_api, read_activity};
pub use check::{CheckReport, DiagnosticSummaryDto, check_profile};
pub use config::{
    BusyProbe, CustomProfile, DEFAULT_STARTUP_TIMEOUT_SECS, DEFAULT_STOP_TIMEOUT_SECS, Endpoint,
    Launcher, Preset, ProbeValue, ReadyProbe, STARTUP_TIMEOUT_RANGE, STOP_TIMEOUT_RANGE,
    StopMethod,
};
pub use hold::{
    GapReason, HoldAdapter, HoldOs, HoldSnapshot, HoldStage, HoldWork, Instance, hold_binding,
    validate_entry,
};
pub(crate) use launch::command_line_path;
pub use launch::{
    FileFingerprint, LaunchReceipt, LauncherEvidence, LauncherKind, LauncherPlan, build_command,
    build_quiet_command, capture_evidence, check_path, check_working_dir, default_working_dir,
    launcher_kind, verify_evidence,
};
pub use managed::{ManagedStart, ProgramToClose, protected_program};
pub use native::{WindowsEngineOs, resolve_plan};
pub use presets::PresetTemplate;
pub use probe::{
    BusyCheck, BusyObservation, MAX_PROBE_DEADLINE, MAX_PROBE_RESPONSE_BYTES, PROBE_DEADLINE,
    Probe, ProbeCategory, ProbeKind, ProbeObservation, ReadyCheck, ReadyObservation,
};
pub use session::{
    Adapter, ClaimBoundary, Clock, DRAIN_BUDGET, NoClaims, PAYLOAD_VERSION, Receipt, RefuseClaims,
    Replacement, Snapshot, Stage, SystemClock, VERSION, Work, binding,
};
pub use target::{
    Candidate, Captured, Confirmation, EngineOs, Helper, HelperState, Observation, StopResult,
    capture_target, classify, collapse_same_tree_roots, confirm_gone, confirm_stop, pid_in_tree,
    same_instance, scan_name, stop_target,
};

#[cfg(test)]
mod tests;
