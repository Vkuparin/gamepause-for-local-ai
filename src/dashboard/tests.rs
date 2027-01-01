use super::{
    activity::read_worker_log,
    bridge::dispatch,
    dialogs::confirmed_resume,
    game_rules::{program_name, set_ignored},
    native::native_options,
    view_data::{Tone, provider_status, rows, sort_rows},
    *,
};
use crate::{
    control::Activity,
    coordinator::{Report, State},
    dashboard_theme as design,
    discovery::Game,
    provider::{Guarantee, Kind},
};
use std::sync::Arc;
#[test]
fn idle_dashboard_repaints_when_a_suggestion_or_prompt_changes() {
    let mut s = Shared::default();
    let before = bridge::fingerprint(&s);
    assert_eq!(before, bridge::fingerprint(&s));
    s.suggestion = Some(r"D:\Fixture\unknown-game.exe".into());
    assert_ne!(before, bridge::fingerprint(&s));
    s.suggestion = None;
    assert_eq!(before, bridge::fingerprint(&s));
    s.ask_prompt.push("Fixture game".into());
    assert_ne!(before, bridge::fingerprint(&s));
    s.ask_prompt.clear();
    s.freed_bytes = 1024;
    assert_ne!(before, bridge::fingerprint(&s));
}
fn fixture() -> Shared {
    let mut s = Shared {
        activity: Activity::Paused,
        active_mode: true,
        pending: true,
        discovery_ready: true,
        detection_ok: true,
        ..Default::default()
    };
    s.config.appearance = crate::config::Appearance::Dark;
    for (name, platform) in [
        ("Stardew Valley", "Steam"),
        ("The Last of Us Part II", "Epic"),
        ("The Witcher 3: Wild Hunt — Remastered", "Steam"),
        ("Trine 4: The Nightmare Prince", "Steam"),
    ] {
        s.games.push(Game {
            identity: name.into(),
            name: name.into(),
            launcher: platform.into(),
            path: format!(r"D:\Fixture Games\{name}"),
        });
    }
    let mut active = crate::gameplay::fixtures::game(10416, 11);
    active.game = s.games[2].name.clone();
    active.path = s.games[2].path.clone();
    active.executable = format!(r"{}\game.exe", active.path);
    active.launcher = "Steam".into();
    s.active_games.push(active.clone());
    s.pausing_games.push(active.clone());
    s.restore_offer = Some(crate::gameplay::RestoreOffer {
        id: 42,
        games: vec![active],
    });
    s.provider_statuses = vec![Report {
        id: s.config.providers[0].id().into(),
        kind: Kind::LMStudio,
        guarantee: Guarantee::CapturedConfiguration,
        state: State::Paused,
        pending: true,
        error: String::new(),
        retry_seconds: None,
        note: String::new(),
    }];
    s.running_apps = vec![
        crate::processes::RunningApp {
            name: "game.exe".into(),
            path: format!(r"{}\game.exe", s.games[2].path),
        },
        crate::processes::RunningApp {
            name: "missing-game.exe".into(),
            path: r"D:\Fixture Games\Unknown\missing-game.exe".into(),
        },
    ];
    s
}
fn dashboard(s: Shared) -> Dashboard {
    let (tx, _) = mpsc::channel();
    let (_, rx) = mpsc::channel();
    Dashboard::new(
        Arc::new(Mutex::new(s)),
        tx,
        PathBuf::from("scratch/ui-fixture"),
        Arc::new(Mutex::new(rx)),
    )
}
#[test]
fn pending_recovery_and_idle_do_not_claim_verified_pause_or_current_residency() {
    let mut s = fixture();
    s.activity = Activity::Recovery;
    assert_eq!(hero(&s).look, Look::Attention);
    assert_ne!(hero(&s).title, "AI PAUSED");
    s.activity = Activity::Watching;
    s.pending = false;
    s.provider_statuses.clear();
    assert_eq!(hero(&s).look, Look::Running);
    // An app that is not running is not "Ready" to be paused.
    assert_eq!(provider_status(&s)[0].1, "Not running");
    // Idle text never states which models are loaded.
    s.lm_running = true;
    assert_eq!(provider_status(&s)[0].1, "Ready");
    if let Some(crate::config::Provider::Ollama { enabled, .. }) = s.config.providers.get_mut(1) {
        *enabled = true;
    }
    // Ollama is not on this PC: no line for it at all.
    assert_eq!(provider_status(&s).len(), 1);
    s.ollama_installed = true;
    let lines = provider_status(&s);
    assert_eq!(
        (lines[1].0.as_str(), lines[1].1),
        ("Ollama:", "Not running")
    );
    s.ollama_installed = false;
    s.ollama_running = true;
    assert_eq!(provider_status(&s)[1].1, "Ready");
    // Found absent at a game start: still nothing to show.
    s.ollama_running = false;
    s.provider_statuses.push(Report {
        id: s.config.providers[1].id().into(),
        kind: Kind::Ollama,
        guarantee: Guarantee::SupportedFields,
        state: State::Paused,
        pending: true,
        error: String::new(),
        retry_seconds: None,
        note: crate::ollama_session::NOT_RUNNING.into(),
    });
    assert_eq!(provider_status(&s).len(), 1);
    // LM Studio without its CLI is not listed either.
    s.lm_missing = true;
    assert!(provider_status(&s).is_empty());
    s.lm_missing = false;
    s.config = fixture().config;
    s.provider_statuses = fixture().provider_statuses;
    s.provider_statuses[0].state = State::Restored;
    assert_eq!(provider_status(&s)[0].1, "Models restored");
    s.config.automation_enabled = false;
    assert!(hero(&s).hint.contains("off"));
    assert!(hero(&s).game.is_some());
    s.detection_ok = false;
    assert!(hero(&s).game.is_none());
}
#[test]
fn every_activity_folds_into_one_of_four_looks() {
    use Activity::*;
    let mut s = fixture();
    for (activity, look, title) in [
        (Unknown, Look::Loading, "LOADING"),
        (Watching, Look::Running, "AI RUNNING"),
        (Observation, Look::Running, "AI RUNNING"),
        (Coexistence, Look::Running, "AI RUNNING"),
        (Paused, Look::Paused, "AI PAUSED"),
        (ManualHold, Look::Paused, "AI PAUSED"),
        (Countdown, Look::Paused, "AI PAUSED"),
        (Capturing, Look::Loading, "LOADING"),
        (WaitingForInference, Look::Loading, "LOADING"),
        (Unloading, Look::Loading, "LOADING"),
        (Restoring, Look::Loading, "LOADING"),
        (Verifying, Look::Loading, "LOADING"),
        (DetectionUnavailable, Look::Attention, "AI NEEDS ATTENTION"),
        (Recovery, Look::Attention, "AI NEEDS ATTENTION"),
        (PartialFailure, Look::Attention, "AI NEEDS ATTENTION"),
    ] {
        s.activity = activity;
        let hero = hero(&s);
        assert_eq!((hero.look, hero.title), (look, title), "{activity:?}");
    }
    s.activity = Capturing;
    s.provider_statuses[0].state = State::Restored;
    assert_eq!(provider_status(&s)[0].1, "Pausing AI");
    s.activity = Restoring;
    s.provider_statuses[0].state = State::Paused;
    assert_eq!(provider_status(&s)[0].1, "Resuming AI");
    s.provider_statuses[0].state = State::Failed;
    assert_eq!(provider_status(&s)[0].2, Tone::Error);
}
#[test]
fn columns_sort_both_ways_and_keep_name_order_within_ties() {
    let mut s = fixture();
    let path = s.games[3].path.clone();
    set_ignored(&mut s.config, &path, true);
    let names = |sort| {
        let mut entries = rows(&s, Page::Games, "");
        sort_rows(&mut entries, sort, false);
        entries
            .into_iter()
            .map(|r| r.name.chars().take(7).collect::<String>())
            .collect::<Vec<_>>()
    };
    assert_eq!(names((0, true))[0], "Stardew");
    assert_eq!(names((0, false))[0], "Trine 4");
    assert_eq!(
        names((1, true)),
        ["The Las", "Stardew", "The Wit", "Trine 4"]
    );
    assert_eq!(names((2, true))[3], "Trine 4");
    assert_eq!(names((2, false))[0], "Trine 4");
}
#[test]
fn game_tables_filter_dedupe_and_preserve_exclusions() {
    let mut s = fixture();
    s.games.push(s.games[0].clone());
    assert_eq!(rows(&s, Page::Games, "").len(), 4);
    assert_eq!(rows(&s, Page::Games, "witcher")[0].pid, Some(10416));
    let path = s.games[0].path.clone();
    set_ignored(&mut s.config, &path, true);
    assert!(rows(&s, Page::Games, "stardew")[0].ignored);
    assert_eq!(rows(&s, Page::Ignored, "").len(), 1);
    set_ignored(&mut s.config, &path, false);
    assert!(rows(&s, Page::Ignored, "").is_empty());
    assert_eq!(
        rows(&s, Page::Running, "missing")[0].platform,
        "Unrecognized"
    );
}
#[test]
fn success_toasts_expire_unchanged_results_and_errors_persist() {
    let start = Instant::now();
    let mut toast = Toast::new();
    let mut s = Shared::default();
    s.commands.local(Outcome::Completed, "Settings saved");
    assert!(toast.message(&s, start).is_some());
    assert!(toast.message(&s, start + Duration::from_secs(6)).is_none());
    s.commands.local(Outcome::Failed, "Save refused");
    assert!(
        toast
            .message(&s, start + Duration::from_secs(60))
            .unwrap()
            .1
    );
    assert!(
        toast
            .message(&s, start + Duration::from_secs(120))
            .is_some()
    );
}
#[test]
fn a_dismissed_failure_returns_only_after_a_new_command() {
    let now = Instant::now();
    let mut toast = Toast::new();
    let mut s = Shared::default();
    s.commands.local(Outcome::Failed, "Save refused");
    assert!(toast.message(&s, now).is_some());
    toast.dismiss(&s);
    assert!(toast.message(&s, now).is_none());
    s.commands.local(Outcome::Failed, "Save refused");
    assert!(toast.message(&s, now).is_some());
}
/// One frame of the whole dashboard with these keys pressed.
fn draw_keys(d: &mut Dashboard, ctx: &Context, s: &Shared, keys: &[Key]) {
    let _ = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1114.0, 848.0))),
            events: keys
                .iter()
                .map(|key| Event::Key {
                    key: *key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                })
                .collect(),
            ..Default::default()
        },
        |ctx| d.draw(ctx, s),
    );
}
fn context() -> Context {
    let ctx = Context::default();
    design::fonts(&ctx);
    ctx
}
#[test]
fn help_and_messages_leave_an_open_dialog_alone() {
    let mut s = fixture();
    s.config.advanced_settings_visible = true;
    let mut d = dashboard(s.clone());
    let ctx = context();
    d.validation = "Check these settings: fixture".into();
    d.modal = Some(Modal::Add {
        name: "Typed name".into(),
        path: String::new(),
        auto: true,
    });
    draw_keys(&mut d, &ctx, &s, &[Key::F1]);
    assert!(matches!(&d.modal, Some(Modal::Add { name, .. }) if name == "Typed name"));
    assert!(d.validation.is_empty(), "a page's message is not repeated");
    // The dialog's own message stays while it is open.
    d.validation = "Enter a game name.".into();
    draw_keys(&mut d, &ctx, &s, &[]);
    assert_eq!(d.validation, "Enter a game name.");
    d.modal = None;
    draw_keys(&mut d, &ctx, &s, &[Key::F1]);
    assert!(matches!(d.modal, Some(Modal::Help)));
}
#[test]
fn leaving_advanced_asks_about_unsaved_edits_and_an_open_list_keeps_escape() {
    let mut s = fixture();
    s.config.advanced_settings_visible = true;
    let (tx, rx) = mpsc::channel();
    let mut d = dashboard(s.clone());
    d.tx = tx;
    let ctx = context();
    draw_keys(&mut d, &ctx, &s, &[]);
    Popup::open_id(&ctx, Id::new("fixture list"));
    draw_keys(&mut d, &ctx, &s, &[Key::Escape]);
    assert!(d.modal.is_none() && rx.try_recv().is_err());
    Popup::close_all(&ctx);
    d.edit_config.pause_hotkey = "Ctrl+Alt+P".into();
    d.dirty = true;
    d.leave_advanced(&s);
    assert!(matches!(d.modal, Some(Modal::Discard)) && rx.try_recv().is_err());
    d.modal = None;
    d.discard_draft(&s);
    d.leave_advanced(&s);
    assert!(rx.try_recv().is_ok());
}
#[test]
fn a_refresh_keeps_an_unfinished_draft_and_a_typed_key() {
    let mut s = fixture();
    s.config.advanced_settings_visible = true;
    let mut d = dashboard(s.clone());
    let ctx = context();
    // Half-typed: not a valid shortcut yet.
    d.edit_config.pause_hotkey = "Ctrl+".into();
    d.dirty = true;
    assert!(d.edit_config.validate().is_err());
    s.revision += 1;
    draw_keys(&mut d, &ctx, &s, &[]);
    assert_eq!(d.edit_config.pause_hotkey, "Ctrl+");
    assert!(d.dirty && d.validation.is_empty());

    // Only a new key was typed for a saved server.
    d.discard_draft(&s);
    s.config.providers.push(sample_api_hold("basalt-1"));
    s.revision += 1;
    d.settings_page = SettingsPage::Basalt;
    draw_keys(&mut d, &ctx, &s, &[]);
    d.basalt_editor.type_key("new key");
    d.dirty = true;
    s.revision += 1;
    draw_keys(&mut d, &ctx, &s, &[]);
    assert!(d.dirty && d.basalt_editor.has_typed_key());
    // Changing the page keeps it as an encrypted, unsaved edit.
    d.keep_basalt_key();
    assert!(!d.basalt_editor.has_typed_key() && d.dirty);
    assert_ne!(d.edit_config, s.config);
    assert!(!format!("{:?}", d.edit_config).contains("new key"));
}
#[test]
fn a_refused_save_keeps_the_edits_and_a_finished_one_clears_them() {
    let mut s = fixture();
    s.config.advanced_settings_visible = true;
    let mut d = dashboard(s.clone());
    let ctx = context();
    d.edit_config.restore_delay_seconds = 45.;
    d.dirty = true;
    d.save(d.edit_config.clone(), true);
    s.commands.settings_pending = true;
    draw_keys(&mut d, &ctx, &s, &[]);
    assert!(d.dirty);
    // Refused: the saved settings did not change.
    s.commands.settings_pending = false;
    s.revision += 1;
    draw_keys(&mut d, &ctx, &s, &[]);
    assert!(d.dirty);
    assert_eq!(d.edit_config.restore_delay_seconds, 45.);
    // Saved.
    s.config = d.edit_config.clone();
    s.revision += 1;
    draw_keys(&mut d, &ctx, &s, &[]);
    assert!(!d.dirty);
    assert_eq!(d.edit_config, s.config);
}
#[test]
fn arrow_keys_walk_a_long_table_and_keep_the_row_in_view() {
    let mut s = fixture();
    for index in 0..60 {
        s.games.push(Game {
            identity: format!("game-{index}"),
            name: format!("Zeta {index:02}"),
            launcher: "Steam".into(),
            path: format!(r"D:\Fixture Games\Zeta {index:02}"),
        });
    }
    let mut d = dashboard(s.clone());
    let ctx = context();
    let all = rows(&s, Page::Games, "");
    d.selected = Some(all[0].path.clone());
    d.reveal = d.selected.clone().map(|path| (path, 2));
    for _ in 0..3 {
        draw_keys(&mut d, &ctx, &s, &[]);
    }
    for expected in all.iter().take(40).skip(1) {
        draw_keys(&mut d, &ctx, &s, &[Key::ArrowDown]);
        assert_eq!(d.selected.as_ref(), Some(&expected.path));
        draw_keys(&mut d, &ctx, &s, &[]);
        draw_keys(&mut d, &ctx, &s, &[]);
    }
}
#[test]
fn a_program_that_holds_the_gpu_is_named() {
    let mut s = Shared {
        activity: Activity::ManualHold,
        external_holds: Some("My renderer".into()),
        ..Default::default()
    };
    let status = crate::presentation::status(&s);
    assert_eq!(status.game.as_deref(), Some("Paused for My renderer"));
    assert_eq!(status.tray_lines()[1], "Paused for My renderer");
    s.external_holds = Some("x".repeat(300));
    assert!(crate::presentation::status(&s).game.unwrap().len() < 70);
    s.activity = Activity::Restoring;
    assert_eq!(crate::presentation::status(&s).game, None);
}
#[test]
fn program_names_drop_only_the_exe_ending() {
    for (path, name) in [
        (r"C:\Games\Play.EXE", "Play"),
        ("play.exe", "play"),
        (r"C:\Games\notes.txt", "notes.txt"),
        (".exe", ".exe"),
        ("ääé", "ääé"),
    ] {
        assert_eq!(program_name(path), name);
    }
}
#[test]
fn gameplay_resume_opens_unchecked_modal_and_does_not_send_restore() {
    let s = fixture();
    let (tx, rx) = mpsc::channel();
    let (_, ui_rx) = mpsc::channel();
    let mut d = Dashboard::new(
        Arc::new(Mutex::new(s.clone())),
        tx,
        PathBuf::from("scratch"),
        Arc::new(Mutex::new(ui_rx)),
    );
    d.resume(&s);
    assert!(matches!(d.modal,Some(Modal::Resume(_,ref choices)) if choices.iter().all(|on|!*on)));
    assert!(rx.try_recv().is_err());
}
#[test]
fn gameplay_confirmation_refuses_stale_offers_busy_control_and_unselected_exclusions() {
    let mut s = fixture();
    let offer = s.restore_offer.clone().unwrap();
    assert!(
        matches!(confirmed_resume(&s,&offer,&[false]),Ok(Action::ConfirmedRestore{ignored,..}) if ignored.is_empty())
    );
    assert!(
        matches!(confirmed_resume(&s,&offer,&[true]),Ok(Action::ConfirmedRestore{ignored,..}) if ignored==vec![offer.games[0].executable.clone()])
    );
    s.restore_offer.as_mut().unwrap().id += 1;
    assert!(confirmed_resume(&s, &offer, &[true]).is_err());
    s.restore_offer = Some(offer.clone());
    s.activity = Activity::Restoring;
    assert!(confirmed_resume(&s, &offer, &[true]).is_err());
    s.activity = Activity::Paused;
    s.commands.settings_pending = true;
    assert!(confirmed_resume(&s, &offer, &[true]).is_err());
}
#[test]
fn recent_worker_log_has_a_read_cap_and_discards_partial_first_line() {
    let folder = PathBuf::from(format!("scratch/log-fixture-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let mut text = "x".repeat(70000);
    text.push_str("\nlast complete event\n");
    std::fs::write(folder.join("gamepause.log"), text).unwrap();
    assert_eq!(read_worker_log(&folder).unwrap(), "last complete event\n");
    std::fs::remove_file(folder.join("gamepause.log")).unwrap();
    std::fs::remove_dir(folder).unwrap();
}
#[test]
#[ignore = "opens only a fictional-state dashboard to exercise UI-thread lifecycle"]
fn ui_bridge_hides_reopens_and_stops_without_backend() {
    fn until(label: &str, mut ready: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready() {
            assert!(Instant::now() < deadline, "UI lifecycle timed out: {label}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    struct Cleanup;
    impl Drop for Cleanup {
        fn drop(&mut self) {
            close();
        }
    }
    let _cleanup = Cleanup;
    let s = Arc::new(Mutex::new(fixture()));
    let (tx, rx) = mpsc::channel();
    show(s, tx, PathBuf::from("scratch/ui-fixture"));
    until("window open", || UI_VISIBLE.load(Ordering::Relaxed));
    let ctx = BRIDGE
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .ctx
        .clone()
        .unwrap();
    ctx.send_viewport_cmd(ViewportCommand::Close);
    ctx.request_repaint();
    until("window close", || !UI_VISIBLE.load(Ordering::Relaxed));
    assert!(!needs_running_apps());
    theme_changed();
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        !UI_VISIBLE.load(Ordering::Relaxed),
        "A theme change must not reopen a closed dashboard"
    );
    let before = BRIDGE.lock().unwrap().as_ref().unwrap().fingerprint.clone();
    refresh();
    assert_eq!(before, BRIDGE.lock().unwrap().as_ref().unwrap().fingerprint);
    dispatch(UiRequest::Show);
    until("window open", || UI_VISIBLE.load(Ordering::Relaxed));
    dispatch(UiRequest::Resume);
    ctx.request_repaint();
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        rx.try_recv().is_err(),
        "Opening a warning must not send a restore action"
    );
    close();
    assert!(BRIDGE.lock().unwrap().is_none());
}
#[test]
fn activity_is_bounded_and_unchanged_frames_add_no_events() {
    let mut log = ActivityLog::new();
    let lines = |lines: &[&str]| lines.iter().map(|line| line.to_string()).collect();
    log.record(lines(&["games", "engine: ready"]));
    assert!(log.entries.is_empty(), "the page shows the first state");
    log.record(lines(&["games", "engine: failed"]));
    log.record(lines(&["games", "engine: failed"]));
    assert_eq!(log.entries.len(), 1);
    assert!(
        log.entries[0].ends_with("  engine: failed"),
        "only what changed"
    );
    log.record(lines(&["games"]));
    assert_eq!(log.entries.len(), 1, "a line that went away is no event");
    for index in 0..300 {
        log.record(vec![format!("event {index}")]);
    }
    assert_eq!(log.entries.len(), 160);
}
/// A failed release is told once, with its reason and no countdown in the history.
#[test]
fn a_failure_is_shown_once_on_the_activity_page() {
    let s = failed_release();
    let summary = crate::presentation::summarize(&s);
    let text = summary.ai_text();
    assert_eq!(text.matches("MiB short").count(), 1, "{text}");
    assert!(text.contains("Next automatic try within 57 s."), "{text}");
    let events = crate::presentation::event_lines(&s).join("\n");
    assert_eq!(events.matches("MiB short").count(), 1, "{events}");
    assert!(!events.contains("Next automatic try"), "{events}");
    let command = &s.commands.latest.as_ref().unwrap().message;
    assert!(crate::presentation::repeats_failure(&s, command));
    let mut other = s.clone();
    other.message = "Settings could not be read".into();
    assert!(
        crate::presentation::summarize(&other)
            .ai_text()
            .contains("Settings could not be read"),
        "another problem still shows"
    );
    let mut hidden = s;
    hidden.config.providers.pop();
    assert!(
        crate::presentation::summarize(&hidden)
            .ai_text()
            .contains("MiB short"),
        "a failure without its own row stays in the message"
    );
}
/// A Basalt server that GamePause starts could not load its model.
fn failed_release() -> Shared {
    let mut s = fixture();
    s.active_games.clear();
    s.pausing_games.clear();
    s.restore_offer = None;
    s.activity = Activity::PartialFailure;
    let mut server = sample_api_hold("basalt-1");
    if let crate::config::Provider::Custom { profile, .. } = &mut server {
        profile.managed_start.enabled = true;
    }
    s.config.providers = vec![server];
    let error = "the model did not load: it is 773 MiB short of GPU memory (needs 9720, has 8947). \
         Close other programs that use the GPU, or lower the server's maximum context. \
         Server log: managed-basalt-1.log in the data folder";
    s.message = format!("Restore failed — AI not restored: Basalt: {error}; recovery retained");
    s.commands.local(
        Outcome::Failed,
        format!("Restore failed: Basalt: {error}; recovery retained."),
    );
    s.provider_statuses = vec![Report {
        id: "basalt-1".into(),
        kind: Kind::Custom,
        guarantee: Guarantee::SupportedFields,
        state: State::Failed,
        pending: true,
        error: error.into(),
        retry_seconds: Some(57),
        note: String::new(),
    }];
    s
}
#[test]
fn all_pages_and_states_render_at_supported_sizes_and_dpi() {
    for dpi in [1.0, 1.25, 1.5, 1.75, 2.0] {
        for size in [vec2(620.0, 580.0), vec2(1114.0, 848.0), vec2(1500.0, 960.0)] {
            let mut d = dashboard(fixture());
            let ctx = Context::default();
            design::fonts(&ctx);
            for activity in [
                Activity::Unknown,
                Activity::Watching,
                Activity::Observation,
                Activity::DetectionUnavailable,
                Activity::Capturing,
                Activity::WaitingForInference,
                Activity::Unloading,
                Activity::Paused,
                Activity::ManualHold,
                Activity::Countdown,
                Activity::Restoring,
                Activity::Recovery,
                Activity::PartialFailure,
                Activity::Verifying,
                Activity::Coexistence,
            ] {
                let mut s = fixture();
                s.activity = activity;
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    ..Default::default()
                };
                ctx.set_pixels_per_point(dpi);
                let output = ctx.run(input, |ctx| d.draw(ctx, &s));
                assert!(!output.shapes.is_empty());
            }
            for page in [Page::Games, Page::Running, Page::Ignored, Page::Activity] {
                d.page = page;
                let output = ctx.run(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                        ..Default::default()
                    },
                    |ctx| d.draw(ctx, &fixture()),
                );
                assert!(!output.shapes.is_empty());
            }
            for page in [
                SettingsPage::General,
                SettingsPage::Detection,
                SettingsPage::Hermes,
                SettingsPage::LMStudio,
                SettingsPage::Ollama,
                SettingsPage::Basalt,
                SettingsPage::Apps,
                SettingsPage::Recovery,
                SettingsPage::Diagnostics,
            ] {
                d.page = Page::Games;
                d.settings_page = page;
                let mut s = fixture();
                s.config.advanced_settings_visible = true;
                let output = ctx.run(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                        ..Default::default()
                    },
                    |ctx| d.draw(ctx, &s),
                );
                assert!(!output.shapes.is_empty());
            }
        }
    }
}
#[test]
fn three_main_providers_and_other_apps_have_stable_visible_rows() {
    let mut s = fixture();
    s.hermes_installed = true;
    s.hermes_running = true;
    s.ollama_installed = true;
    for provider in &mut s.config.providers {
        match provider {
            crate::config::Provider::Hermes { enabled, .. }
            | crate::config::Provider::Ollama { enabled, .. } => *enabled = true,
            crate::config::Provider::Process { apps, .. } => apps.push(crate::config::ProcessApp {
                name: "Fixture server".into(),
                path: r"D:\Fixture\server.exe".into(),
                relaunch: true,
            }),
            _ => (),
        }
    }
    s.config.providers.reverse();
    assert_eq!(
        provider_status(&s)
            .iter()
            .map(|r| r.0.as_str())
            .collect::<Vec<_>>(),
        ["LM Studio:", "Ollama:", "Hermes:", "Other AI apps:"]
    );
    let mut d = dashboard(s.clone());
    let ctx = Context::default();
    design::fonts(&ctx);
    for size in [vec2(620.0, 580.0), vec2(1114.0, 848.0)] {
        let output = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                ..Default::default()
            },
            |ctx| d.draw(ctx, &s),
        );
        assert!(!output.shapes.is_empty());
        let measure = |d: &mut Dashboard, state: &Shared| {
            let mut bounds = Rect::NOTHING;
            let _ = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        let h = hero(state);
                        d.hero(
                            ui,
                            state,
                            &h,
                            design::Palette::for_mode(true, false, h.look),
                        );
                        bounds = Rect::from_min_max(
                            ui.max_rect().min,
                            pos2(ui.min_rect().right(), ui.cursor().top()),
                        );
                    });
                },
            );
            bounds
        };
        let four = measure(&mut d, &s);
        let mut one = s.clone();
        for provider in &mut one.config.providers {
            match provider {
                crate::config::Provider::Ollama { enabled, .. }
                | crate::config::Provider::Hermes { enabled, .. }
                | crate::config::Provider::Process { enabled, .. }
                | crate::config::Provider::Custom { enabled, .. } => *enabled = false,
                _ => (),
            }
        }
        let single = measure(&mut d, &one);
        assert!(
            four.height() > single.height() + 40.0,
            "extra provider rows must expand the card: four={four:?}, single={single:?}"
        );
        assert!(
            four.right() <= size.x + 1.0 && four.bottom() < size.y,
            "hero must fit the viewport"
        );
    }
}
#[test]
fn compact_provider_settings_fit_the_reported_window_without_expanding_details() {
    let mut state = fixture();
    state.config.advanced_settings_visible = true;
    let mut d = dashboard(state.clone());
    let ctx = Context::default();
    design::fonts(&ctx);
    for page in [
        SettingsPage::Hermes,
        SettingsPage::Ollama,
        SettingsPage::Basalt,
    ] {
        d.settings_page = page;
        let mut height = 0.0;
        for _ in 0..2 {
            let _ = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1110.0, 880.0))),
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        let start = ui.cursor().top();
                        d.advanced(
                            ui,
                            &state,
                            design::Palette::for_mode(true, false, Look::Running),
                        );
                        height = ui.cursor().top() - start;
                    });
                },
            );
        }
        assert!(
            height < 500.0,
            "provider settings should leave room for the hero and footer: {height}"
        );
    }
}
/// Render only fictional state. No watcher, provider, startup or config writes.
#[test]
#[ignore = "opens an isolated renderer window for visual review"]
fn ui_design_review_snapshots() {
    const STAGES: usize = 26;
    struct Review {
        d: Dashboard,
        stage: usize,
        frames: u32,
        start: Instant,
    }
    impl eframe::App for Review {
        /// Scroll the last page down to the part under review.
        fn raw_input_hook(&mut self, _: &Context, input: &mut RawInput) {
            if self.stage == 24 && self.frames < 3 {
                input.events.push(Event::PointerMoved(pos2(500.0, 600.0)));
                input.events.push(Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: vec2(0.0, -330.0),
                    modifiers: Modifiers::NONE,
                });
            }
        }
        fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
            // Exercise caption tinting on the isolated review window too.
            if let Some(owner) = native_window(frame) {
                self.d.owner = owner;
            }
            assert!(
                self.start.elapsed() < Duration::from_secs(60),
                "Screenshot renderer timed out"
            );
            let mut image = None;
            ctx.input(|i| {
                for e in &i.events {
                    if let Event::Screenshot { image: shot, .. } = e {
                        image = Some(shot.clone());
                    }
                }
            });
            if let Some(image) = image {
                let bytes = image
                    .pixels
                    .iter()
                    .flat_map(|pixel| pixel.to_array())
                    .collect::<Vec<_>>();
                let path = format!("scratch/ui-review/{:02}.png", self.stage);
                image::save_buffer(
                    &path,
                    &bytes,
                    image.size[0] as u32,
                    image.size[1] as u32,
                    image::ColorType::Rgba8,
                )
                .unwrap();
                self.stage += 1;
                self.frames = 0;
                if self.stage == STAGES {
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                    return;
                }
            }
            if self.stage >= STAGES {
                return;
            }
            let mut s = fixture();
            self.d.page = Page::Games;
            self.d.modal = None;
            let size = match self.stage {
                1 => vec2(620.0, 580.0),
                2 => vec2(1500.0, 960.0),
                _ => vec2(1114.0, 848.0),
            };
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
            match self.stage {
                3 => self.d.page = Page::Running,
                4 => {
                    self.d.page = Page::Ignored;
                    let path = s.games[0].path.clone();
                    set_ignored(&mut s.config, &path, true);
                }
                5..=11 => {
                    s.config.advanced_settings_visible = true;
                    self.d.settings_page = [
                        SettingsPage::General,
                        SettingsPage::Detection,
                        SettingsPage::LMStudio,
                        SettingsPage::Ollama,
                        SettingsPage::Apps,
                        SettingsPage::Recovery,
                        SettingsPage::Diagnostics,
                    ][self.stage - 5];
                }
                12 => {
                    self.d.modal =
                        Some(Modal::Resume(s.restore_offer.clone().unwrap(), vec![false]))
                }
                13 => {
                    self.d.modal = Some(Modal::Add {
                        name: "Fixture game".into(),
                        path: r"D:\Fixture Games\play.exe".into(),
                        auto: true,
                    })
                }
                14 => self.d.page = Page::Activity,
                15 => {
                    s.activity = Activity::PartialFailure;
                    s.config.appearance = crate::config::Appearance::Light;
                }
                16 | 18 => {
                    s.activity = Activity::Watching;
                    s.pending = false;
                    s.active_games.clear();
                    s.pausing_games.clear();
                    s.restore_offer = None;
                    s.provider_statuses[0].state = State::Restored;
                    s.provider_statuses[0].pending = false;
                    if self.stage == 18 {
                        s.config.appearance = crate::config::Appearance::Light;
                    }
                }
                19 => {
                    s.config.advanced_settings_visible = true;
                    s.config.providers.push(sample_api_hold("basalt-1"));
                    s.basalt_listening.insert("basalt-1".into());
                    s.activity = Activity::Watching;
                    s.pending = false;
                    self.d.settings_page = SettingsPage::Basalt;
                }
                // Three servers paused at once.
                20 => {
                    self.d.selected = None;
                    s.ollama_installed = true;
                    s.freed_bytes = 18_700_000_000;
                    s.config.providers.push(sample_api_hold("basalt-1"));
                    let report = |id: &str, kind, note: &str| Report {
                        id: id.into(),
                        kind,
                        guarantee: Guarantee::SupportedFields,
                        state: State::Paused,
                        pending: true,
                        error: String::new(),
                        retry_seconds: None,
                        note: note.into(),
                    };
                    for provider in &mut s.config.providers {
                        if let crate::config::Provider::Ollama { enabled, .. } = provider {
                            *enabled = true;
                        }
                    }
                    let ollama = s.config.providers[1].id().to_owned();
                    s.provider_statuses.push(report(&ollama, Kind::Ollama, ""));
                    s.provider_statuses.push(report(
                        "basalt-1",
                        Kind::Custom,
                        "Held through its API;",
                    ));
                }
                21 => {
                    s.config.advanced_settings_visible = true;
                    self.d.settings_page = SettingsPage::General;
                    self.d.dirty = true;
                    s.commands
                        .local(Outcome::Failed, "Could not save settings: fixture failure");
                }
                22 => {
                    s.active_games.clear();
                    s.pausing_games.clear();
                    s.restore_offer = None;
                    s.activity = Activity::ManualHold;
                    s.external_holds = Some("My renderer".into());
                }
                23 => {
                    s.config.advanced_settings_visible = true;
                    s.config.appearance = crate::config::Appearance::Light;
                    self.d.settings_page = SettingsPage::CustomEngines;
                    s.config.providers.push(sample_custom_provider(
                        "custom-1",
                        "Engine",
                        r"C:\AI\engine.exe",
                        false,
                    ));
                    self.d.custom_editor.selected_id = Some("custom-1".into());
                    self.d.edit_config = s.config.clone();
                }
                24 => {
                    s.config.advanced_settings_visible = true;
                    s.active_games.clear();
                    s.pausing_games.clear();
                    s.activity = Activity::Watching;
                    s.pending = false;
                    self.d.settings_page = SettingsPage::Basalt;
                    manage(&mut s);
                    self.d.dirty = false;
                    if self.frames == 0 {
                        // An earlier page drew this server with starting off.
                        ctx.data_mut(|data| data.clear());
                    }
                    self.d.edit_config = s.config.clone();
                }
                25 => {
                    if self.frames == 0 {
                        self.d.log = ActivityLog::new();
                    }
                    s = failed_release();
                    if self.frames < 3 {
                        s.provider_statuses[0].state = State::Restoring;
                        s.provider_statuses[0].error.clear();
                        s.message = "Restoring AI".into();
                        s.commands = Default::default();
                    }
                    self.d.page = Page::Activity;
                }
                17 => {
                    s.activity = Activity::Capturing;
                    s.pending = false;
                    s.provider_statuses[0].state = State::Pausing;
                }
                _ => (),
            }
            self.d.draw(ctx, &s);
            self.frames += 1;
            if self.frames == if self.stage == 24 { 30 } else { 6 } {
                ctx.send_viewport_cmd(ViewportCommand::Screenshot(Default::default()));
            }
            ctx.request_repaint_after(Duration::from_millis(40));
        }
    }
    /// Stand-in artwork, so the review shows icon tiles without reading any game.
    fn tile(size: usize, seed: usize) -> ColorImage {
        let tint = [[96, 168, 92], [70, 96, 150], [150, 132, 96], [60, 104, 190]][seed % 4];
        let mut image = ColorImage::filled([size, size], Color32::BLACK);
        for (index, pixel) in image.pixels.iter_mut().enumerate() {
            let (x, y) = (index % size, index / size);
            let shade = 0.55 + 0.45 * (x + y) as f32 / (2 * size) as f32;
            let band = if (y * 5 / size + seed).is_multiple_of(2) {
                1.0
            } else {
                0.82
            };
            let channel = |value: u8| (value as f32 * shade * band) as u8;
            *pixel = Color32::from_rgb(channel(tint[0]), channel(tint[1]), channel(tint[2]));
        }
        image
    }
    std::fs::create_dir_all("scratch/ui-review").unwrap();
    eframe::run_native(
        "GamePause isolated UI review",
        native_options(),
        Box::new(|cc| {
            design::fonts(&cc.egui_ctx);
            let mut d = dashboard(fixture());
            d.selected = Some(fixture().games[3].path.clone());
            for (seed, game) in fixture().games.iter().enumerate() {
                for size in [64, 128] {
                    d.icons
                        .preload(&cc.egui_ctx, &game.path, size, tile(size as usize, seed));
                }
            }
            Ok(Box::new(Review {
                d,
                stage: 0,
                frames: 0,
                start: Instant::now(),
            }))
        }),
    )
    .unwrap();
    assert!(std::path::Path::new("scratch/ui-review/25.png").exists());
}

