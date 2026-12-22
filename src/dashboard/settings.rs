//! The Advanced settings pages and their draft: edits stay in `edit_config`
//! until saved, and follow the saved settings where the draft did not touch them.

use super::{Dashboard, Modal, SettingsPage, native::browse};
use crate::{
    app::{Action, Shared},
    config::Config,
    dashboard_theme::{self as design, CheckboxUi, FieldUi, Icon, Palette},
    tray,
};
use eframe::egui::*;
/// Carries unsaved Advanced edits over a change to the saved settings: a value
/// the draft did not touch follows the saved settings, and one it did touch
/// stays as typed. Providers are merged by stable `id` (never array index) so
/// adding, removing or reordering custom engines never misapplies edits.
/// Returns `None` when both sides changed in ways that do not fit together. A
/// draft that is not valid yet, such as a half-typed address, is kept: saving
/// it is refused until it is complete.
pub(super) fn rebase_draft(base: &Config, draft: &Config, saved: &Config) -> Option<Config> {
    use serde_json::Value;
    fn merge_providers(base: &[Value], draft: &[Value], saved: &[Value]) -> Option<Value> {
        if draft == base {
            return Some(Value::Array(saved.to_vec()));
        }
        if saved == base {
            return Some(Value::Array(draft.to_vec()));
        }
        fn by_id(list: &[Value]) -> std::collections::BTreeMap<&str, &Value> {
            list.iter()
                .filter_map(|v| v.get("id").and_then(Value::as_str).map(|id| (id, v)))
                .collect()
        }
        let base_map = by_id(base);
        let saved_map = by_id(saved);
        let draft_ids: std::collections::BTreeSet<&str> = draft
            .iter()
            .filter_map(|v| v.get("id").and_then(Value::as_str))
            .collect();
        let mut out = Vec::new();
        for item in draft {
            let id = item.get("id").and_then(Value::as_str)?;
            let merged = match (base_map.get(id), saved_map.get(id)) {
                (Some(b), Some(s)) => merge(b, item, s),
                (None, Some(s)) if item == *s => item.clone(),
                (None, Some(_)) => return None, // Conflicting addition of same ID.
                (Some(b), None) if item == *b => continue, // Removed in saved, untouched in draft.
                (Some(_), None) => return None, // Edited in draft, removed in saved.
                (None, None) => item.clone(),   // Newly added in draft.
            };
            out.push(merged);
        }
        for item in saved {
            let id = item.get("id").and_then(Value::as_str)?;
            if !draft_ids.contains(id) && !base_map.contains_key(id) {
                out.push(item.clone());
            }
        }
        Some(Value::Array(out))
    }
    fn merge(base: &Value, draft: &Value, saved: &Value) -> Value {
        if draft == base {
            return saved.clone();
        }
        if saved == base {
            return draft.clone();
        }
        match (base, draft, saved) {
            (Value::Object(base), Value::Object(draft), Value::Object(saved)) => Value::Object(
                draft
                    .iter()
                    .map(|(key, value)| {
                        let other = |map: &serde_json::Map<String, Value>| {
                            map.get(key).cloned().unwrap_or(Value::Null)
                        };
                        (key.clone(), merge(&other(base), value, &other(saved)))
                    })
                    .collect(),
            ),
            (Value::Array(base), Value::Array(draft), Value::Array(saved))
                if base.len() == draft.len() && draft.len() == saved.len() =>
            {
                Value::Array(
                    base.iter()
                        .zip(draft)
                        .zip(saved)
                        .map(|((base, draft), saved)| merge(base, draft, saved))
                        .collect(),
                )
            }
            // Both changed the same value: the edit on screen wins.
            _ => draft.clone(),
        }
    }
    let value = |config: &Config| serde_json::to_value(config).ok();
    let (base_v, draft_v, saved_v) = (value(base)?, value(draft)?, value(saved)?);
    let mut merged_v = merge(&base_v, &draft_v, &saved_v);
    if let (Some(b), Some(d), Some(s)) = (
        base_v.get("providers").and_then(Value::as_array),
        draft_v.get("providers").and_then(Value::as_array),
        saved_v.get("providers").and_then(Value::as_array),
    ) {
        merged_v["providers"] = merge_providers(b, d, s)?;
    }
    let merged: Config = serde_json::from_value(merged_v).ok()?;
    if merged.validate().is_err() && draft.validate().is_ok() {
        return None;
    }
    Some(merged)
}
/// A duration in seconds, from the smallest accepted value up to a day.
fn seconds(ui: &mut Ui, label: &str, value: &mut f64, min: f64, dirty: &mut bool) {
    ui.horizontal_wrapped(|ui| {
        let label = ui.label(label);
        *dirty |= ui
            .add(
                DragValue::new(value)
                    .speed(0.5)
                    .range(min..=86400.0)
                    .max_decimals(1)
                    .suffix(" s"),
            )
            .labelled_by(label.id)
            .on_hover_text("Drag to change, or click to type.")
            .changed();
    });
}
fn string_list(ui: &mut Ui, label: &str, list: &mut Vec<String>, dirty: &mut bool) {
    ui.collapsing(label, |ui| {
        let mut remove = None;
        for (index, value) in list.iter_mut().enumerate() {
            ui.push_id((label, index), |ui| {
                ui.horizontal(|ui| {
                    *dirty |= ui.path_field(value).changed();
                    if ui.button("Remove").clicked() {
                        remove = Some(index);
                    }
                });
            });
        }
        if let Some(index) = remove {
            list.remove(index);
            *dirty = true;
        }
        if ui.button("Add entry").clicked() {
            list.push(String::new());
            *dirty = true;
        }
    });
}
impl Dashboard {
    pub(super) fn advanced(&mut self, ui: &mut Ui, s: &Shared, p: Palette) {
        ui.heading("Advanced settings");
        ui.colored_label(
            p.muted,
            "Edits apply when you save them. Notification and appearance choices apply at once.",
        );
        ui.add_space(design::GAP);
        p.card().inner_margin(8).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                ui.spacing_mut().interact_size.y = 34.0;
                for (page, label) in [
                    (SettingsPage::General, "General"),
                    (SettingsPage::Detection, "Detection"),
                    (SettingsPage::LMStudio, "LM Studio"),
                    (SettingsPage::Ollama, "Ollama"),
                    (SettingsPage::Hermes, "Hermes"),
                    (SettingsPage::Basalt, "Basalt"),
                    (SettingsPage::Apps, "Other apps"),
                    (SettingsPage::CustomEngines, "Custom engines"),
                    (SettingsPage::Recovery, "Recovery"),
                    (SettingsPage::Diagnostics, "Diagnostics"),
                ] {
                    if design::chip(ui, label, self.settings_page == page, p).clicked()
                        && self.settings_page != page
                    {
                        self.validation.clear();
                        self.custom_editor.clear_sensitive();
                        self.keep_basalt_key();
                        self.settings_page = page;
                    }
                }
            });
        });
        ui.add_space(design::GAP);
        p.card().show(ui,|ui| {
            ui.set_min_width(ui.available_width());
            ui.add_enabled_ui(!s.commands.settings_pending,|ui| {
                match self.settings_page {
                    SettingsPage::General=> {
                        ui.heading("General");
                        let mut startup=tray::startup_enabled();
                        if ui.styled_checkbox(&mut startup,"Start when I sign in to Windows").changed(){tray::request_startup(&self.shared,startup,&self.folder);}
                        let mut visual=s.config.notifications_enabled;let mut sound=s.config.sound_enabled;
                        let changed=ui.styled_checkbox(&mut visual,"Windows notifications").changed() | ui.styled_checkbox(&mut sound,"Sound for notifications").changed();
                        if changed {self.action(Action::NotificationPreferences{visual,sound},"Notification preferences");}
                        ui.add_space(8.0);ui.label("Appearance");
                        let mut appearance=s.config.appearance;
                        ComboBox::from_id_salt("appearance").selected_text(match appearance {crate::config::Appearance::System=>"Follow Windows",crate::config::Appearance::Light=>"Light",crate::config::Appearance::Dark=>"Dark"}).show_ui(ui,|ui| {
                            for (value,label) in [(crate::config::Appearance::System,"Follow Windows"),(crate::config::Appearance::Light,"Light"),(crate::config::Appearance::Dark,"Dark")] {ui.selectable_value(&mut appearance,value,label);}
                        });
                        if appearance!=s.config.appearance {self.action(Action::Appearance(appearance),"Appearance");}
                        ui.colored_label(p.muted,"High contrast follows Windows colors. Closing the window keeps GamePause in the tray.");
                        ui.add_space(8.0);let label=ui.label("Pause AI / Resume AI shortcut");
                        self.dirty |= ui.add(design::text_field(&mut self.edit_config.pause_hotkey).hint_text("None, for example Ctrl+Alt+P")).labelled_by(label.id).changed();
                        ui.colored_label(p.muted,"Works everywhere, including in games. Needs Ctrl, Alt or Win plus one key. Leave empty for no shortcut.");
                        self.save_bar(ui,s,p);
                        if ui.button("Keyboard help").clicked(){self.modal=Some(Modal::Help);}
                    },
                    SettingsPage::Detection=> {
                        ui.heading("Game detection");
                        ui.colored_label(p.muted,"Launcher metadata and registered paths identify games. Running apps helps you add missed executables.");
                        seconds(ui,"Look for running games every",&mut self.edit_config.poll_seconds,0.5,&mut self.dirty);
                        self.dirty |= ui.styled_checkbox(&mut self.edit_config.suggest_unknown_games,"Point out fullscreen programs that look like games").changed();
                        ui.colored_label(p.muted,"A suggestion only: AI is never paused for a program until you add it.");
                        seconds(ui,"Look for newly installed games every",&mut self.edit_config.discovery_seconds,10.0,&mut self.dirty);
                        string_list(ui,"Additional game folders",&mut self.edit_config.game_roots,&mut self.dirty);
                        string_list(ui,"Steam roots",&mut self.edit_config.steam_roots,&mut self.dirty);
                        string_list(ui,"Epic manifest folders",&mut self.edit_config.epic_manifest_dirs,&mut self.dirty);
                        string_list(ui,"Excluded executable names",&mut self.edit_config.excluded_executables,&mut self.dirty);
                        if ui.button("Refresh game list").on_hover_text("Look for newly installed games now.").clicked(){self.action(Action::Refresh,"Discovery refresh");}
                        self.save_bar(ui,s,p);
                    },
                    SettingsPage::LMStudio=> {
                        ui.heading("LM Studio");
                        let editable=!s.provider_pending(crate::provider::Kind::LMStudio);
                        if !editable {ui.colored_label(p.accent,"Restore pending LM Studio recovery before editing its connection.");}
                        ui.add_enabled_ui(editable,|ui| {
                            if let Some(crate::config::Provider::LMStudio{enabled,connection,..})=self.edit_config.providers.iter_mut().find(|p|p.kind()==crate::provider::Kind::LMStudio) {
                                self.dirty |= ui.styled_checkbox(enabled,"Enable LM Studio control").changed();
                                self.dirty |= ui.labelled_field("Server address on this PC",&mut connection.endpoint).changed();
                                let label=ui.label("LM Studio command-line tool (lms.exe)");
                                ui.horizontal(|ui| {self.dirty|=ui.path_field(&mut connection.lms_path).labelled_by(label.id).changed();if ui.button("Browse...").clicked(){match browse(self.owner){Ok(Some(path))=>{connection.lms_path=path;self.dirty=true;},Ok(None)=>(),Err(e)=>self.validation=format!("File picker: {e:#}")}}});
                                self.dirty |= ui.styled_checkbox(&mut connection.stop_server_during_gaming,"Stop the captured server during gaming").changed();
                            } else {ui.label("No LM Studio entry is configured.");}
                        });
                        ui.colored_label(p.muted,"Restores captured load settings and verifies the original server state. No automatic downloads.");
                        self.save_bar(ui,s,p);
                    },
                    SettingsPage::Ollama=> {
                        ui.heading("Ollama");
                        ui.label("Unloads local models while paused and restores supported models afterward.");
                        let editable=!s.provider_pending(crate::provider::Kind::Ollama);
                        ui.add_enabled_ui(editable,|ui| {
                            if let Some(crate::config::Provider::Ollama{enabled,endpoint,prevent_reload,..})=self.edit_config.providers.iter_mut().find(|p|p.kind()==crate::provider::Kind::Ollama) {
                                self.dirty |= ui.styled_checkbox(enabled,"Pause Ollama").changed();
                                self.dirty |= ui.styled_checkbox(prevent_reload,"Close Ollama Desktop while paused").changed();
                                ui.collapsing("How restoration works", |ui| {
                                    ui.label("GGUF completion models return with their context and remaining keep-alive time. Embedding and other local models stay unloaded. Conversations, KV cache and other load options are not restored.");
                                    ui.label("Closing Desktop prevents requests from reloading models. Requires verified Windows Ollama 0.40.3; other installations keep ordinary unloading. Shutdown may cancel requests. External restarts are left alone. No models are downloaded.");
                                });
                                self.dirty |= ui.labelled_field("Server address on this PC",endpoint).changed();
                            } else {ui.label("No Ollama entry is configured.");}
                        });
                        if !editable {ui.colored_label(p.accent,"Finish pending Ollama recovery before turning it off or changing its endpoint.");}
                        self.save_bar(ui,s,p);
                        ui.hyperlink_to("Report Ollama problems or contribute fixes",concat!(env!("CARGO_PKG_REPOSITORY"),"/blob/main/CONTRIBUTING.md"));
                    },
                    SettingsPage::Hermes=> {
                        ui.heading("Hermes");
                        ui.label("Turns off local models while paused, then restores them.");
                        ui.label("If the gateway owns the runtime, it closes and reopens too.");
                        let editable = !s.provider_pending(crate::provider::Kind::Hermes);
                        if !editable { ui.colored_label(p.accent,"Finish pending Hermes recovery before changing its configuration."); }
                        ui.add_enabled_ui(editable,|ui| {
                            if let Some(crate::config::Provider::Hermes { enabled,home,.. }) = self.edit_config.providers.iter_mut().find(|p|p.kind()==crate::provider::Kind::Hermes) {
                                self.dirty |= ui.styled_checkbox(enabled,"Pause Hermes").changed();
                                let label=ui.label("Hermes data directory");
                                self.dirty |= ui.add(design::text_field(home).desired_width(720.0).hint_text("Automatic")).labelled_by(label.id).changed();
                            } else { ui.label("No Hermes entry is configured."); }
                        });
                        ui.collapsing("How restoration works", |ui| {
                            ui.label("Automatic uses HERMES_HOME or the Windows default. Only a verified local default-profile runtime is controlled; no models are downloaded.");
                            ui.label("Native pause leaves Hermes open. A gateway-owned runtime requires closing the gateway, suspending its messaging and background tasks. Its saved command and environment are encrypted for your Windows account and used to reopen it without a console.");
                            ui.label("Loaded models return with supported settings. Conversations and idle timing are not restored. If Hermes closes, reopen it to finish recovery. External restarts can override a pause.");
                        });
                        self.save_bar(ui,s,p);
                    },
                    SettingsPage::Basalt=> {
                        self.basalt_page(ui,s,p);
                    },
                    SettingsPage::Apps=> {
                        ui.heading("Other AI apps");
                        ui.colored_label(p.accent,"Not yet tested with real AI tools such as llama.cpp or KoboldCpp.");
                        ui.label("Choose the program file of a local AI server, for example llama-server.exe or koboldcpp.exe. GamePause stops that exact file when a game starts and starts it again afterwards with the same command line and folder.");
                        ui.label("Work in progress is interrupted. Environment variables set by a launcher are not kept. The saved start command is encrypted for your Windows account and never shown.");
                        let editable=!s.provider_pending(crate::provider::Kind::Process);
                        if !editable {ui.colored_label(p.accent,"Finish the pending restart before changing these apps.");}
                        ui.add_enabled_ui(editable,|ui| {
                            if let Some(crate::config::Provider::Process{enabled,apps,..})=self.edit_config.providers.iter_mut().find(|p|p.kind()==crate::provider::Kind::Process) {
                                self.dirty |= ui.styled_checkbox(enabled,"Stop these apps while gaming").changed();
                                let mut remove=None;
                                for (index,app) in apps.iter_mut().enumerate() {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(RichText::new(&app.name).strong());
                                        ui.colored_label(p.muted,&app.path);
                                        self.dirty |= ui.styled_checkbox(&mut app.relaunch,"Start again after gaming").changed();
                                        if ui.button("Remove").clicked(){remove=Some(index);}
                                    });
                                }
                                if let Some(index)=remove {apps.remove(index);self.dirty=true;}
                                if apps.is_empty(){ui.colored_label(p.muted,"No app chosen. Nothing is stopped.");}
                                if ui.button("Add app...").clicked(){
                                    match browse(self.owner){
                                        Ok(Some(path))=>{
                                            let name=super::game_rules::program_name(&path);
                                            apps.push(crate::config::ProcessApp{name,path,relaunch:true});
                                            self.dirty=true;
                                        },
                                        Ok(None)=>(),
                                        Err(e)=>self.validation=format!("File picker: {e:#}"),
                                    }
                                }
                            } else {ui.label("No entry for other apps is configured.");}
                        });
                        self.save_bar(ui,s,p);
                    },
                    SettingsPage::CustomEngines=> {
                        self.custom_engines_page(ui,s,p);
                    },
                    SettingsPage::Recovery=> {
                        ui.heading("Pause and recovery");
                        seconds(ui,"Resume AI after games close, in",&mut self.edit_config.restore_delay_seconds,0.0,&mut self.dirty);
                        seconds(ui,"Try again after a failure, in",&mut self.edit_config.retry_seconds,5.0,&mut self.dirty);
                        ui.label("Original model settings are saved before unloading. Partial failures retain recovery until verification succeeds. Ignoring a game does not erase pending recovery checks.");
                        ui.colored_label(if s.pending {p.accent}else{p.muted},if s.pending {"Recovery is pending"}else{"No saved recovery is pending"});
                        self.save_bar(ui,s,p);
                        ui.add_space(design::GAP);
                        if ui.add_enabled(crate::ui_commands::verify_available(s),Button::new("Test round-trip...")).clicked(){self.modal=Some(Modal::Verify);}
                        ui.colored_label(p.muted,"The test pauses and restores enabled LM Studio, Ollama, Hermes and Basalt. It requires no running games or pending recovery.");
                    },
                    SettingsPage::Diagnostics=> {
                        ui.heading("Read-only diagnostics");
                        if ui.add_enabled(!s.doctor_pending,Button::new(if s.doctor_pending {"Checking..."}else{"Check enabled providers"})).clicked(){self.action(Action::Doctor,"Read-only diagnostics");}
                        ui.colored_label(p.muted,"Uses saved connections. Does not start services or load/unload models.");
                        let report=crate::diagnostics::render(s);
                        ui.add(Label::new(report).wrap());
                        if design::button(ui,"Open logs and status folder",Icon::Folder,false,p).clicked(){tray::request_folder(&self.shared,&self.folder);}
                    },
                }
            });
            if !self.validation.is_empty(){ui.colored_label(p.error,&self.validation);}
            if !s.settings_error.is_empty(){ui.colored_label(p.error,&s.settings_error);}
        });
    }
    /// Back to the games. Unsaved edits are never left behind unmentioned.
    pub(super) fn leave_advanced(&mut self, s: &Shared) {
        if s.commands.settings_pending {
            // The save in progress decides whether anything is left unsaved.
        } else if self.dirty {
            self.modal = Some(Modal::Discard);
        } else {
            self.action(Action::AdvancedVisibility(false), "Close Advanced");
        }
    }
    pub(super) fn discard_draft(&mut self, s: &Shared) {
        self.edit_config = s.config.clone();
        self.edit_base = s.config.clone();
        self.edit_revision = s.revision;
        self.dirty = false;
        self.validation.clear();
        self.custom_editor.reset();
        self.basalt_editor.reset();
    }
    pub(super) fn save_bar(&mut self, ui: &mut Ui, s: &Shared, p: Palette) {
        ui.add_space(design::GAP);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    self.dirty && !s.commands.settings_pending,
                    Button::new("Save settings").fill(p.selected),
                )
                .clicked()
            {
                // The draft stays unsaved until the worker reports it saved, so
                // a refused save keeps everything that was typed.
                match self.seal_basalt_key() {
                    Ok(()) => self.save(self.edit_config.clone(), true),
                    Err(error) => self.validation = format!("{error:#}"),
                }
            }
            if ui
                .add_enabled(self.dirty, Button::new("Discard edits"))
                .clicked()
            {
                self.discard_draft(s);
            }
            if self.dirty {
                ui.colored_label(
                    p.muted,
                    if s.commands.settings_pending {
                        "Saving..."
                    } else {
                        "Unsaved changes"
                    },
                );
            }
        });
    }
}
