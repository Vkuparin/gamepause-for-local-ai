//! Basalt API holds and other programs' holds through the whole engine:
//! settings, provider routing, coordinator, journal and policy.

use super::*;
use crate::{
    config::Provider,
    custom_engine::fake_basalt::{FakeBasalt, Scripted},
    recovery::Payload,
    shared_hold::{Registry, View},
};

struct Setup {
    server: FakeBasalt,
    config: Config,
    path: PathBuf,
}
impl Setup {
    fn new() -> Self {
        let server = FakeBasalt::start();
        let folder = std::env::temp_dir().join(format!(
            "gamepause-basalt-hold-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&folder).unwrap();
        let config = Config {
            providers: vec![Provider::Custom {
                id: "basalt-1".into(),
                enabled: true,
                profile: Box::new(server.profile()),
            }],
            mode: "active".into(),
            restore_delay_seconds: 0.,
            retry_seconds: 10.,
            ..Config::default()
        };
        config.validate().unwrap();
        Self {
            server,
            config,
            path: folder.join("state.json"),
        }
    }
    fn engine(&self) -> Engine<Fake> {
        Engine::new(self.config.clone(), Fake::new(), self.path.clone()).unwrap()
    }
}
impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.path.parent().unwrap());
    }
}
fn step(engine: &mut Engine<Fake>, gaming: bool, now: f64) {
    engine.step(gaming, now, &mut || false);
}
fn saved(setup: &Setup) -> crate::custom_engine::HoldSnapshot {
    let journal = recovery::load(&setup.path, &setup.config).unwrap().unwrap();
    match &journal.providers[0].payload {
        Payload::Basalt(snapshot) => snapshot.clone(),
        other => panic!("unexpected payload {other:?}"),
    }
}

#[test]
fn a_game_holds_the_server_and_its_exit_releases_it() {
    let setup = Setup::new();
    let mut engine = setup.engine();
    step(&mut engine, true, 1.);
    assert_eq!(engine.activity, Activity::Paused, "{}", engine.message);
    assert!(engine.pause_verified());
    assert!(saved(&setup).pause_complete);
    step(&mut engine, true, 2.);
    assert_eq!(setup.server.count("POST /pause"), 1);
    step(&mut engine, false, 3.);
    step(&mut engine, false, 4.);
    assert!(!engine.pending(), "{}", engine.message);
    assert_eq!(setup.server.count("POST /wake"), 1);
    assert_eq!(engine.restore_completions, 1);
    assert!(!setup.server.state.lock().unwrap().paused);
}

#[test]
fn draining_is_shown_with_counts_and_never_reads_as_paused() {
    let setup = Setup::new();
    let mut engine = setup.engine();
    setup.server.edit(|state| {
        state.pause = [Scripted::Busy].into();
        state.running = 1;
    });
    step(&mut engine, true, 1.);
    assert_eq!(engine.activity, Activity::WaitingForInference);
    assert!(!engine.last_error.is_empty() && engine.failure().is_empty());
    assert!(
        engine.message.contains("draining (1 running, 0 queued)"),
        "{}",
        engine.message
    );
    assert!(!engine.pause_verified());
    // The server's own retry pace applies, not the configured ten seconds.
    step(&mut engine, true, 4.);
    assert!(engine.pause_verified(), "{}", engine.message);
}

#[test]
fn a_restart_during_a_game_is_paused_again_in_the_same_tick() {
    let setup = Setup::new();
    let mut engine = setup.engine();
    step(&mut engine, true, 1.);
    setup.server.restart();
    step(&mut engine, true, 2.);
    assert!(engine.pause_verified(), "{}", engine.message);
    assert_eq!(setup.server.count("POST /pause"), 2);
    assert_eq!(setup.server.count("POST /wake"), 0);
    let snapshot = saved(&setup);
    assert_eq!((snapshot.gaps, snapshot.held.unwrap().started), (1, 1_100));
    assert_eq!(engine.take_events().len(), 1);
    assert!(engine.provider_statuses[0].note.contains("Protection gap"));
}

#[test]
fn a_gamepause_restart_reconciles_the_hold_from_its_journal() {
    // Game still running: the hold is verified again without a new capture.
    let setup = Setup::new();
    let mut engine = setup.engine();
    step(&mut engine, true, 1.);
    drop(engine);
    let mut engine = setup.engine();
    assert!(engine.pending());
    step(&mut engine, true, 1.);
    assert!(engine.pause_verified(), "{}", engine.message);
    assert_eq!(saved(&setup).original.unwrap().started, 1_000);
    drop(engine);

    // Game gone: the hold this journal applied is released.
    let mut engine = setup.engine();
    step(&mut engine, false, 1.);
    step(&mut engine, false, 2.);
    assert!(!engine.pending(), "{}", engine.message);
    assert_eq!(setup.server.count("POST /wake"), 1);

    // The server restarted while GamePause was down: nothing is released.
    step(&mut engine, true, 3.);
    drop(engine);
    setup.server.restart();
    let mut engine = setup.engine();
    step(&mut engine, false, 1.);
    step(&mut engine, false, 2.);
    assert!(!engine.pending(), "{}", engine.message);
    assert_eq!(setup.server.count("POST /wake"), 1);
}