#[test]
fn lm_replacement_confirmation_rejects_stale_or_unavailable_offers() {
    let offer = crate::lmstudio::LoadoutOffer {
        loaded: vec![],
        saved: vec![],
        authority: "fixture".into(),
    };
    let mut s = Shared {
        pending: true,
        active_mode: true,
        detection_ok: true,
        discovery_ready: true,
        activity: crate::control::Activity::Recovery,
        lm_loadout_offer: Some(offer.clone()),
        ..Default::default()
    };
    assert!(dialogs::confirmed_lm_replacement(&s, &offer).is_ok());
    let mut stale = offer.clone();
    stale.authority = "changed journal".into();
    assert!(dialogs::confirmed_lm_replacement(&s, &stale).is_err());
    s.commands.settings_pending = true;
    assert!(dialogs::confirmed_lm_replacement(&s, &offer).is_err());
    s.commands.settings_pending = false;
    s.detection_ok = false;
    assert!(dialogs::confirmed_lm_replacement(&s, &offer).is_err());
}

fn sample_custom_provider(
    id: &str,
    name: &str,
    exe: &str,
    enabled: bool,
) -> crate::config::Provider {
    crate::config::Provider::Custom {
        id: id.into(),
        enabled,
        profile: Box::new(crate::custom_engine::CustomProfile {
            name: name.into(),
            preset: crate::custom_engine::Preset::Basalt,
            target_exe: exe.into(),
            launcher: crate::custom_engine::Launcher {
                path: r"C:\AI\basalt\start.bat".into(),
                working_dir: None,
            },
            stop: Some(crate::custom_engine::StopMethod::Terminate),
            stop_descendants: false,
            allow_unmonitored_interrupt: true,
            accept_launcher_model_state: true,
            endpoint: None,
            busy: None,
            ready: None,
            startup_timeout_secs: 180,
            stop_timeout_secs: 15,
            managed_start: Default::default(),
        }),
    }
}

