//! The part of the Basalt page that lets GamePause start a server itself:
//! what runs it, the conditions for a start, and the programs that may be
//! closed for memory. It edits the draft only.
use super::native::{browse, browse_launcher};
use crate::{
    app::Shared,
    config::Config,
    custom_engine::{ManagedStart, ProgramToClose},
    dashboard_theme::{self as design, CheckboxUi, Emphasis, FieldUi, Icon, Palette, Push},
    supervisor::ServerState,
};
use eframe::egui::*;
use windows_sys::Win32::Foundation::HWND;

const MAX_PROGRAMS: usize = 32;

/// Text of the number fields, which may be blank.
#[derive(Default)]
pub(super) struct ManagedEditor {
    ram: String,
    gpu: String,
}

/// Everything the section needs besides the draft it edits.
pub(super) struct Section<'a> {
    pub id: &'a str,
    pub shared: &'a Shared,
    pub draft: &'a Config,
    pub owner: HWND,
    pub palette: Palette,
}
impl Section<'_> {
    /// Returns whether something changed; a picker problem goes to `problem`.
    pub(super) fn show(
        &self,
        ui: &mut Ui,
        editor: &mut ManagedEditor,
        managed: &mut ManagedStart,
        problem: &mut String,
    ) -> bool {
        let p = self.palette;
        let mut changed = ui
            .styled_checkbox(
                &mut managed.enabled,
                "Start this server and keep it running",
            )
            .changed();
        if !managed.enabled {
            ui.colored_label(
                p.muted,
                "Off: GamePause never starts the server or stops its process.",
            );
            return changed;
        }
        self.status(ui);
        p.card().show(ui, |ui| {
            changed |= launcher(ui, p, self.owner, managed, problem);
            ui.add_space(design::GAP);
            changed |= conditions(ui, p, editor, managed);
            ui.add_space(design::GAP);
            changed |= self.programs(ui, managed, problem);
        });
        ui.collapsing("How starting works", |ui| {
            ui.label("The server starts after GamePause has checked for games, and only while no game runs and nothing holds AI paused. After a game it waits for the normal restore delay. A server that is already running is used as it is.");
            ui.label("If a game starts while the server is still loading, GamePause stops that start and tries again later. Once the server answers, it is only paused through its API and its process is left alone.");
            ui.label("A server that ends by itself is started again. After a run shorter than 5 minutes GamePause waits 1, 2, 4, 8 and then 10 minutes between tries. Quitting GamePause or turning this off leaves the server running.");
            ui.label("GamePause must be running and you must be signed in to Windows.");
        });
        changed
    }

    fn status(&self, ui: &mut Ui) {
        let p = self.palette;
        let Some(status) = self.shared.servers.get(self.id) else {
            ui.colored_label(p.muted, "Status appears here after saving.");
            return;
        };
        let color = match status.state {
            ServerState::Running => p.success,
            ServerState::BackingOff => p.accent,
            ServerState::NotRunning | ServerState::Waiting | ServerState::Starting => p.text,
        };
        ui.colored_label(color, status.text());
    }

    fn programs(&self, ui: &mut Ui, managed: &mut ManagedStart, problem: &mut String) -> bool {
        let p = self.palette;
        let mut changed = false;
        let available = managed.min_available_ram_mib.is_some();
        ui.add_enabled_ui(available, |ui| {
            changed |= ui
                .styled_checkbox(
                    &mut managed.close_programs,
                    "Close chosen programs when memory is short",
                )
                .changed();
        });
        if !available {
            ui.colored_label(p.muted, "Needs a minimum of available memory above.");
            return changed;
        }
        if !managed.close_programs {
            return changed;
        }
        ui.colored_label(
            p.muted,
            "Closed from the top, one at a time, only when a start is due and memory is all that \
             is missing. They are not opened again.",
        );
        changed |= program_list(ui, p, &mut managed.programs);
        if managed.programs.len() >= MAX_PROGRAMS {
            return changed;
        }
        let mut add = None;
        ui.horizontal_wrapped(|ui| {
            ComboBox::from_id_salt("add-running-program")
                .selected_text("Add a running program")
                .width(260.0)
                .show_ui(ui, |ui| {
                    let mut any = false;
                    for app in &self.shared.running_apps {
                        if self.refused(&app.path).is_some()
                            || managed.programs.iter().any(|program| {
                                crate::discovery::same_path(&program.path, &app.path)
                            })
                        {
                            continue;
                        }
                        any = true;
                        if ui
                            .selectable_label(false, &app.name)
                            .on_hover_text(&app.path)
                            .clicked()
                        {
                            add = Some(app.path.clone());
                        }
                    }
                    if !any {
                        ui.colored_label(p.muted, "No running programs to show yet");
                    }
                });
            if ui.button("Browse...").clicked() {
                match browse(self.owner) {
                    Ok(path) => add = path,
                    Err(error) => *problem = format!("File picker: {error:#}"),
                }
            }
        });
        if let Some(path) = add {
            match self.refused(&path) {
                Some(reason) => {
                    *problem = format!(
                        "{} cannot be closed for memory: {reason}",
                        crate::process_session::file_name(&path)
                    );
                }
                None => {
                    managed.programs.push(ProgramToClose {
                        path,
                        by_name: false,
                        force: false,
                    });
                    changed = true;
                }
            }
        }
        changed
    }

    /// The reason saving would refuse this program.
    fn refused(&self, path: &str) -> Option<&'static str> {
        self.draft.close_conflict(path, false).or_else(|| {
            self.shared
                .games
                .iter()
                .any(|game| crate::discovery::inside(path, &game.path))
                .then_some("it is an installed game")
        })
    }
}