#[test]
fn a_failed_release_is_retried_until_the_server_accepts_it() {
    let setup = Setup::new();
    let mut engine = setup.engine();
    step(&mut engine, true, 1.);
    setup
        .server
        .edit(|state| state.wake = [Scripted::Reply(503, "{}")].into());
    step(&mut engine, false, 2.);
    step(&mut engine, false, 3.);
    assert!(engine.pending());
    step(&mut engine, false, 60.);
    assert!(!engine.pending(), "{}", engine.message);
    assert_eq!(setup.server.count("POST /wake"), 2);
}

#[test]
fn a_foreign_hold_is_reported_and_left_alone() {
    let setup = Setup::new();
    setup.server.edit(|state| {
        state.paused = true;
        state.loaded = false;
    });
    let mut engine = setup.engine();
    step(&mut engine, true, 1.);
    assert!(
        engine.message.contains("Another controller"),
        "{}",
        engine.message
    );
    engine.publish_holds(true);
    step(&mut engine, false, 2.);
    step(&mut engine, false, 3.);
    assert!(!engine.pending());
    assert_eq!(setup.server.count("POST /pause"), 0);
    assert_eq!(setup.server.count("POST /wake"), 0);
}

#[test]
fn a_rotated_key_may_be_saved_during_a_hold_but_not_a_new_address() {
    let setup = Setup::new();
    let mut engine = setup.engine();
    step(&mut engine, true, 1.);
    let edit = |change: fn(&mut crate::custom_engine::CustomProfile)| {
        let mut config = setup.config.clone();
        if let Provider::Custom { profile, .. } = &mut config.providers[0] {
            change(profile);
        }
        config
    };
    let rotated = edit(|profile| {
        let key = crate::process_session::seal_value(&"another".to_string()).unwrap();
        profile.endpoint.as_mut().unwrap().sealed_bearer = Some(key);
    });
    engine.validate_recovery_edit(&rotated).unwrap();
    let moved = edit(|profile| profile.endpoint.as_mut().unwrap().address = "127.0.0.1:9".into());
    assert!(engine.validate_recovery_edit(&moved).is_err());
}

#[test]
fn the_live_test_holds_and_releases_without_touching_the_process() {
    let setup = Setup::new();
    let mut engine = setup.engine();
    let report = engine.verify_custom_engine("basalt-1", &mut || false);
    assert!(report.ok, "{report:?}");
    assert_eq!(setup.server.count("POST /wake"), 1);
}