#[test]
fn custom_engine_editor_helpers_generate_stable_ids_and_seal_tokens() {
    use super::custom_engines::{
        format_dot_fields, generate_custom_id, parse_dot_fields, preset_support_label,
        seal_bearer_for_profile,
    };
    let mut providers = Config::default().providers;
    let first_id = generate_custom_id(&providers, crate::custom_engine::Preset::Basalt);
    assert_eq!(first_id, "basalt-1");
    providers.push(sample_custom_provider(
        &first_id,
        "Basalt",
        r"C:\AI\b1\basalt.exe",
        false,
    ));
    let second_id = generate_custom_id(&providers, crate::custom_engine::Preset::Basalt);
    assert_eq!(second_id, "basalt-2");

    assert_eq!(
        preset_support_label(crate::custom_engine::Preset::Basalt),
        "Experimental"
    );
    assert_eq!(
        preset_support_label(crate::custom_engine::Preset::Generic),
        "Custom"
    );

    let parsed = parse_dot_fields("metrics.active, queue.pending; running");
    assert_eq!(
        parsed,
        vec![
            vec!["metrics".to_string(), "active".to_string()],
            vec!["queue".to_string(), "pending".to_string()],
            vec!["running".to_string()],
        ]
    );
    assert_eq!(
        format_dot_fields(&parsed),
        "metrics.active, queue.pending, running"
    );

    let secret = "SENTINEL-SECRET-TOKEN";
    let sealed = seal_bearer_for_profile(secret).unwrap();
    assert!(!sealed.contains(secret));
    assert!(seal_bearer_for_profile("").is_err());
    let bad = seal_bearer_for_profile("bad\r\ntoken").unwrap_err();
    assert!(!format!("{bad:#}").contains("bad\r\ntoken"));
}

