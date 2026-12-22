//! Advanced settings page for Basalt servers held through their own HTTP API.
//! They are stored as custom-engine profiles with an API hold; this page is
//! their only editor. Starting such a server is an opt-in, see `managed`. The key stays in the password field until it is sealed
//! on save; it never enters `edit_config`, an `Action` or a log unsealed.

use super::{
    Dashboard, custom_engines, custom_engines::seal_bearer_for_profile, managed::ManagedEditor,
    managed::Section,
};
use crate::{
    app::Shared,
    config::{Config, Provider},
    custom_engine::{CustomProfile, Endpoint, Preset, PresetTemplate, STARTUP_TIMEOUT_RANGE},
    dashboard_theme::{self as design, CheckboxUi, FieldUi, Palette},
};
use eframe::egui::*;

/// The custom-engine limit; every engine and Basalt server counts.
pub(super) const MAX_ENGINES: usize = 8;

#[derive(Default)]
pub(super) struct BasaltEditor {
    /// The server shown when several are configured.
    selected: Option<String>,
    /// The server `address` belongs to.
    synced: Option<String>,
    address: String,
    key: String,
    managed: ManagedEditor,
}
impl BasaltEditor {
    /// Forget a typed key.
    pub(super) fn clear_sensitive(&mut self) {
        self.key.clear();
    }
    pub(super) fn reset(&mut self) {
        self.clear_sensitive();
        self.synced = None;
    }
    pub(super) fn has_typed_key(&self) -> bool {
        !self.key.is_empty()
    }
    #[cfg(test)]
    pub(super) fn type_key(&mut self, key: &str) {
        self.key = key.into();
    }
    fn select(&mut self, id: String) {
        self.selected = Some(id);
        self.reset();
    }
}

/// Saved and drafted API holds, as (id, name).
fn servers(config: &Config) -> Vec<(String, String)> {
    config
        .providers
        .iter()
        .filter_map(|provider| {
            let profile = provider.api_hold()?;
            Some((provider.id().to_owned(), profile.name.clone()))
        })
        .collect()
}
fn new_server(config: &Config) -> Provider {
    Provider::Custom {
        id: custom_engines::generate_custom_id(&config.providers, Preset::Basalt),
        enabled: false,
        profile: Box::new(PresetTemplate::basalt_api().draft_profile()),
    }
}
fn address(profile: &CustomProfile) -> String {
    profile
        .endpoint
        .as_ref()
        .map(|endpoint| endpoint.address.clone())
        .unwrap_or_default()
}