#[test]
fn the_round_trip_test_covers_an_api_held_server() {
    let setup = Setup::new();
    let mut engine = setup.engine();
    let report = engine.verify_round_trip(&mut || false);
    assert!(report.ok, "{report:?}");
    let names = report
        .steps
        .iter()
        .map(|step| step.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(names, ["basalt-1-pause", "basalt-1-restore"]);
    assert_eq!(setup.server.count("POST /pause"), 1);
    assert_eq!(setup.server.count("POST /wake"), 1);
    assert!(!engine.pending());

    // A server someone else holds is reported, not released.
    setup.server.state.lock().unwrap().paused = true;
    setup.server.state.lock().unwrap().loaded = false;
    let report = engine.verify_round_trip(&mut || false);
    assert!(!report.ok);
    assert!(report.summary.contains("Another controller"), "{report:?}");
    assert_eq!(setup.server.count("POST /wake"), 1);
    assert!(!engine.pending());
}

#[test]
fn diagnostics_ask_the_server_once_and_change_nothing() {
    let setup = Setup::new();
    let report = crate::diagnostics::doctor(&setup.config, setup.path.parent().unwrap());
    let server = &report["providers"][0]["server"];
    assert_eq!(server["ok"], true, "{server}");
    assert!(
        server["summary"]
            .as_str()
            .unwrap()
            .contains("accepted the key")
    );
    assert_eq!(setup.server.count("POST /pause"), 0);
    assert_eq!(setup.server.count("POST /wake"), 0);
    let shared = crate::app::Shared {
        config: setup.config.clone(),
        doctor_report: Some(report),
        ..Default::default()
    };
    assert!(crate::diagnostics::render(&shared).contains("Basalt server: Basalt 0.10"));
}

/// An engine that takes part in the shared hold interface.
fn sharing(setup: &Setup) -> (Engine<Fake>, std::sync::Arc<Registry>) {
    let holds = std::sync::Arc::new(Registry::open(setup.path.parent().unwrap()).unwrap());
    let mut engine = setup.engine();
    engine.use_holds(holds.clone());
    engine.publish_holds(false);
    (engine, holds)
}
fn tick(engine: &mut Engine<Fake>, gaming: bool, now: f64) {
    step(engine, gaming, now);
    engine.publish_holds(gaming);
}

#[test]
fn another_programs_hold_pauses_and_its_release_resumes() {
    let setup = Setup::new();
    let (mut engine, holds) = sharing(&setup);
    tick(&mut engine, false, 1.);
    assert_eq!(
        holds.ask(json!({"op":"status"}))["status"]["state"],
        "running"
    );
    let reply = holds.ask(json!({"op":"acquire","name":"Renderer"}));
    assert_eq!(reply["status"]["paused"], false);
    tick(&mut engine, false, 2.);
    assert_eq!(engine.activity, Activity::ManualHold, "{}", engine.message);
    assert!(engine.message.contains("Renderer"));
    let status = holds.ask(json!({"op":"status"}))["status"].clone();
    assert_eq!(status["paused"], true);
    assert_eq!(status["state"], "paused");
    assert_eq!(status["engines"][0]["state"], "paused");

    // A game joins and leaves; the program's hold alone keeps AI paused.
    tick(&mut engine, true, 3.);
    tick(&mut engine, false, 4.);
    tick(&mut engine, false, 5.);
    assert_eq!(setup.server.count("POST /wake"), 0);

    holds.ask(json!({"op":"release","token":reply["token"]}));
    tick(&mut engine, false, 6.);
    tick(&mut engine, false, 7.);
    assert!(!engine.pending(), "{}", engine.message);
    assert_eq!(setup.server.count("POST /pause"), 1);
    assert_eq!(setup.server.count("POST /wake"), 1);
    assert_eq!(holds.ask(json!({"op":"status"}))["status"]["paused"], false);
}

#[test]
fn a_program_cannot_end_a_game_or_manual_pause() {
    let setup = Setup::new();
    let (mut engine, holds) = sharing(&setup);
    let token = holds.ask(json!({"op":"acquire","name":"Renderer"}))["token"].clone();
    engine.request_manual_pause();
    tick(&mut engine, true, 1.);
    holds.ask(json!({"op":"release","token":token}));
    tick(&mut engine, true, 2.);
    tick(&mut engine, false, 3.);
    tick(&mut engine, false, 4.);
    assert!(engine.pause_verified());
    assert_eq!(setup.server.count("POST /wake"), 0);
}

#[test]
fn a_hold_works_with_automatic_pausing_off_and_stops_a_restore() {
    let mut setup = Setup::new();
    setup.config.automation_enabled = false;
    let (mut engine, holds) = sharing(&setup);
    let token = holds.ask(json!({"op":"acquire","name":"One"}))["token"].clone();
    tick(&mut engine, false, 1.);
    assert!(engine.pause_verified());
    holds.ask(json!({"op":"release","token":token}));
    // A new hold arrives before the restore that the release made due.
    holds.ask(json!({"op":"acquire","name":"Two"}));
    engine
        .restore_checked(&mut || false, false)
        .expect("deferred, not failed");
    assert!(engine.pending());
    assert_eq!(setup.server.count("POST /wake"), 0);
    tick(&mut engine, false, 2.);
    assert!(engine.pause_verified(), "{}", engine.message);
    assert_eq!(engine.activity, Activity::ManualHold, "{}", engine.message);
    assert_eq!(holds.ask(json!({"op":"status"}))["status"]["paused"], true);
}

#[test]
fn resuming_by_hand_ends_every_programs_hold() {
    let setup = Setup::new();
    let (mut engine, holds) = sharing(&setup);
    let token = holds.ask(json!({"op":"acquire","name":"Renderer"}))["token"].clone();
    tick(&mut engine, false, 1.);
    engine.release_holds();
    assert_eq!(holds.ask(json!({"op":"status"}))["status"]["paused"], false);
    tick(&mut engine, false, 2.);
    tick(&mut engine, false, 3.);
    assert!(!engine.pending());
    let reply = holds.ask(json!({"op":"renew","token":token}));
    assert_eq!(reply["error"], "unknown_token");
}

#[test]
fn a_hold_survives_a_gamepause_restart() {
    let setup = Setup::new();
    let (mut engine, holds) = sharing(&setup);
    holds.ask(json!({"op":"acquire","name":"Renderer"}));
    tick(&mut engine, false, 1.);
    drop(engine);
    let (mut engine, holds) = sharing(&setup);
    tick(&mut engine, false, 1.);
    tick(&mut engine, false, 2.);
    assert!(engine.pause_verified(), "{}", engine.message);
    assert_eq!(setup.server.count("POST /wake"), 0);
    assert_eq!(holds.ask(json!({"op":"status"}))["status"]["paused"], true);
}

#[test]
fn a_pause_that_is_not_verified_is_never_published_as_paused() {
    let setup = Setup::new();
    let (mut engine, holds) = sharing(&setup);
    setup
        .server
        .edit(|state| state.pause = [Scripted::Busy].into());
    holds.ask(json!({"op":"acquire","name":"Renderer"}));
    tick(&mut engine, false, 1.);
    let status = holds.ask(json!({"op":"status"}))["status"].clone();
    assert_eq!(status["paused"], false);
    assert_eq!(status["state"], "draining");

    // Observation mode controls nothing, so there is nothing to ask for.
    engine.config.mode = "observe".into();
    tick(&mut engine, false, 2.);
    let reply = holds.ask(json!({"op":"acquire","name":"Other"}));
    assert_eq!(reply["error"], "not_managing");
    holds.publish(Activity::Watching, View::default());
}