#[test]
fn rebase_draft_merges_custom_providers_by_id_and_detects_conflicts() {
    let mut base = Config::default();
    base.providers.push(sample_custom_provider(
        "basalt-1",
        "Basalt",
        r"C:\AI\b1\basalt.exe",
        false,
    ));

    // Draft adds a second custom engine while saved changes poll_seconds.
    let mut draft = base.clone();
    draft.providers.push(sample_custom_provider(
        "custom-1",
        "Llama",
        r"C:\AI\llama\llama.exe",
        false,
    ));
    let mut saved = base.clone();
    saved.poll_seconds = 5.0;

    let merged = rebase_draft(&base, &draft, &saved).unwrap();
    assert_eq!(merged.poll_seconds, 5.0);
    assert!(merged.providers.iter().any(|p| p.id() == "basalt-1"));
    assert!(merged.providers.iter().any(|p| p.id() == "custom-1"));

    // Editing a custom engine in draft that was removed in saved returns None (requires reload).
    let mut edited_draft = base.clone();
    if let crate::config::Provider::Custom { profile, .. } = &mut edited_draft.providers[4] {
        profile.name = "Renamed Basalt".into();
    }
    let mut removed_saved = base.clone();
    removed_saved.providers.retain(|p| p.id() != "basalt-1");
    assert!(rebase_draft(&base, &edited_draft, &removed_saved).is_none());
}

