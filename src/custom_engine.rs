//! Custom inference engines: user-configured local servers that GamePause
//! stops through their exact process identity and restarts with the user's
//! own launcher script. This facade delivers the typed profile, its
//! structural validators and pure preset templates, plus the process
//! boundary: identity-classified observation, exact capture, dispatch-only
//! stop and absence confirmation. Routing, runtime wiring, HTTP probes and
//! UI arrive with later tickets; the boundary itself is injectable and
//! fully exercised against stand-ins in tests.
mod config;
mod native;
mod presets;
mod target;

pub use config::{
    BusyProbe, CustomProfile, Endpoint, Launcher, Preset, ProbeValue, ReadyProbe, StopMethod,
};
pub use native::WindowsEngineOs;
pub use presets::PresetTemplate;
pub use target::{
    Captured, Candidate, Confirmation, EngineOs, Helper, HelperState, Observation, StopResult,
    capture_target, classify, confirm_gone, confirm_stop, same_instance, scan_name, stop_target,
};

#[cfg(test)]
mod tests;
