//! Native Advanced settings page for Custom engines (ticket-07).
//!
//! Pure editor helpers live at the top for unit testing; UI rendering uses
//! only `edit_config` and tracked worker actions, never OS/network calls.
//! Bearer tokens are sealed locally with per-user DPAPI on explicit save and
//! cleared from memory immediately — plaintext never enters `edit_config`,
//! `Action`, logs, or clipboard.

use super::{
    Dashboard, Modal,
    native::{browse, browse_launcher},
};
use crate::{
    app::Shared,
    config::Provider,
    custom_engine::{
        BusyProbe, CustomProfile, DEFAULT_STARTUP_TIMEOUT_SECS, DEFAULT_STOP_TIMEOUT_SECS,
        Endpoint, Preset, PresetTemplate, ProbeValue, ReadyProbe, STARTUP_TIMEOUT_RANGE,
        STOP_TIMEOUT_RANGE, StopMethod,
    },
    dashboard_theme::{self as design, CheckboxUi, Palette},
};
use eframe::egui::*;

/// Ephemeral UI-only state for the Custom engines editor. Cleared on discard
/// or page switch so temporary bearer inputs never linger.
#[derive(Default)]
pub(super) struct CustomEngineEditor {
    pub selected_id: Option<String>,
    pub adding: bool,
    pub confirm_remove_id: Option<String>,
    /// Masked temporary bearer input; never copied into Config or Action.
    pub bearer_input: String,
    pub synced_id: Option<String>,
    pub endpoint_addr: String,
    pub working_dir: String,
    pub stop_working_dir: String,
    pub busy_enabled: bool,
    pub busy_path: String,
    pub busy_fields_text: String,
    pub ready_mode: usize,
    pub ready_path: String,
    pub ready_field_text: String,
    pub ready_value_type: usize,
    pub ready_bool: bool,
    pub ready_int: i64,
    pub ready_text: String,
    /// Optional user-entered engine version string for diagnostic summary copy.
    pub engine_version: String,
}

impl CustomEngineEditor {
    pub fn clear_sensitive(&mut self) {
        self.bearer_input.clear();
        self.confirm_remove_id = None;
        self.adding = false;
    }

    pub fn reset(&mut self) {
        self.clear_sensitive();
        self.synced_id = None;
    }