#[test]
fn view_data_reports_custom_engines_by_id_without_false_model_claims() {
    use crate::coordinator::{Report, State};
    use crate::provider::{Guarantee, Kind};
    let mut s = fixture();
    let baseline = view_data::provider_status(&s);

    // Disabled custom profile with no pending recovery does not alter normal dashboard.
    s.config.providers.push(sample_custom_provider(
        "basalt-1",
        "Basalt",
        r"C:\AI\b1\basalt.exe",
        false,
    ));
    assert_eq!(view_data::provider_status(&s), baseline);

    // Two enabled custom profiles report independently with truthful process-lifecycle labels.
    if let crate::config::Provider::Custom { enabled, .. } = &mut s.config.providers[4] {
        *enabled = true;
    }
    s.config.providers.push(sample_custom_provider(
        "strata-1",
        "Strata",
        r"C:\AI\strata\strata.exe",
        true,
    ));
    s.provider_statuses.push(Report {
        id: "basalt-1".into(),
        kind: Kind::Custom,
        guarantee: Guarantee::ProcessRelaunch,
        state: State::Paused,
        pending: true,
        error: String::new(),
        retry_seconds: None,
        note: String::new(),
    });
    s.provider_statuses.push(Report {
        id: "strata-1".into(),
        kind: Kind::Custom,
        guarantee: Guarantee::ProcessRelaunch,
        state: State::Restored,
        pending: false,
        error: String::new(),
        retry_seconds: None,
        note: "Engine readiness is process-verified only; no readiness probe is configured.".into(),
    });
    assert!(s.provider_pending_id("basalt-1"));
    assert!(!s.provider_pending_id("strata-1"));

    let rows = view_data::provider_status(&s);
    let basalt_row = rows.iter().find(|r| r.0 == "Basalt:").unwrap();
    let strata_row = rows.iter().find(|r| r.0 == "Strata:").unwrap();
    assert_eq!(basalt_row.1, "Stopped for gaming");
    assert_eq!(strata_row.1, "Process running");
    for row in [basalt_row, strata_row] {
        assert!(!row.1.contains("Models"));
        assert!(!row.1.contains("VRAM"));
    }
}

