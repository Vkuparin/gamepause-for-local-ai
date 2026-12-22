//! Pure preset templates for the "Add engine" flow. Selecting a preset only
//! fills an editor draft; it creates no secrets, no stop commands, no extra
//! endpoints beyond the suggested address and nothing enabled.

use super::config::{
    BusyProbe, CustomProfile, DEFAULT_STARTUP_TIMEOUT_SECS, DEFAULT_STOP_TIMEOUT_SECS, Endpoint,
    Launcher, Preset, ReadyProbe, StopMethod,
};

/// What an "Add engine" entry starts from. Templates are classification
/// metadata plus suggestions; support for a preset is compiled, tested
/// knowledge and never a trusted setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresetTemplate {
    pub preset: Preset,
    /// Suggested editor label; the user may change it.
    pub suggested_name: &'static str,
    /// Suggested local `host:port`, editable; `None` leaves the endpoint unset.
    pub suggested_address: Option<&'static str>,
    /// The template holds the engine through its own API instead of stopping
    /// its process.
    pub api_hold: bool,
    /// Button text in the "Add engine" flow.
    pub label: &'static str,
}

impl PresetTemplate {
    /// Empty custom engine: the user fills in everything.
    pub fn generic() -> Self {
        Self {
            preset: Preset::Generic,
            suggested_name: "Custom engine",
            suggested_address: None,
            api_hold: false,
            label: "Add custom engine",
        }
    }
    /// Recommended for Basalt 0.10 and later: the running server unloads and
    /// holds itself through its HTTP API. The user adds the API key.
    pub fn basalt_api() -> Self {
        Self {
            preset: Preset::Basalt,
            suggested_name: "Basalt",
            suggested_address: Some("127.0.0.1:8080"),
            api_hold: true,
            label: "Add Basalt 0.10+ (API hold)",
        }
    }
    /// For Basalt versions without a usable hold API. Experimental (force-only tree stop validated live on Windows Basalt
    /// v0.7.0; see `docs/VALIDATION.md`): pre-populates only Basalt v0.7.0's
    /// live-observed read-only probes (`/v1/status` concurrency counts and
    /// `/health` HTTP 200), with no prefilled stop command, no force
    /// permission, and disabled by default.
    pub fn basalt() -> Self {
        Self {
            preset: Preset::Basalt,
            suggested_name: "Basalt",
            suggested_address: Some("127.0.0.1:8080"),
            api_hold: false,
            label: "Add older Basalt (process stop)",
        }
    }
    /// Every template the UI offers. No defaults exist for future engines.
    pub fn all() -> [Self; 3] {
        [Self::generic(), Self::basalt_api(), Self::basalt()]
    }
    /// An incomplete, disabled draft for the editor. Saving it unchanged is
    /// refused by `CustomProfile::validate`; the user must still add the API
    /// key, or choose an engine program, startup script and stop method.
    pub fn draft_profile(&self) -> CustomProfile {
        let (busy, ready) = match self.preset {
            Preset::Basalt if !self.api_hold => (
                Some(BusyProbe::JsonAllZero {
                    path: "/v1/status".into(),
                    fields: vec![
                        vec!["concurrency".into(), "running".into()],
                        vec!["concurrency".into(), "queued".into()],
                    ],
                }),
                Some(ReadyProbe::HttpStatus {
                    path: "/health".into(),
                }),
            ),
            _ => (None, None),
        };
        CustomProfile {
            name: self.suggested_name.to_string(),
            preset: self.preset,
            target_exe: String::new(),
            launcher: Launcher {
                path: String::new(),
                working_dir: None,
            },
            stop: self.api_hold.then_some(StopMethod::BasaltApi),
            stop_descendants: false,
            allow_unmonitored_interrupt: false,
            accept_launcher_model_state: false,
            endpoint: self.suggested_address.map(|address| Endpoint {
                address: address.to_string(),
                sealed_bearer: None,
            }),
            busy,
            ready,
            startup_timeout_secs: DEFAULT_STARTUP_TIMEOUT_SECS,
            stop_timeout_secs: DEFAULT_STOP_TIMEOUT_SECS,
            managed_start: Default::default(),
        }
    }
}