    /// The sealed token row. Returns whether the draft changed.
    fn bearer_fields(
        &mut self,
        ui: &mut Ui,
        p: Palette,
        profile: &mut CustomProfile,
        label: &str,
        validation_error: &mut Option<String>,
    ) -> bool {
        let mut dirty = false;
        let has_endpoint = profile.endpoint.is_some();
        let has_token = profile
            .endpoint
            .as_ref()
            .and_then(|e| e.sealed_bearer.as_ref())
            .is_some();
        ui.add_enabled_ui(has_endpoint, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("{label}:"));
                ui.colored_label(
                    p.muted,
                    if has_token {
                        "Saved, sealed for this Windows user"
                    } else {
                        "Not set"
                    },
                );
            });
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    TextEdit::singleline(&mut self.bearer_input)
                        .password(true)
                        .hint_text("Enter to set or replace"),
                );
                if ui
                    .add_enabled(
                        !self.bearer_input.is_empty(),
                        Button::new(if has_token { "Replace" } else { "Set" }),
                    )
                    .clicked()
                {
                    match seal_bearer_for_profile(&self.bearer_input) {
                        Ok(sealed) => {
                            if let Some(ep) = &mut profile.endpoint {
                                ep.sealed_bearer = Some(sealed);
                                dirty = true;
                            }
                            self.bearer_input.clear();
                        }
                        Err(e) => {
                            *validation_error = Some(format!("{e:#}"));
                        }
                    }
                }
                if has_token && ui.button("Clear").clicked() {
                    if let Some(ep) = &mut profile.endpoint {
                        ep.sealed_bearer = None;
                        dirty = true;
                    }
                    self.bearer_input.clear();
                }
            });
        });

        dirty
    }

    /// Everything an engine held through its own API needs.
    fn api_hold_fields(
        &mut self,
        ui: &mut Ui,
        p: Palette,
        profile: &mut CustomProfile,
        validation_error: &mut Option<String>,
    ) -> bool {
        let mut dirty = false;
        ui.colored_label(
            p.muted,
            "GamePause asks the running server to unload and refuse new requests, and releases it \
             afterwards. It never stops or starts the process. Basalt 0.10 or later is required.",
        );
        ui.add_space(4.0);
        ui.label("Basalt address (the server itself, not a proxy)");
        if ui
            .add(TextEdit::singleline(&mut self.endpoint_addr).hint_text("127.0.0.1:8080"))
            .changed()
        {
            let sealed_bearer = profile.endpoint.take().and_then(|e| e.sealed_bearer);
            let address = self.endpoint_addr.trim().to_string();
            profile.endpoint = (!address.is_empty()).then_some(Endpoint {
                address,
                sealed_bearer,
            });
            dirty = true;
        }
        dirty |= self.bearer_fields(ui, p, profile, "API key", validation_error);
        ui.colored_label(
            p.muted,
            "A server started without an API key accepts any text here.",
        );
        ui.add_space(4.0);
        ui.collapsing("Advanced options", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Reload timeout (seconds, at least 120 is always allowed)");
                dirty |= ui
                    .add(
                        DragValue::new(&mut profile.startup_timeout_secs)
                            .range(STARTUP_TIMEOUT_RANGE),
                    )
                    .changed();
            });
        });
        dirty
    }

    fn sync_from(&mut self, id: &str, profile: &CustomProfile) {
        if self.synced_id.as_deref() == Some(id) {
            return;
        }
        self.bearer_input.clear();
        self.synced_id = Some(id.to_string());
        self.endpoint_addr = profile
            .endpoint
            .as_ref()
            .map(|e| e.address.clone())
            .unwrap_or_default();
        self.working_dir = profile.launcher.working_dir.clone().unwrap_or_default();
        self.stop_working_dir = match &profile.stop {
            Some(StopMethod::Command { working_dir, .. }) => {
                working_dir.clone().unwrap_or_default()
            }
            _ => String::new(),
        };
        match &profile.busy {
            Some(BusyProbe::JsonAllZero { path, fields }) => {
                self.busy_enabled = true;
                self.busy_path = path.clone();
                self.busy_fields_text = format_dot_fields(fields);
            }
            None => {
                self.busy_enabled = false;
                self.busy_path.clear();
                self.busy_fields_text.clear();
            }
        }
        match &profile.ready {
            None => {
                self.ready_mode = 0;
                self.ready_path.clear();
                self.ready_field_text.clear();
                self.ready_value_type = 0;
                self.ready_bool = true;
                self.ready_int = 0;
                self.ready_text.clear();
            }
            Some(ReadyProbe::HttpStatus { path }) => {
                self.ready_mode = 1;
                self.ready_path = path.clone();
                self.ready_field_text.clear();
            }
            Some(ReadyProbe::JsonEquals {
                path,
                field,
                expected,
            }) => {
                self.ready_mode = 2;
                self.ready_path = path.clone();
                self.ready_field_text = field.join(".");
                match expected {
                    ProbeValue::Bool(v) => {
                        self.ready_value_type = 0;
                        self.ready_bool = *v;
                    }
                    ProbeValue::Int(v) => {
                        self.ready_value_type = 1;
                        self.ready_int = *v;
                    }
                    ProbeValue::Text(v) => {
                        self.ready_value_type = 2;
                        self.ready_text = v.clone();
                    }
                }
            }
        }
    }
}

/// Generate a stable unique provider ID once on Add; never derived from a
/// mutable display name.
pub(super) fn generate_custom_id(providers: &[Provider], preset: Preset) -> String {
    let prefix = match preset {
        Preset::Basalt => "basalt",
        Preset::Generic => "custom",
    };
    for index in 1..=9999 {
        let candidate = format!("{prefix}-{index}");
        if !providers.iter().any(|p| p.id() == candidate) {
            return candidate;
        }
    }
    format!("{prefix}-engine")
}