fn launcher(
    ui: &mut Ui,
    p: Palette,
    owner: HWND,
    managed: &mut ManagedStart,
    problem: &mut String,
) -> bool {
    let mut changed = false;
    let label = ui.label("Script or program that runs the server (.bat, .cmd, .ps1, .exe)");
    ui.horizontal(|ui| {
        changed |= ui
            .path_field(&mut managed.launcher.path)
            .labelled_by(label.id)
            .changed();
        if ui.button("Browse...").clicked() {
            match browse_launcher(owner) {
                Ok(Some(path)) => {
                    managed.launcher.path = path;
                    changed = true;
                }
                Ok(None) => {}
                Err(error) => *problem = format!("File picker: {error:#}"),
            }
        }
    });
    ui.colored_label(
        p.muted,
        "Put the server's arguments in your script. It must run the server directly and end with \
         it, without start or a separate window. Its output goes to a log in the data folder.",
    );
    let label = ui.label("Start folder (optional)");
    let mut folder = managed.launcher.working_dir.clone().unwrap_or_default();
    if ui
        .add(design::text_field(&mut folder).hint_text("The script's own folder"))
        .labelled_by(label.id)
        .changed()
    {
        managed.launcher.working_dir = (!folder.is_empty()).then_some(folder);
        changed = true;
    }
    changed
}

fn conditions(
    ui: &mut Ui,
    p: Palette,
    editor: &mut ManagedEditor,
    managed: &mut ManagedStart,
) -> bool {
    let mut changed = mib_field(
        ui,
        "Start only with at least this much memory available (MiB)",
        &mut editor.ram,
        &mut managed.min_available_ram_mib,
    );
    changed |= mib_field(
        ui,
        "Start only while at most this much GPU memory is in use (MiB)",
        &mut editor.gpu,
        &mut managed.max_gpu_used_mib,
    );
    ui.colored_label(
        p.muted,
        "Leave a field blank to skip its check. The GPU with the most memory of its own counts. A \
         running server is never stopped for these limits.",
    );
    if managed.min_available_ram_mib.is_none() && managed.close_programs {
        managed.close_programs = false;
        changed = true;
    }
    changed
}
fn mib_field(ui: &mut Ui, label: &str, text: &mut String, value: &mut Option<u32>) -> bool {
    // Too large for the type is also too large for the settings.
    let parse = |text: &str| (!text.is_empty()).then(|| text.parse().unwrap_or(u32::MAX));
    // The draft was replaced: another server, a discard or a save.
    if parse(text) != *value {
        *text = value.map(|mib| mib.to_string()).unwrap_or_default();
    }
    let label = ui.label(label);
    let edited = ui
        .add(
            design::text_field(text)
                .desired_width(160.0)
                .hint_text("No limit"),
        )
        .labelled_by(label.id)
        .changed();
    if edited {
        text.retain(|c| c.is_ascii_digit());
        *value = parse(text);
    }
    edited
}

fn program_list(ui: &mut Ui, p: Palette, programs: &mut Vec<ProgramToClose>) -> bool {
    if programs.is_empty() {
        ui.colored_label(p.muted, "No program chosen. Nothing is closed.");
        return false;
    }
    let mut changed = false;
    let mut remove = None;
    let mut swap = None;
    let last = programs.len() - 1;
    for (index, program) in programs.iter_mut().enumerate() {
        ui.push_id(("program", index), |ui| {
            ui.horizontal_wrapped(|ui| {
                let arrow = |ui: &mut Ui, kind, name: &str, usable| {
                    ui.add_enabled_ui(usable, |ui| {
                        let response = Push::new("")
                            .icon(kind)
                            .emphasis(Emphasis::Plain)
                            .show(ui, p)
                            .on_hover_text(name);
                        response
                            .widget_info(|| WidgetInfo::labeled(WidgetType::Button, usable, name));
                        response.clicked()
                    })
                    .inner
                };
                if arrow(ui, Icon::Up, "Close earlier", index > 0) {
                    swap = Some((index, index - 1));
                }
                if arrow(ui, Icon::Down, "Close later", index < last) {
                    swap = Some((index, index + 1));
                }
                ui.label(RichText::new(program.name()).strong())
                    .on_hover_text(&program.path);
                changed |= ui
                    .styled_checkbox(&mut program.by_name, "Match by file name")
                    .changed();
                changed |= ui
                    .styled_checkbox(
                        &mut program.force,
                        "Force end if it does not exit within 10 s",
                    )
                    .changed();
                if ui.button("Remove").clicked() {
                    remove = Some(index);
                }
            });
        });
    }
    ui.colored_label(
        p.accent,
        "Forcing a program to end can lose unsaved work. Programs in the notification area often \
         ignore a normal close request.",
    );
    if let Some((from, to)) = swap {
        programs.swap(from, to);
        changed = true;
    }
    if let Some(index) = remove {
        programs.remove(index);
        changed = true;
    }
    changed
}