/// A Basalt profile that is held through its API.
fn sample_api_hold(id: &str) -> crate::config::Provider {
    let mut profile = crate::custom_engine::PresetTemplate::basalt_api().draft_profile();
    profile.endpoint.as_mut().unwrap().sealed_bearer = Some("00".into());
    crate::config::Provider::Custom {
        id: id.into(),
        enabled: true,
        profile: Box::new(profile),
    }
}

#[test]
fn api_holds_have_their_own_status_words_and_editor() {
    use crate::{
        coordinator::{Report, State},
        provider::{Guarantee, Kind},
    };
    let mut state = fixture();
    state.config.advanced_settings_visible = true;
    state.config.providers.push(sample_api_hold("basalt-1"));
    for (reported, note, expected) in [
        (
            State::Paused,
            "Held through its API;",
            "Paused through its API",
        ),
        (
            State::Paused,
            "Held by another controller;",
            "Held by another controller",
        ),
        (
            State::Paused,
            "Basalt was not running; nothing to hold.",
            "Not running",
        ),
        (
            State::Paused,
            "The other controller released its hold; GamePause is not holding this server.",
            "Not paused",
        ),
        (State::Failed, "", "Something went wrong"),
        (State::Deferred, "", "Draining"),
        (State::Restored, "", "Accepting requests"),
    ] {
        state.provider_statuses = vec![Report {
            id: "basalt-1".into(),
            kind: Kind::Custom,
            guarantee: Guarantee::SupportedFields,
            state: reported,
            pending: false,
            error: String::new(),
            retry_seconds: None,
            note: note.into(),
        }];
        let rows = view_data::provider_status(&state);
        let row = rows.iter().find(|row| row.0 == "Basalt:").unwrap();
        assert_eq!(row.1, expected);
    }

    // Custom engines offers only engines that GamePause stops and restarts.
    let mut d = dashboard(state.clone());
    d.settings_page = SettingsPage::CustomEngines;
    d.custom_editor.adding = true;
    let shown = page_text(&mut d, &state, vec![]);
    assert!(shown.contains("No custom engines configured."));
    assert!(shown.contains("older Basalt (process stop)"));
    assert!(!shown.contains("API hold"));

    d.settings_page = SettingsPage::Basalt;
    let shown = page_text(&mut d, &state, vec![]);
    for expected in [
        "Pause Basalt",
        "Server address",
        "API key",
        "Check configuration",
        "Test pause & restore",
    ] {
        assert!(shown.contains(expected), "{expected}");
    }
    for process_only in ["Startup script", "Stop method", "Engine program"] {
        assert!(!shown.contains(process_only), "{process_only}");
    }
    assert!(!d.dirty);
}
/// The accessible content of the Advanced page after one frame with `events`.
fn page_text(d: &mut Dashboard, state: &Shared, events: Vec<Event>) -> String {
    let ctx = Context::default();
    design::fonts(&ctx);
    ctx.enable_accesskit();
    let output = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 2000.0))),
            events,
            ..Default::default()
        },
        |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                d.advanced(
                    ui,
                    state,
                    design::Palette::for_mode(true, false, Look::Running),
                );
            });
        },
    );
    format!("{:?}", output.platform_output.accesskit_update)
}

