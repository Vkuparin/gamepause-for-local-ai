//! Servers GamePause starts itself, through the whole engine: when a start
//! may happen, and what a start in progress means for a hold.

use super::*;
use crate::{
    config::Provider,
    custom_engine::fake_basalt::FakeBasalt,
    gameplay::fixtures::{evidence, game},
    shared_hold::Registry,
    supervisor::{ServerState, Supervisor, fake::FakeHost},
};
use std::sync::Arc;

struct Setup {
    server: Option<FakeBasalt>,
    port: u16,
    host: FakeHost,
    holds: Arc<Registry>,
    engine: Engine<Fake>,
    folder: PathBuf,
    now: f64,
}
impl Setup {
    /// The server is configured but not running.
    fn new(managed: bool, delay: f64) -> Self {
        let folder = std::env::temp_dir().join(format!(
            "gamepause-managed-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&folder).unwrap();
        let (port, mut profile) = {
            let server = FakeBasalt::start();
            (server.port, server.profile())
        };
        if managed {
            profile.managed_start.enabled = true;
            profile.managed_start.launcher.path = r"D:\Server\start.cmd".into();
        }
        let config = Config {
            providers: vec![Provider::Custom {
                id: "basalt-1".into(),
                enabled: true,
                profile: Box::new(profile),
            }],
            restore_delay_seconds: delay,
            ..Config::default()
        };
        config.validate().unwrap();
        let holds = Arc::new(Registry::open(&folder).unwrap());
        let mut engine = Engine::new(config, Fake::new(), folder.join("state.json")).unwrap();
        engine.use_holds(holds.clone());
        engine.publish_holds(vec![]);
        let host = FakeHost::new();
        engine.supervise(Supervisor::new(Box::new(host.clone())), &folder);
        Self {
            server: None,
            port,
            host,
            holds,
            engine,
            folder,
            now: 0.,
        }
    }
    /// One watcher tick, `seconds` after the last one.
    fn see(&mut self, seconds: u64, games: Option<GameEvidence>) {
        self.now += seconds as f64;
        self.host.world().pass(seconds);
        let mut scan = || games.clone();
        self.engine.step_games(games.clone(), self.now, &mut scan);
        self.engine.run_servers(false, &mut scan);
        self.engine.publish_holds(vec![]);
    }
    fn quiet(&mut self, seconds: u64) {
        self.see(seconds, Some(evidence(vec![])));
    }
    fn gaming(&mut self, seconds: u64) {
        self.see(seconds, Some(evidence(vec![game(7, 7)])));
    }
    fn state(&self) -> ServerState {
        self.engine.server_status("basalt-1").unwrap().state
    }
    fn launches(&self) -> u32 {
        self.host.world().launches
    }
    fn status(&self) -> Value {
        self.holds.ask(json!({"op":"status"}))["status"].clone()
    }
    /// The launched server starts to listen and to answer for real.
    fn serve(&mut self) {
        self.server = Some(FakeBasalt::start_on(self.port));
        self.host.world().serve();
    }
}
impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

#[test]
fn a_server_starts_after_the_first_good_scan() {
    let mut setup = Setup::new(true, 30.);
    setup.see(1, None);
    assert_eq!(setup.state(), ServerState::Waiting);
    // A failed scan does not count, and a skipped step does not reuse one.
    setup
        .engine
        .run_servers(false, &mut || Some(evidence(vec![])));
    assert_eq!(setup.launches(), 0);
    setup.quiet(1);
    assert_eq!(setup.state(), ServerState::Starting);
    let status = setup.status();
    assert_eq!(status["engines"][0]["server"]["state"], "starting");
    assert_eq!(status["paused"], false);
}

#[test]
fn games_and_people_hold_a_start_back_for_the_normal_delay() {
    let mut setup = Setup::new(true, 30.);
    setup.gaming(1);
    setup.gaming(60);
    assert_eq!(setup.state(), ServerState::Waiting);
    setup.quiet(2);
    setup.quiet(29);
    assert_eq!(setup.launches(), 0);
    // The delay starts over when detection is lost in between.
    setup.see(2, None);
    setup.quiet(2);
    setup.quiet(29);
    assert_eq!(setup.launches(), 0);
    setup.quiet(1);
    assert_eq!(setup.launches(), 1);

    let mut setup = Setup::new(true, 30.);
    setup.engine.request_manual_pause();
    setup.quiet(60);
    assert_eq!(setup.launches(), 0);
    setup.engine.manual_pause = false;
    setup.quiet(2);
    assert_eq!(setup.launches(), 0);
    setup.quiet(30);
    assert_eq!(setup.launches(), 1);
}

#[test]
fn a_programs_hold_blocks_a_start_and_can_waive_the_delay() {
    for fast in [false, true] {
        let mut setup = Setup::new(true, 30.);
        let token = setup.holds.ask(json!({"op":"acquire","name":"Renderer"}))["token"].clone();
        setup.quiet(60);
        assert_eq!(setup.launches(), 0);
        assert_eq!(setup.status()["paused"], true);
        setup
            .holds
            .ask(json!({"op":"release","token":token,"fast_restore":fast}));
        setup.quiet(2);
        assert_eq!(setup.launches(), u32::from(fast));
        setup.quiet(30);
        assert_eq!(setup.launches(), 1);
    }
}

#[test]
fn a_program_that_asks_during_the_last_check_wins() {
    let mut setup = Setup::new(true, 0.);
    let games = Some(evidence(vec![]));
    setup
        .engine
        .step_games(games.clone(), 1., &mut || games.clone());
    let holds = setup.holds.clone();
    setup.engine.run_servers(false, &mut || {
        holds.ask(json!({"op":"acquire","name":"Renderer"}));
        Some(evidence(vec![]))
    });
    assert_eq!(setup.launches(), 0);
}

#[test]
fn observation_and_an_unanswered_game_start_nothing() {
    let mut setup = Setup::new(true, 0.);
    setup.engine.config.mode = "observe".into();
    setup.quiet(60);
    assert_eq!(setup.state(), ServerState::NotRunning);
    setup.engine.config.mode = "active".into();
    setup.engine.disabled = true;
    setup.quiet(60);
    assert_eq!(setup.state(), ServerState::NotRunning);
    setup.engine.disabled = false;
    let games = Some(evidence(vec![]));
    setup
        .engine
        .step_games(games.clone(), 200., &mut || games.clone());
    setup.engine.run_servers(true, &mut || games.clone());
    assert_eq!(setup.state(), ServerState::Waiting);
    assert_eq!(setup.launches(), 0);
}

#[test]
fn a_hold_during_a_start_is_not_paused_before_the_process_is_gone() {
    let mut setup = Setup::new(true, 0.);
    setup.quiet(1);
    assert_eq!(setup.state(), ServerState::Starting);
    setup.host.world().stuck = true;
    setup.holds.ask(json!({"op":"acquire","name":"Renderer"}));
    for _ in 0..3 {
        setup.quiet(2);
        assert_eq!(setup.engine.activity, Activity::Unloading);
        assert!(!setup.engine.pause_verified());
        let status = setup.status();
        assert_eq!(status["paused"], false);
        assert_eq!(status["engines"][0]["paused_verified"], false);
    }
    assert!(setup.engine.message.contains("not free yet"));
    setup.host.world().stuck = false;
    setup.quiet(2);
    assert!(setup.engine.pause_verified(), "{}", setup.engine.message);
    assert_eq!(setup.status()["paused"], true);
    assert_eq!(setup.launches(), 1);
}

#[test]
fn a_server_that_answers_is_paused_through_its_api_only() {
    let mut setup = Setup::new(true, 0.);
    setup.quiet(1);
    setup.serve();
    setup.gaming(2);
    assert!(setup.engine.pause_verified(), "{}", setup.engine.message);
    let server = setup.server.as_ref().unwrap();
    assert_eq!(server.count("POST /pause"), 1);
    assert_eq!(setup.engine.pause_completions, 1);
    setup.quiet(2);
    setup.quiet(2);
    let server = setup.server.as_ref().unwrap();
    assert_eq!(server.count("POST /wake"), 1);
    assert_eq!(setup.state(), ServerState::Running);
    let world = setup.host.world();
    assert_eq!((world.stops, world.launches), (0, 1));
}

#[test]
fn a_server_that_appears_during_a_hold_is_paused_when_it_is_managed() {
    for managed in [true, false] {
        let mut setup = Setup::new(managed, 0.);
        setup.gaming(1);
        assert!(setup.engine.pause_verified());
        // Started by hand, not by GamePause.
        setup.server = Some(FakeBasalt::start_on(setup.port));
        setup.host.world().listeners = Some(vec![4242]);
        setup.gaming(2);
        let server = setup.server.as_ref().unwrap();
        assert_eq!(server.count("POST /pause"), usize::from(managed));
        assert!(setup.engine.pause_verified(), "{}", setup.engine.message);
        assert_eq!(setup.launches(), 0);
    }
}

#[test]
fn a_wake_from_sleep_keeps_the_full_delay() {
    let mut setup = Setup::new(true, 30.);
    setup.engine.resume_detected();
    setup.quiet(60);
    setup.quiet(1);
    setup.quiet(29);
    assert_eq!(setup.launches(), 0);
    setup.quiet(1);
    assert_eq!(setup.launches(), 1);
}

#[test]
fn a_round_trip_test_waits_for_a_start_in_progress() {
    let mut setup = Setup::new(true, 0.);
    setup.quiet(1);
    let report = setup.engine.verify_round_trip(&mut || false);
    assert!(!report.ok, "{report:?}");
    assert!(!setup.engine.pending());
}

#[test]
fn without_managed_start_the_engine_never_asks_the_host() {
    let mut setup = Setup::new(false, 0.);
    setup.host.world().listeners = None;
    setup.quiet(1);
    setup.gaming(1);
    setup.quiet(60);
    assert!(setup.engine.server_statuses().is_empty());
    assert!(setup.status()["engines"][0].get("server").is_none());
    let world = setup.host.world();
    assert_eq!((world.launches, world.stops), (0, 0));
}
