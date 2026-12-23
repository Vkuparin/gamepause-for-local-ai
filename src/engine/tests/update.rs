//! "Stop AI for updates" through the whole engine.

use super::*;
use crate::{
    config::Provider, custom_engine::fake_basalt::FakeBasalt, shared_hold::Registry,
    supervisor::Supervisor, update_stop::tests::FakeHost,
};

struct Setup {
    folder: PathBuf,
    config: Config,
    host: FakeHost,
}
impl Setup {
    fn new(providers: Option<Vec<Provider>>) -> Self {
        let folder = std::env::temp_dir().join(format!(
            "gamepause-engine-update-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&folder).unwrap();
        let mut config = Config {
            mode: "active".into(),
            restore_delay_seconds: 0.,
            ..Config::default()
        };
        if let Some(providers) = providers {
            config.providers = providers;
        }
        Self {
            folder,
            config,
            host: FakeHost::default(),
        }
    }
    fn engine(&self) -> Engine<Fake> {
        let path = self.folder.join("state.json");
        let mut backend = Fake::new();
        backend.journal.clone_from(&path);
        let mut engine = Engine::new(self.config.clone(), backend, path).unwrap();
        engine.update.use_host(Box::new(self.host.clone()));
        engine
    }
}
impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}
fn step(engine: &mut Engine<Fake>, gaming: bool, now: f64) {
    engine.step(gaming, now, &mut || false);
}

#[test]
fn lm_studio_is_paused_then_closed_and_comes_back_on_resume() {
    let setup = Setup::new(None);
    setup.host.run(10, 1, r"C:\Apps\LM Studio.exe");
    let mut engine = setup.engine();
    engine.request_update_stop().unwrap();
    step(&mut engine, false, 1.);
    assert!(engine.stopped_for_update(), "{}", engine.message);
    assert_eq!(engine.activity, Activity::ManualHold);
    assert!(engine.message.contains("stopped for updates"));
    assert!(engine.backend.current.is_empty());
    assert_eq!(setup.host.world().stopped.len(), 1);

    // It stands down: no provider work, and a reopened app is left alone.
    let events = engine.backend.events.len();
    setup.host.run(20, 1, r"C:\Apps\LM Studio.exe");
    engine.seen.lm = true;
    step(&mut engine, true, 5.);
    assert!(engine.update_clear(), "an old scan proves nothing");
    step(&mut engine, true, 60.);
    assert!(!engine.update_clear());
    assert!(
        engine
            .message
            .contains("not paused by GamePause: LM Studio")
    );
    assert_eq!(engine.backend.events.len(), events);
    assert_eq!(setup.host.world().stopped.len(), 1);
    setup.host.world().running.clear();

    engine.end_update_stop();
    assert_eq!(setup.host.world().launched.len(), 1);
    step(&mut engine, false, 61.);
    step(&mut engine, false, 62.);
    assert!(!engine.pending(), "{}", engine.message);
    assert_eq!(engine.backend.current.len(), 2);
    step(&mut engine, false, 63.);
    assert_eq!(engine.update.phase(), crate::update_stop::Phase::Off);
    assert!(!setup.folder.join("state.update.json").exists());
}

#[test]
fn nothing_is_closed_before_the_pause_is_verified() {
    let setup = Setup::new(None);
    setup.host.run(10, 1, r"C:\Apps\LM Studio.exe");
    let mut engine = setup.engine();
    engine.backend.fail_unload = Some("chat".into());
    engine.request_update_stop().unwrap();
    step(&mut engine, false, 1.);
    assert!(engine.updating() && !engine.stopped_for_update());
    assert!(!engine.failure().is_empty());
    assert!(setup.host.world().stopped.is_empty());
    // Resume gives up on it without starting anything.
    engine.end_update_stop();
    assert!(!engine.updating() && !engine.manual_pause);
    assert!(setup.host.world().launched.is_empty());
}

#[test]
fn an_update_outlasts_a_restart_of_gamepause() {
    let setup = Setup::new(None);
    setup.host.run(10, 1, r"C:\Apps\LM Studio.exe");
    let mut engine = setup.engine();
    engine.request_update_stop().unwrap();
    step(&mut engine, false, 1.);
    drop(engine);
    let mut engine = setup.engine();
    assert!(engine.manual_pause && engine.stopped_for_update());
    for now in 1..5 {
        step(&mut engine, false, f64::from(now) * 60.);
    }
    assert!(engine.backend.events.is_empty() && engine.pending());
    assert!(setup.host.world().launched.is_empty());
    engine.restore(&mut || false).unwrap();
    assert_eq!(setup.host.world().launched.len(), 1);
    assert_eq!(engine.update.phase(), crate::update_stop::Phase::Off);
}

#[test]
fn observation_stops_nothing() {
    let mut setup = Setup::new(None);
    setup.config.mode = "observe".into();
    assert!(setup.engine().request_update_stop().is_err());
}

#[test]
fn a_basalt_server_is_stopped_after_its_api_paused_it() {
    for started_here in [false, true] {
        let server = FakeBasalt::start();
        let mut profile = server.profile();
        if started_here {
            profile.managed_start.enabled = true;
            profile.managed_start.launcher.path = r"D:\Server\start.cmd".into();
        }
        let setup = Setup::new(Some(vec![Provider::Custom {
            id: "basalt-1".into(),
            enabled: true,
            profile: Box::new(profile),
        }]));
        let mut engine = setup.engine();
        let holds = std::sync::Arc::new(Registry::open(&setup.folder).unwrap());
        engine.use_holds(holds.clone());
        let world = crate::supervisor::fake::FakeHost::new();
        engine.supervise(Supervisor::new(Box::new(world.clone())), &setup.folder);
        if started_here {
            let mut scan = || Some(crate::gameplay::fixtures::evidence(vec![]));
            engine.step_games(scan(), 1., &mut scan);
            engine.run_servers(false, &mut scan);
            assert_eq!(world.world().launches, 1);
            world.world().serve();
        }
        // In this test the server's process is the test itself.
        let pid = std::process::id();
        setup.host.run(pid, 1, r"D:\Server\python.exe");
        setup.host.world().listeners.insert(server.port, vec![pid]);
        engine.request_update_stop().unwrap();
        step(&mut engine, false, 100.);
        assert!(engine.stopped_for_update(), "{}", engine.message);
        assert_eq!(server.count("POST /pause"), 1);
        engine.publish_holds(vec![]);
        let status = holds.ask(json!({"op":"status"}))["status"].clone();
        assert_eq!(status["paused"], true);
        if started_here {
            assert_eq!(world.world().stops, 1);
            assert!(setup.host.world().stopped.is_empty());
            assert!(!engine.message.contains("yourself"));
        } else {
            assert_eq!(world.world().stops, 0);
            assert_eq!(setup.host.world().stopped.len(), 1);
            assert!(engine.message.contains("start it yourself"));
            assert_eq!(engine.take_server_notices().len(), 1);
        }
        engine.take_events();
        // The new version answers; that was asked for, not a gap.
        server.restart();
        engine.end_update_stop();
        step(&mut engine, false, 101.);
        step(&mut engine, false, 102.);
        assert!(!engine.pending(), "{}", engine.message);
        assert!(
            !engine
                .take_events()
                .iter()
                .any(|event| event.contains("gap"))
        );
    }
}