/// Neutral support classification text for a preset origin; compiled metadata
/// only, never a fake "verified" badge.
pub(super) fn preset_support_label(preset: Preset) -> &'static str {
    match preset {
        Preset::Basalt => "Experimental",
        Preset::Generic => "Custom",
    }
}

/// Convert comma- or newline-separated dot paths (`a.b, c`) into JSON key vectors.
pub(super) fn parse_dot_fields(text: &str) -> Vec<Vec<String>> {
    text.split([',', '\n', ';'])
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            entry
                .split('.')
                .map(str::trim)
                .filter(|seg| !seg.is_empty())
                .map(String::from)
                .collect::<Vec<_>>()
        })
        .filter(|segments| !segments.is_empty())
        .collect()
}

pub(super) fn format_dot_fields(fields: &[Vec<String>]) -> String {
    fields
        .iter()
        .map(|segments| segments.join("."))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Seal a bearer token locally with per-user DPAPI before placing it in
/// `edit_config`. Never includes the plaintext token in any error message.
pub(super) fn seal_bearer_for_profile(plaintext: &str) -> anyhow::Result<String> {
    if plaintext.is_empty() || plaintext.chars().any(char::is_control) {
        anyhow::bail!("Bearer token must be non-empty and free of control characters");
    }
    crate::process_session::seal_value(&plaintext.to_string())
        .map_err(|_| anyhow::anyhow!("Windows data protection could not seal the bearer token"))
}

impl Dashboard {
    pub(super) fn custom_engines_page(&mut self, ui: &mut Ui, s: &Shared, p: Palette) {
        let custom_count = self
            .edit_config
            .providers
            .iter()
            .filter(|prov| prov.kind() == crate::provider::Kind::Custom)
            .count();

        ui.horizontal_wrapped(|ui| {
            ui.heading("Custom engines");
            ui.add_space(design::GAP);
            if ui
                .add_enabled(custom_count < 8, Button::new("Add engine..."))
                .clicked()
            {
                self.custom_editor.adding = !self.custom_editor.adding;
            }
        });
        ui.colored_label(
            p.muted,
            "Pause other local inference servers: through Basalt's own API, or by stopping a \
             program and starting it again with your script.",
        );

        if self.custom_editor.adding {
            ui.add_space(8.0);
            p.card().show(ui, |ui| {
                ui.label(RichText::new("Choose a starting template").strong());
                ui.colored_label(
                    p.muted,
                    "Templates start disabled with no stop method selected. Nothing runs when \
                     adding a template.",
                );
                ui.horizontal_wrapped(|ui| {
                    for template in PresetTemplate::all() {
                        if ui.button(template.label).clicked() {
                            let id =
                                generate_custom_id(&self.edit_config.providers, template.preset);
                            let profile = template.draft_profile();
                            self.edit_config.providers.push(Provider::Custom {
                                id: id.clone(),
                                enabled: false,
                                profile: Box::new(profile),
                            });
                            self.custom_editor.selected_id = Some(id);
                            self.custom_editor.synced_id = None;
                            self.custom_editor.adding = false;
                            self.dirty = true;
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        self.custom_editor.adding = false;
                    }
                });
            });
        }

        ui.add_space(8.0);
        let rows: Vec<(String, String, Preset, bool)> = self
            .edit_config
            .providers
            .iter()
            .filter_map(|prov| match prov {
                Provider::Custom {
                    id,
                    enabled,
                    profile,
                } => Some((id.clone(), profile.name.clone(), profile.preset, *enabled)),
                _ => None,
            })
            .collect();

        if rows.is_empty() {
            ui.colored_label(p.muted, "No custom engines configured.");
        } else {
            let mut remove_id: Option<String> = None;
            for (id, name, preset, enabled) in &rows {
                let pending = s.provider_pending_id(id);
                let is_selected = self.custom_editor.selected_id.as_deref() == Some(id.as_str());
                ui.push_id(id.as_str(), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(name).strong());
                        ui.colored_label(p.muted, preset_support_label(*preset));
                        ui.colored_label(
                            if *enabled { p.accent } else { p.muted },
                            if *enabled { "enabled" } else { "disabled" },
                        );
                        if ui
                            .button(if is_selected { "Close" } else { "Edit" })
                            .clicked()
                        {
                            if is_selected {
                                self.custom_editor.selected_id = None;
                                self.custom_editor.clear_sensitive();
                            } else {
                                self.custom_editor.selected_id = Some(id.clone());
                                self.custom_editor.synced_id = None;
                            }
                        }
                        if ui.add_enabled(!pending, Button::new("Remove")).clicked() {
                            if *enabled {
                                self.custom_editor.confirm_remove_id = Some(id.clone());
                            } else {
                                remove_id = Some(id.clone());
                            }
                        }
                    });
                    if self.custom_editor.confirm_remove_id.as_deref() == Some(id.as_str()) {
                        ui.horizontal_wrapped(|ui| {
                            ui.colored_label(
                                p.accent,
                                format!("Remove enabled engine \"{name}\"?"),
                            );
                            if ui.button("Confirm remove").clicked() {
                                remove_id = Some(id.clone());
                                self.custom_editor.confirm_remove_id = None;
                            }
                            if ui.button("Cancel").clicked() {
                                self.custom_editor.confirm_remove_id = None;
                            }
                        });
                    }
                });
            }
            if let Some(id) = remove_id {
                self.edit_config.providers.retain(|prov| prov.id() != id);
                if self.custom_editor.selected_id.as_deref() == Some(id.as_str()) {
                    self.custom_editor.selected_id = None;
                    self.custom_editor.reset();
                }
                self.dirty = true;
            }
        }

        if let Some(selected_id) = self.custom_editor.selected_id.clone() {
            let pending = s.provider_pending_id(&selected_id);
            let exists = self
                .edit_config
                .providers
                .iter()
                .any(|prov| prov.id() == selected_id);
            if exists {
                ui.add_space(design::GAP);
                ui.separator();
                ui.push_id(("custom-editor", selected_id.as_str()), |ui| {
                    if pending {
                        ui.colored_label(
                            p.accent,
                            "Finish restoring this engine before changing its settings.",
                        );
                    }
                    let mut dirty = false;
                    let mut validation_error: Option<String> = None;
                    let owner = self.owner;
                    ui.add_enabled_ui(!pending, |ui| {
                        if let Some(Provider::Custom {
                            enabled, profile, ..
                        }) = self
                            .edit_config
                            .providers
                            .iter_mut()
                            .find(|prov| prov.id() == selected_id)
                        {
                            self.custom_editor.sync_from(&selected_id, profile);
                            ui.label(RichText::new(format!("{} — edit", profile.name)).strong());
                            ui.add_space(4.0);

                            ui.label("Name");
                            dirty |= ui.text_edit_singleline(&mut profile.name).changed();

                            if profile.holds_through_api() {
                                dirty |= self.custom_editor.api_hold_fields(
                                    ui,
                                    p,
                                    profile,
                                    &mut validation_error,
                                );
                                ui.add_space(6.0);
                                dirty |= ui
                                    .styled_checkbox(enabled, "Pause this engine while gaming")
                                    .changed();
                                return;
                            }
                            if profile.preset == Preset::Basalt {
                                ui.colored_label(
                                    p.muted,
                                    "This profile stops and restarts the Basalt process. For \
                                     Basalt 0.10 or later, add the API hold template instead.",
                                );
                            }

                            ui.label("Engine program (.exe)");
                            ui.horizontal(|ui| {
                                dirty |= ui.text_edit_singleline(&mut profile.target_exe).changed();
                                if ui.button("Browse...").clicked() {
                                    match browse(owner) {
                                        Ok(Some(path)) => {
                                            profile.target_exe = path;
                                            dirty = true;
                                        }
                                        Ok(None) => {}
                                        Err(e) => {
                                            validation_error = Some(format!("File picker: {e:#}"));
                                        }
                                    }
                                }
                            });

                            ui.label("Startup script (.bat, .cmd, .ps1, .exe)");
                            ui.horizontal(|ui| {
                                dirty |= ui
                                    .text_edit_singleline(&mut profile.launcher.path)
                                    .changed();
                                if ui.button("Browse...").clicked() {
                                    match browse_launcher(owner) {
                                        Ok(Some(path)) => {
                                            profile.launcher.path = path;
                                            dirty = true;
                                        }
                                        Ok(None) => {}
                                        Err(e) => {
                                            validation_error = Some(format!("File picker: {e:#}"));
                                        }
                                    }
                                }
                            });

                            ui.label("Stop method");
                            let stop_label = match &profile.stop {
                                None => "Choose stop method...",
                                Some(StopMethod::Command { .. }) => "Run a stop script",
                                Some(StopMethod::Terminate) => {
                                    "Terminate engine process (may interrupt work)"
                                }
                                Some(StopMethod::BasaltApi) => "Hold through the Basalt API",
                            };
                            ComboBox::from_id_salt(("stop-method", selected_id.as_str()))
                                .selected_text(stop_label)
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_label(
                                            matches!(
                                                profile.stop,
                                                Some(StopMethod::Command { .. })
                                            ),
                                            "Run a stop script",
                                        )
                                        .clicked()
                                        && !matches!(profile.stop, Some(StopMethod::Command { .. }))
                                    {
                                        profile.stop = Some(StopMethod::Command {
                                            path: String::new(),
                                            working_dir: None,
                                        });
                                        self.custom_editor.stop_working_dir.clear();
                                        dirty = true;
                                    }
                                    if ui
                                        .selectable_label(
                                            matches!(profile.stop, Some(StopMethod::Terminate)),
                                            "Terminate engine process (may interrupt work)",
                                        )
                                        .clicked()
                                        && !matches!(profile.stop, Some(StopMethod::Terminate))
                                    {
                                        profile.stop = Some(StopMethod::Terminate);
                                        dirty = true;
                                    }
                                });

                            match &mut profile.stop {
                                Some(StopMethod::Command { path, working_dir }) => {
                                    ui.label("Stop script");
                                    ui.horizontal(|ui| {
                                        dirty |= ui.text_edit_singleline(path).changed();
                                        if ui.button("Browse...").clicked() {
                                            match browse_launcher(owner) {
                                                Ok(Some(picked)) => {
                                                    *path = picked;
                                                    dirty = true;
                                                }
                                                Ok(None) => {}
                                                Err(e) => {
                                                    validation_error =
                                                        Some(format!("File picker: {e:#}"));
                                                }
                                            }
                                        }
                                    });
                                    ui.colored_label(
                                        p.muted,
                                        "Your stop script must stop only this engine instance.",
                                    );
                                    if !self.custom_editor.stop_working_dir.trim().is_empty() {
                                        *working_dir = Some(
                                            self.custom_editor.stop_working_dir.trim().to_string(),
                                        );
                                    }
                                }
                                Some(StopMethod::Terminate) => {
                                    ui.colored_label(
                                        p.accent,
                                        "Force termination is not graceful and may interrupt \
                                         active work or leave unsaved state behind.",
                                    );
                                    dirty |= ui
                                        .styled_checkbox(
                                            &mut profile.stop_descendants,
                                            "Also stop verified child processes (for multi-process \
                                             engines such as Basalt)",
                                        )
                                        .changed();
                                }
                                Some(StopMethod::BasaltApi) => (),
                                None => {
                                    ui.colored_label(
                                        p.muted,
                                        "Select a stop method before saving this profile.",
                                    );
                                }
                            }

                            ui.add_space(6.0);
                            ui.collapsing("Advanced options", |ui| {
                                ui.label("Launcher working directory");
                                if ui
                                    .add(
                                        TextEdit::singleline(&mut self.custom_editor.working_dir)
                                            .hint_text("Same folder as launcher"),
                                    )
                                    .changed()
                                {
                                    let trimmed = self.custom_editor.working_dir.trim();
                                    profile.launcher.working_dir = if trimmed.is_empty() {
                                        None
                                    } else {
                                        Some(trimmed.to_string())
                                    };
                                    dirty = true;
                                }

                                if let Some(StopMethod::Command { working_dir, .. }) =
                                    &mut profile.stop
                                {
                                    ui.label("Stop script working directory");
                                    if ui
                                        .add(
                                            TextEdit::singleline(
                                                &mut self.custom_editor.stop_working_dir,
                                            )
                                            .hint_text("Same folder as stop script"),
                                        )
                                        .changed()
                                    {
                                        let trimmed = self.custom_editor.stop_working_dir.trim();
                                        *working_dir = if trimmed.is_empty() {
                                            None
                                        } else {
                                            Some(trimmed.to_string())
                                        };
                                        dirty = true;
                                    }
                                }

                                ui.add_space(4.0);
                                ui.label("Local HTTP endpoint (optional, e.g. 127.0.0.1:8080)");
                                if ui
                                    .add(
                                        TextEdit::singleline(&mut self.custom_editor.endpoint_addr)
                                            .hint_text("None"),
                                    )
                                    .changed()
                                {
                                    let trimmed = self.custom_editor.endpoint_addr.trim();
                                    if trimmed.is_empty() {
                                        profile.endpoint = None;
                                    } else {
                                        let existing_bearer = profile
                                            .endpoint
                                            .as_ref()
                                            .and_then(|e| e.sealed_bearer.clone());
                                        profile.endpoint = Some(Endpoint {
                                            address: trimmed.to_string(),
                                            sealed_bearer: existing_bearer,
                                        });
                                    }
                                    dirty = true;
                                }

                                let has_endpoint = profile.endpoint.is_some();
                                dirty |= self.custom_editor.bearer_fields(
                                    ui,
                                    p,
                                    profile,
                                    "Bearer token",
                                    &mut validation_error,
                                );

                                ui.add_space(4.0);
                                ui.add_enabled_ui(has_endpoint, |ui| {
                                    let mut busy_changed = ui
                                        .styled_checkbox(
                                            &mut self.custom_editor.busy_enabled,
                                            "Busy probe (JSON counts all zero)",
                                        )
                                        .changed();
                                    if self.custom_editor.busy_enabled {
                                        ui.label("Busy probe path (e.g. /metrics)");
                                        busy_changed |= ui
                                            .text_edit_singleline(&mut self.custom_editor.busy_path)
                                            .changed();
                                        ui.label(
                                            "Count field paths (dot-separated, comma-separated)",
                                        );
                                        busy_changed |= ui
                                            .text_edit_singleline(
                                                &mut self.custom_editor.busy_fields_text,
                                            )
                                            .changed();
                                    }
                                    if busy_changed {
                                        profile.busy = if self.custom_editor.busy_enabled {
                                            Some(BusyProbe::JsonAllZero {
                                                path: self.custom_editor.busy_path.trim().into(),
                                                fields: parse_dot_fields(
                                                    &self.custom_editor.busy_fields_text,
                                                ),
                                            })
                                        } else {
                                            None
                                        };
                                        dirty = true;
                                    }

                                    ui.add_space(4.0);
                                    ui.label("Readiness probe");
                                    let ready_labels = [
                                        "None (process only)",
                                        "HTTP 200 status",
                                        "JSON field equals",
                                    ];
                                    let mut ready_changed = false;
                                    ComboBox::from_id_salt(("ready-mode", selected_id.as_str()))
                                        .selected_text(ready_labels[self.custom_editor.ready_mode])
                                        .show_ui(ui, |ui| {
                                            for (idx, label) in ready_labels.iter().enumerate() {
                                                if ui
                                                    .selectable_value(
                                                        &mut self.custom_editor.ready_mode,
                                                        idx,
                                                        *label,
                                                    )
                                                    .changed()
                                                {
                                                    ready_changed = true;
                                                }
                                            }
                                        });
                                    if self.custom_editor.ready_mode > 0 {
                                        ui.label("Readiness probe path (e.g. /health)");
                                        ready_changed |= ui
                                            .text_edit_singleline(
                                                &mut self.custom_editor.ready_path,
                                            )
                                            .changed();
                                    }
                                    if self.custom_editor.ready_mode == 2 {
                                        ui.label("JSON field path (dot-separated)");
                                        ready_changed |= ui
                                            .text_edit_singleline(
                                                &mut self.custom_editor.ready_field_text,
                                            )
                                            .changed();
                                        let type_labels = ["Boolean", "Integer", "Text"];
                                        ComboBox::from_id_salt((
                                            "ready-value-type",
                                            selected_id.as_str(),
                                        ))
                                        .selected_text(
                                            type_labels[self.custom_editor.ready_value_type],
                                        )
                                        .show_ui(
                                            ui,
                                            |ui| {
                                                for (idx, label) in type_labels.iter().enumerate() {
                                                    if ui
                                                        .selectable_value(
                                                            &mut self
                                                                .custom_editor
                                                                .ready_value_type,
                                                            idx,
                                                            *label,
                                                        )
                                                        .changed()
                                                    {
                                                        ready_changed = true;
                                                    }
                                                }
                                            },
                                        );
                                        match self.custom_editor.ready_value_type {
                                            0 => {
                                                ready_changed |= ui
                                                    .styled_checkbox(
                                                        &mut self.custom_editor.ready_bool,
                                                        "Expected true",
                                                    )
                                                    .changed();
                                            }
                                            1 => {
                                                ready_changed |= ui
                                                    .add(DragValue::new(
                                                        &mut self.custom_editor.ready_int,
                                                    ))
                                                    .changed();
                                            }
                                            _ => {
                                                ready_changed |= ui
                                                    .text_edit_singleline(
                                                        &mut self.custom_editor.ready_text,
                                                    )
                                                    .changed();
                                            }
                                        }
                                    }
                                    if ready_changed {
                                        profile.ready = match self.custom_editor.ready_mode {
                                            1 => Some(ReadyProbe::HttpStatus {
                                                path: self.custom_editor.ready_path.trim().into(),
                                            }),
                                            2 => {
                                                let expected =
                                                    match self.custom_editor.ready_value_type {
                                                        0 => ProbeValue::Bool(
                                                            self.custom_editor.ready_bool,
                                                        ),
                                                        1 => ProbeValue::Int(
                                                            self.custom_editor.ready_int,
                                                        ),
                                                        _ => ProbeValue::Text(
                                                            self.custom_editor.ready_text.clone(),
                                                        ),
                                                    };
                                                let field = self
                                                    .custom_editor
                                                    .ready_field_text
                                                    .split('.')
                                                    .map(str::trim)
                                                    .filter(|seg| !seg.is_empty())
                                                    .map(String::from)
                                                    .collect();
                                                Some(ReadyProbe::JsonEquals {
                                                    path: self
                                                        .custom_editor
                                                        .ready_path
                                                        .trim()
                                                        .into(),
                                                    field,
                                                    expected,
                                                })
                                            }
                                            _ => None,
                                        };
                                        dirty = true;
                                    }
                                });

                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.label("Startup timeout (seconds)");
                                    dirty |= ui
                                        .add(
                                            DragValue::new(&mut profile.startup_timeout_secs)
                                                .range(STARTUP_TIMEOUT_RANGE),
                                        )
                                        .changed();
                                    if ui.small_button("Reset").clicked() {
                                        profile.startup_timeout_secs = DEFAULT_STARTUP_TIMEOUT_SECS;
                                        dirty = true;
                                    }
                                });
                                ui.horizontal_wrapped(|ui| {
                                    ui.label("Stop timeout (seconds)");
                                    dirty |= ui
                                        .add(
                                            DragValue::new(&mut profile.stop_timeout_secs)
                                                .range(STOP_TIMEOUT_RANGE),
                                        )
                                        .changed();
                                    if ui.small_button("Reset").clicked() {
                                        profile.stop_timeout_secs = DEFAULT_STOP_TIMEOUT_SECS;
                                        dirty = true;
                                    }
                                });
                            });

                            ui.add_space(6.0);
                            if profile.busy.is_none() {
                                ui.colored_label(
                                    p.accent,
                                    "GamePause cannot tell whether this engine is generating. \
                                     Pausing may interrupt requests.",
                                );
                                dirty |= ui
                                    .styled_checkbox(
                                        &mut profile.allow_unmonitored_interrupt,
                                        "Allow pausing without an idle check",
                                    )
                                    .changed();
                            }
                            dirty |= ui
                                .styled_checkbox(
                                    &mut profile.accept_launcher_model_state,
                                    "Restart using my launcher; model state may change",
                                )
                                .changed();
                            dirty |= ui
                                .styled_checkbox(enabled, "Pause this engine while gaming")
                                .changed();
                        }
                    });
                    if dirty {
                        self.dirty = true;
                    }
                    if let Some(error) = validation_error {
                        self.validation = error;
                    }
                });
            }
        }

        self.save_bar(ui, s, p);

        if let Some(selected_id) = self.custom_editor.selected_id.clone() {
            let saved_profile = s.config.providers.iter().find_map(|prov| match prov {
                Provider::Custom {
                    id,
                    enabled,
                    profile,
                } if id == &selected_id => Some((*enabled, profile.name.clone())),
                _ => None,
            });
            if let Some((saved_enabled, saved_name)) = saved_profile {
                ui.add_space(design::GAP);
                ui.separator();
                ui.label(RichText::new("Saved profile checks").strong());
                let check_pending = s.custom_check_pending.contains(&selected_id);
                let can_check = !self.dirty && !check_pending && !s.commands.settings_pending;
                let can_test = !self.dirty
                    && !s.commands.settings_pending
                    && crate::ui_commands::verify_custom_available(s, &selected_id);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            can_check,
                            Button::new(if check_pending {
                                "Checking..."
                            } else {
                                "Check configuration"
                            }),
                        )
                        .clicked()
                    {
                        crate::app::request_check_custom(
                            &self.shared,
                            &self.tx,
                            selected_id.clone(),
                            s.settings_revision,
                        );
                    }
                    if ui
                        .add_enabled(can_test, Button::new("Test pause & restore..."))
                        .clicked()
                    {
                        self.modal = Some(Modal::VerifyCustomEngine {
                            id: selected_id.clone(),
                            name: saved_name.clone(),
                            revision: s.settings_revision,
                        });
                    }
                    if self.dirty {
                        ui.colored_label(p.muted, "Save settings first");
                    } else if !saved_enabled {
                        ui.colored_label(p.muted, "Enable and save to run a live test");
                    }
                });

                let test_entry = s
                    .custom_verify_reports
                    .get(&selected_id)
                    .filter(|(rev, _)| *rev == s.settings_revision);
                if let Some(report) = s.custom_checks.get(&selected_id) {
                    let stale = report.config_revision != s.settings_revision;
                    ui.colored_label(
                        if stale {
                            p.accent
                        } else if report.ok {
                            p.muted
                        } else {
                            p.error
                        },
                        if stale {
                            format!("Last check (stale — settings changed): {}", report.summary)
                        } else {
                            format!("Last check: {}", report.summary)
                        },
                    );
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Engine version (optional for diagnostics)");
                        ui.add(
                            TextEdit::singleline(&mut self.custom_editor.engine_version)
                                .hint_text("e.g. basalt 0.x"),
                        );
                        if ui.button("Copy diagnostic summary").clicked() {
                            let test_status = match test_entry {
                                Some((_, r)) if r.ok => "passed",
                                Some(_) => "failed",
                                None => "not_run",
                            };
                            let dto = report.diagnostic_dto(
                                test_status,
                                Some(&self.custom_editor.engine_version),
                            );
                            ui.ctx().copy_text(dto.to_clipboard_text());
                            crate::app::local_result(
                                &self.shared,
                                crate::commands::Outcome::Completed,
                                "Diagnostic summary copied (paths, tokens and bodies excluded).",
                            );
                        }
                    });
                } else {
                    ui.colored_label(p.muted, "Last check: Not checked");
                }
                if let Some((_, report)) = test_entry {
                    ui.colored_label(
                        if report.ok { p.accent } else { p.error },
                        format!("Last live test: {}", report.summary),
                    );
                    for step in &report.steps {
                        ui.colored_label(
                            if step.ok { p.muted } else { p.error },
                            format!("  - {}: {}", step.name, step.detail),
                        );
                    }
                }
            }
        }
    }
}