#[test]
fn basalt_has_a_fixed_place_and_says_whether_it_is_running() {
    let mut s = fixture();
    s.activity = Activity::Watching;
    s.active_mode = true;
    s.discovery_ready = true;
    s.detection_ok = true;
    s.provider_statuses.clear();
    s.hermes_installed = true;
    for provider in &mut s.config.providers {
        match provider {
            crate::config::Provider::Hermes { enabled, .. } => *enabled = true,
            crate::config::Provider::Process { apps, .. } => apps.push(crate::config::ProcessApp {
                name: "Fixture server".into(),
                path: r"D:\Fixture\server.exe".into(),
                relaunch: true,
            }),
            _ => (),
        }
    }
    s.config.providers.push(sample_custom_provider(
        "custom-1",
        "Engine",
        r"C:\AI\engine.exe",
        true,
    ));
    let names = |s: &Shared| {
        provider_status(s)
            .into_iter()
            .map(|row| row.0)
            .collect::<Vec<_>>()
    };
    assert!(!names(&s).contains(&"Basalt:".to_owned()));
    s.config.providers.push(sample_api_hold("basalt-1"));
    let rows = names(&s);
    let at = |name: &str| rows.iter().position(|row| row == name).unwrap();
    assert_eq!(at("Basalt:"), at("Hermes:") + 1);
    assert_eq!(at("Other AI apps:"), at("Basalt:") + 1);
    assert_eq!(at("Engine:"), at("Other AI apps:") + 1);

    let basalt = |s: &Shared| {
        provider_status(s)
            .into_iter()
            .find(|row| row.0 == "Basalt:")
            .unwrap()
            .1
    };
    assert_eq!(basalt(&s), "Not running");
    let summary = |s: &Shared| crate::presentation::summarize(s).provider;
    assert!(summary(&s).contains("Basalt: not running; nothing to pause."));
    s.basalt_listening.insert("basalt-1".into());
    assert_eq!(basalt(&s), "Ready");
    assert!(summary(&s).contains("Basalt: ready to pause."));
    s.activity = Activity::Capturing;
    assert_eq!(basalt(&s), "Pausing");
    s.activity = Activity::DetectionUnavailable;
    assert_eq!(basalt(&s), "Waiting for game detection");
}

