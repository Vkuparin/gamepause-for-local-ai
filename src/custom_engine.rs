//! Custom inference engines: user-configured local servers that GamePause
//! stops through their exact process identity and restarts with the user's
//! own launcher script. This facade currently delivers the typed profile,
//! its structural validators and pure preset templates; routing, runtime,
//! probes and UI arrive with later tickets, and nothing here touches
//! processes, files or network.
mod config;
mod presets;

pub use config::{
    BusyProbe, CustomProfile, Endpoint, Launcher, Preset, ProbeValue, ReadyProbe, StopMethod,
};
pub use presets::PresetTemplate;

#[cfg(test)]
mod tests;
