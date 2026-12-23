//! Native command IDs and visibility shared by the dashboard and tray.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum Command {
    Automation = 101,
    Startup = 102,
    Refresh = 106,
    Resume = 113,
    Pause = 114,
    StopForUpdate = 115,
    Verify = 127,
    OpenFolder = 134,
    Quit = 135,
    OpenDashboard = 136,
    Doctor = 151,
}
impl Command {
    pub const ALL: [Self; 11] = [
        Self::Automation,
        Self::Startup,
        Self::Refresh,
        Self::Resume,
        Self::Pause,
        Self::StopForUpdate,
        Self::Verify,
        Self::OpenFolder,
        Self::Quit,
        Self::OpenDashboard,
        Self::Doctor,
    ];
    pub fn advanced(self) -> bool {
        matches!(
            self,
            Self::Startup | Self::Verify | Self::OpenFolder | Self::Doctor
        )
    }
    pub fn visible(self, advanced: bool) -> bool {
        !self.advanced() || advanced
    }
    pub fn from_id(id: i32) -> Option<Self> {
        Self::ALL.into_iter().find(|command| *command as i32 == id)
    }
}

pub fn allowed(shared: &crate::app::SharedState, command: Command) -> bool {
    let visible = shared
        .lock()
        .is_ok_and(|state| command.visible(state.config.advanced_settings_visible));
    if !visible {
        crate::app::local_result(
            shared,
            crate::commands::Outcome::Failed,
            "Advanced settings is hidden; show it before using this tool.",
        );
    }
    visible
}
pub fn verify_available(state: &crate::app::Shared) -> bool {
    state.config.advanced_settings_visible
        && state.config.any_provider_enabled()
        && state.active_mode
        && state.discovery_ready
        && state.detection_ok
        && !state.disabled
        && !state.pending
        && !state.manual_pause
        && !state.verifying
        && !state.activity.busy()
        && state.active_games.is_empty()
        && state.discovery_errors.is_empty()
}
pub fn verify_custom_available(state: &crate::app::Shared, profile_id: &str) -> bool {
    let profile_enabled =
        state.config.providers.iter().any(|p| {
            p.kind() == crate::provider::Kind::Custom && p.id() == profile_id && p.enabled()
        });
    let known_absent = state
        .custom_checks
        .get(profile_id)
        .filter(|report| report.config_revision == state.settings_revision)
        .is_some_and(|report| report.target_state == "absent");
    profile_enabled
        && !known_absent
        && state.config.advanced_settings_visible
        && state.active_mode
        && state.discovery_ready
        && state.detection_ok
        && !state.disabled
        && !state.pending
        && !state.manual_pause
        && !state.verifying
        && !state.activity.busy()
        && state.active_games.is_empty()
        && state.discovery_errors.is_empty()
}