#[test]
fn the_first_basalt_server_is_set_up_by_typing_and_its_key_is_sealed_on_save() {
    let mut state = fixture();
    state.config.advanced_settings_visible = true;
    let before = state.config.providers.len();
    let mut d = dashboard(state.clone());
    d.settings_page = SettingsPage::Basalt;
    let ctx = Context::default();
    design::fonts(&ctx);
    let frame = |d: &mut Dashboard, events: Vec<Event>| {
        let mut key = None;
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 2000.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    d.advanced(
                        ui,
                        &state,
                        design::Palette::for_mode(true, false, Look::Running),
                    );
                });
                key = ctx.memory(|memory| memory.focused());
            },
        );
        key
    };
    frame(&mut d, vec![]);
    assert_eq!(d.edit_config.providers.len(), before);
    assert!(!d.dirty);

    // Tab through the page until typing lands in the key field.
    let tab = Event::Key {
        key: Key::Tab,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    for _ in 0..40 {
        frame(&mut d, vec![tab.clone()]);
        frame(&mut d, vec![Event::Text("k".into())]);
        if d.basalt_editor.has_typed_key() {
            break;
        }
        d.discard_draft(&state);
    }
    assert!(d.basalt_editor.has_typed_key() && d.dirty);
    let drafted = d.edit_config.providers.last().unwrap().clone();
    assert_eq!(drafted.id(), "basalt-1");
    assert!(drafted.enabled());
    let sealed = |provider: &crate::config::Provider| {
        provider
            .api_hold()
            .unwrap()
            .endpoint
            .as_ref()
            .unwrap()
            .sealed_bearer
            .clone()
    };
    assert_eq!(sealed(&drafted), None);

    d.seal_basalt_key().unwrap();
    assert!(!d.basalt_editor.has_typed_key());
    let saved = d.edit_config.providers.last().unwrap();
    assert!(sealed(saved).is_some_and(|sealed| sealed.len() > 32));
    d.edit_config.validate().unwrap();
}

#[test]
fn custom_engines_settings_page_renders_without_panicking() {
    let mut state = fixture();
    state.config.advanced_settings_visible = true;
    state.config.providers.push(sample_custom_provider(
        "basalt-1",
        "Basalt",
        r"C:\AI\b1\basalt.exe",
        false,
    ));
    let mut d = dashboard(state.clone());
    d.settings_page = SettingsPage::CustomEngines;
    d.custom_editor.selected_id = Some("basalt-1".into());
    let ctx = Context::default();
    design::fonts(&ctx);
    let _ = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 800.0))),
            ..Default::default()
        },
        |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                d.advanced(
                    ui,
                    &state,
                    design::Palette::for_mode(true, false, Look::Running),
                );
            });
        },
    );
}

/// One Basalt server GamePause starts itself, waiting for memory.
fn manage(s: &mut Shared) {
    let mut provider = sample_api_hold("basalt-1");
    if let crate::config::Provider::Custom { profile, .. } = &mut provider {
        let program = |path: &str, force| crate::custom_engine::ProgramToClose {
            path: path.into(),
            by_name: false,
            force,
        };
        let managed = &mut profile.managed_start;
        managed.enabled = true;
        managed.launcher.path = r"D:\Fixture\start-server.cmd".into();
        managed.min_available_ram_mib = Some(24_000);
        managed.max_gpu_used_mib = Some(2_000);
        managed.close_programs = true;
        managed.programs = vec![
            program(r"D:\Fixture\Renderer\renderer.exe", false),
            program(r"D:\Fixture\Editor\editor.exe", true),
        ];
    }
    s.config.providers.push(provider);
    s.servers.insert(
        "basalt-1".into(),
        crate::supervisor::ServerStatus {
            state: crate::supervisor::ServerState::Waiting,
            reason: Some("18210 MiB of memory is available, 24000 MiB is needed".into()),
            retry_in_seconds: None,
            failed_starts: 0,
        },
    );
}

#[test]
fn a_managed_server_shows_its_state_and_settings() {
    use crate::supervisor::ServerState;
    let mut s = fixture();
    s.config.advanced_settings_visible = true;
    s.active_games.clear();
    s.pausing_games.clear();
    s.activity = Activity::Watching;
    s.provider_statuses.clear();
    s.discovery_ready = true;
    s.detection_ok = true;
    manage(&mut s);
    let mut words = |state| {
        s.servers.get_mut("basalt-1").unwrap().state = state;
        provider_status(&s)
            .into_iter()
            .find(|row| row.0 == "Basalt:")
            .unwrap()
            .1
    };
    assert_eq!(words(ServerState::Starting), "Starting");
    assert_eq!(
        words(ServerState::BackingOff),
        "Start failed, will try again"
    );
    assert_eq!(words(ServerState::NotRunning), "Not running");
    assert_eq!(words(ServerState::Waiting), "Waiting to start");
    let before = bridge::fingerprint(&s);
    s.servers.get_mut("basalt-1").unwrap().reason = Some("a game is running".into());
    assert_ne!(before, bridge::fingerprint(&s));

    let mut d = dashboard(s.clone());
    d.settings_page = SettingsPage::Basalt;
    let ctx = context();
    let text = |d: &mut Dashboard, s: &Shared| {
        let mut output = None;
        for _ in 0..3 {
            output = Some(ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1110.0, 3000.0))),
                    ..Default::default()
                },
                |ctx| d.draw(ctx, s),
            ));
        }
        fn collect(shape: &Shape, text: &mut String) {
            match shape {
                Shape::Text(shape) => {
                    text.push_str(shape.galley.text());
                    text.push('\n');
                }
                Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect(shape, text)),
                _ => (),
            }
        }
        let mut text = String::new();
        for shape in &output.unwrap().shapes {
            collect(&shape.shape, &mut text);
        }
        text
    };
    let shown = text(&mut d, &s);
    for expected in [
        "Start this server and keep it running",
        "Waiting to start: a game is running",
        "24000",
        "2000",
        "renderer.exe",
        "editor.exe",
        "Forcing a program to end can lose unsaved work",
        "Programs in the notification area often",
    ] {
        assert!(shown.contains(expected), "{expected} is missing:\n{shown}");
    }
    assert!(!d.dirty, "drawing must not edit");
}