impl Dashboard {
    pub(super) fn basalt_page(&mut self, ui: &mut Ui, s: &Shared, p: Palette) {
        ui.heading("Basalt");
        ui.label(
            "Unloads the model and holds new requests while paused, then releases the server.",
        );
        ui.colored_label(p.muted, "Requires Basalt 0.10 or later.");

        let list = servers(&self.edit_config);
        let full = self
            .edit_config
            .providers
            .iter()
            .filter(|provider| provider.kind() == crate::provider::Kind::Custom)
            .count()
            >= MAX_ENGINES;
        // Nothing is configured until the first edit on this page.
        let mut draft = match list
            .iter()
            .find(|(id, _)| Some(id) == self.basalt_editor.selected.as_ref())
            .or(list.first())
        {
            Some((id, _)) => self
                .edit_config
                .providers
                .iter()
                .find(|provider| provider.id() == id)
                .cloned()
                .unwrap_or_else(|| new_server(&self.edit_config)),
            None => new_server(&self.edit_config),
        };
        let id = draft.id().to_owned();
        let fresh = list.is_empty();
        if fresh && full {
            ui.colored_label(
                p.accent,
                "Remove a custom engine first; GamePause supports eight in total.",
            );
            return;
        }
        if list.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                for (other, name) in &list {
                    if design::chip(ui, name, *other == id, p).clicked() && *other != id {
                        self.keep_basalt_key();
                        self.basalt_editor.select(other.clone());
                    }
                }
            });
        }
        let pending = s.provider_pending_id(&id);
        if pending {
            ui.colored_label(
                p.accent,
                "Finish pending Basalt recovery before turning it off or changing its address.",
            );
        }

        let mut remove = false;
        let mut changed = false;
        let mut typed_key = false;
        ui.push_id(("basalt", id.as_str()), |ui| {
            let Provider::Custom {
                enabled, profile, ..
            } = &mut draft
            else {
                return;
            };
            if self.basalt_editor.synced.as_deref() != Some(id.as_str()) {
                self.basalt_editor.reset();
                self.basalt_editor.address = address(profile);
                self.basalt_editor.synced = Some(id.clone());
            }
            let has_key = profile
                .endpoint
                .as_ref()
                .is_some_and(|endpoint| endpoint.sealed_bearer.is_some());
            let mut switched = false;
            ui.add_enabled_ui(!pending, |ui| {
                switched = ui.styled_checkbox(enabled, "Pause Basalt").changed();
                let label = ui.label("Server address (Basalt itself, not a proxy)");
                if ui
                    .add(
                        design::text_field(&mut self.basalt_editor.address)
                            .hint_text("127.0.0.1:8080"),
                    )
                    .labelled_by(label.id)
                    .changed()
                {
                    let sealed_bearer = profile.endpoint.take().and_then(|old| old.sealed_bearer);
                    // Kept even when empty, so that retyping it keeps the key.
                    profile.endpoint = Some(Endpoint {
                        address: self.basalt_editor.address.trim().to_owned(),
                        sealed_bearer,
                    });
                    changed = true;
                }
            });
            // A rotated key may be saved during a pause; the release needs it.
            let label = ui.label("API key");
            typed_key = ui
                .add(
                    design::text_field(&mut self.basalt_editor.key)
                        .password(true)
                        .hint_text(if has_key {
                            "Saved. Type a new key to replace it"
                        } else {
                            "Key the server was started with"
                        }),
                )
                .labelled_by(label.id)
                .changed();
            ui.colored_label(
                p.muted,
                "Encrypted for your Windows account. If the server has no key, enter any text.",
            );
            let section = Section {
                id: &id,
                shared: s,
                draft: &self.edit_config,
                owner: self.owner,
                palette: p,
            };
            changed |= CollapsingHeader::new("Start the server automatically")
                .id_salt(("managed-start", &id))
                .default_open(profile.managed_start.enabled)
                .show(ui, |ui| {
                    section.show(
                        ui,
                        &mut self.basalt_editor.managed,
                        &mut profile.managed_start,
                        &mut self.validation,
                    )
                })
                .body_returned
                .unwrap_or_default();
            ui.collapsing("How pausing works", |ui| {
                ui.label("Requests already running may finish first, for up to 60 seconds. Pausing never stops the process, and a failed request never falls back to stopping it.");
                ui.label("A server with one model loads it again when released. A server with several models loads each one on its next request. A pause set by something else is left alone.");
                ui.label("If the server restarts during a game, GamePause pauses it again. A server you start after the game is not paused, unless GamePause also starts this server for you.");
            });
            ui.collapsing("More options", |ui| {
                changed |= ui.labelled_field("Name", &mut profile.name).changed();
                ui.horizontal_wrapped(|ui| {
                    ui.label("Reload timeout (seconds, at least 120 is always allowed)");
                    changed |= ui
                        .add(
                            DragValue::new(&mut profile.startup_timeout_secs)
                                .range(STARTUP_TIMEOUT_RANGE),
                        )
                        .changed();
                });
                if !fresh {
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add_enabled(!full, Button::new("Add another server"))
                            .clicked()
                        {
                            let mut another = new_server(&self.edit_config);
                            if let Provider::Custom { id, profile, .. } = &mut another {
                                profile.name = format!("Basalt {}", list.len() + 1);
                                self.keep_basalt_key();
                                self.basalt_editor.select(id.clone());
                            }
                            self.edit_config.providers.push(another);
                            self.dirty = true;
                        }
                        remove = ui
                            .add_enabled(!pending, Button::new("Remove this server"))
                            .clicked();
                    });
                }
            });
            // Setting up the first server is a request to pause it.
            if fresh && !switched && (changed || typed_key) {
                *enabled = true;
            }
            changed |= switched;
        });
        if remove {
            self.edit_config
                .providers
                .retain(|provider| provider.id() != id);
            self.basalt_editor.selected = None;
            self.basalt_editor.reset();
            self.dirty = true;
        } else if changed || typed_key {
            if let Some(saved) = self
                .edit_config
                .providers
                .iter_mut()
                .find(|provider| provider.id() == id)
            {
                *saved = draft;
            } else {
                self.edit_config.providers.push(draft);
            }
            self.dirty = true;
        }
        if self.edit_config.providers.iter().any(|provider| {
            matches!(provider, Provider::Custom { enabled: true, profile, .. }
                if profile.preset == Preset::Basalt && !profile.holds_through_api())
        }) {
            ui.colored_label(
                p.accent,
                "Custom engines also has a Basalt profile that stops the process. Turn it off if \
                 it is the same server.",
            );
        }
        self.save_bar(ui, s, p);
        if s.config
            .providers
            .iter()
            .any(|provider| provider.id() == id)
        {
            self.profile_checks(ui, s, p, &id);
        }
    }

    /// Before the page or server on screen changes: a typed key stays part of
    /// the unsaved edits, encrypted, instead of being dropped without a word.
    pub(super) fn keep_basalt_key(&mut self) {
        if let Err(error) = self.seal_basalt_key() {
            self.validation = format!("The typed API key was not kept: {error:#}");
            self.basalt_editor.clear_sensitive();
        }
    }
    /// Move a typed key into the draft, encrypted. Called when saving.
    pub(super) fn seal_basalt_key(&mut self) -> anyhow::Result<()> {
        if self.basalt_editor.key.is_empty() {
            return Ok(());
        }
        let sealed = seal_bearer_for_profile(&self.basalt_editor.key)?;
        let id = self.basalt_editor.synced.clone();
        let endpoint = self
            .edit_config
            .providers
            .iter_mut()
            .find(|provider| Some(provider.id()) == id.as_deref())
            .and_then(|provider| match provider {
                Provider::Custom { profile, .. } => profile.endpoint.as_mut(),
                _ => None,
            });
        match endpoint {
            Some(endpoint) => endpoint.sealed_bearer = Some(sealed),
            None => anyhow::bail!("Enter the server address before saving its key"),
        }
        self.basalt_editor.key.clear();
        Ok(())
    }
}
