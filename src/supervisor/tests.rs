use super::{fake::FakeHost, *};
use crate::{
    config::Provider,
    custom_engine::{Endpoint, PresetTemplate},
};
use std::sync::atomic::{AtomicU64, Ordering};

static SERIAL: AtomicU64 = AtomicU64::new(0);

struct Bench {
    folder: PathBuf,
    config: Config,
    host: FakeHost,
    supervisor: Supervisor,
    gate: Gate,
    recovering: bool,
    still_clear: bool,
    game: Option<String>,
}
impl Bench {
    fn new(edit: impl FnOnce(&mut ManagedStart)) -> Self {
        let folder = std::env::temp_dir().join(format!(
            "gamepause-supervisor-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&folder).unwrap();
        let mut profile = PresetTemplate::basalt_api().draft_profile();
        profile.endpoint = Some(Endpoint {
            address: "127.0.0.1:59999".into(),
            sealed_bearer: Some("00".into()),
        });
        profile.managed_start.enabled = true;
        profile.managed_start.launcher.path = r"D:\Server\start.cmd".into();
        edit(&mut profile.managed_start);
        let config = Config {
            providers: vec![Provider::Custom {
                id: "basalt-1".into(),
                enabled: true,
                profile: Box::new(profile),
            }],
            ..Config::default()
        };
        config.validate().unwrap();
        let host = FakeHost::new();
        let mut supervisor = Supervisor::new(Box::new(host.clone()));
        supervisor.open(&folder);
        Self {
            folder,
            config,
            host,
            supervisor,
            gate: Gate::Clear,
            recovering: false,
            still_clear: true,
            game: None,
        }
    }
    fn managed(&mut self) -> &mut ManagedStart {
        match &mut self.config.providers[0] {
            Provider::Custom { profile, .. } => &mut profile.managed_start,
            _ => unreachable!(),
        }
    }
    /// One tick; returns the state afterwards.
    fn tick(&mut self) -> ServerState {
        let (recovering, clear) = (self.recovering, self.still_clear);
        let game = self.game.clone();
        self.supervisor.run(&mut Turn {
            config: &self.config,
            gate: self.gate,
            recovering: &|_| recovering,
            still_clear: &mut || clear,
            claim: &mut |_, _| Ok(()),
            is_game: &|path| game.as_deref() == Some(path),
        });
        self.status().state
    }
    fn after(&mut self, seconds: u64) -> ServerState {
        self.host.world().pass(seconds);
        self.tick()
    }
    fn status(&self) -> ServerStatus {
        self.supervisor.status("basalt-1").unwrap().clone()
    }
    fn reason(&self) -> String {
        self.status().reason.unwrap_or_default()
    }
    fn launches(&self) -> u32 {
        self.host.world().launches
    }
    /// GamePause ends and starts again; the server is not told.
    fn restart_gamepause(&mut self) {
        self.supervisor = Supervisor::new(Box::new(self.host.clone()));
        self.supervisor.open(&self.folder);
    }
}
impl Drop for Bench {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}
fn program(path: &str, force: bool) -> ProgramToClose {
    ProgramToClose {
        path: path.into(),
        by_name: false,
        force,
    }
}

#[test]
fn nothing_starts_while_something_forbids_it() {
    let mut bench = Bench::new(|_| {});
    for gate in [
        Gate::Wait("a game is running"),
        Gate::Wait("AI is paused by you"),
        Gate::Wait("another program is using the GPU"),
        Gate::Wait("the restore delay is running"),
        Gate::Wait("waiting for game detection"),
    ] {
        bench.gate = gate;
        assert_eq!(bench.after(60), ServerState::Waiting);
    }
    bench.gate = Gate::Off("observation mode changes nothing");
    assert_eq!(bench.after(60), ServerState::NotRunning);
    bench.gate = Gate::Clear;
    bench.recovering = true;
    assert_eq!(bench.after(60), ServerState::Waiting);
    bench.recovering = false;
    // A game that started after the last scan is seen by the fresh one.
    bench.still_clear = false;
    assert_eq!(bench.after(60), ServerState::Waiting);
    assert_eq!(bench.launches(), 0);
    bench.still_clear = true;
    assert_eq!(bench.after(1), ServerState::Starting);
    assert_eq!(bench.launches(), 1);
}

#[test]
fn a_disabled_toggle_or_provider_touches_nothing() {
    let mut bench = Bench::new(|managed| managed.enabled = false);
    bench.supervisor.run(&mut Turn {
        config: &bench.config,
        gate: Gate::Clear,
        recovering: &|_| false,
        still_clear: &mut || panic!("nothing is due"),
        claim: &mut |_, _| panic!("nothing is due"),
        is_game: &|_| false,
    });
    assert!(bench.supervisor.halt(&bench.config).is_empty());
    assert!(bench.supervisor.status("basalt-1").is_none());
    assert_eq!(bench.launches(), 0);
    assert_eq!(std::fs::read_dir(&bench.folder).unwrap().count(), 0);
}

#[test]
fn an_existing_listener_is_adopted_and_never_stopped() {
    let mut bench = Bench::new(|_| {});
    bench.host.world().listeners = Some(vec![4242]);
    assert_eq!(bench.tick(), ServerState::Running);
    assert!(bench.supervisor.halt(&bench.config).is_empty());
    let world = bench.host.world();
    assert_eq!((world.launches, world.stops), (0, 0));
}

#[test]
fn an_unreadable_address_or_process_starts_nothing() {
    let mut bench = Bench::new(|_| {});
    bench.host.world().listeners = None;
    assert_eq!(bench.tick(), ServerState::Waiting);
    bench.host.world().listeners = Some(vec![]);
    assert_eq!(bench.tick(), ServerState::Starting);
    bench.host.world().tree_readable = false;
    assert_eq!(bench.after(700), ServerState::Waiting);
    assert_eq!(bench.launches(), 1);
}

#[test]
fn a_hold_stops_a_start_that_does_not_answer_yet() {
    let mut bench = Bench::new(|_| {});
    bench.tick();
    assert!(bench.supervisor.in_flight(&bench.config));
    assert!(bench.supervisor.halt(&bench.config).is_empty());
    assert_eq!(bench.host.world().stops, 1);
    assert!(!bench.supervisor.in_flight(&bench.config));
    // It was stopped on purpose: no failure, but the minimum gap applies.
    assert_eq!(bench.after(5), ServerState::Waiting);
    assert_eq!(bench.status().failed_starts, 0);
    assert_eq!(bench.after(30), ServerState::Starting);
}

#[test]
fn a_start_that_survives_being_stopped_keeps_the_gpu_in_use() {
    let mut bench = Bench::new(|_| {});
    bench.tick();
    bench.host.world().stuck = true;
    assert_eq!(bench.supervisor.halt(&bench.config).len(), 1);
    assert_eq!(bench.supervisor.halt(&bench.config).len(), 1);
    bench.host.world().stuck = false;
    assert!(bench.supervisor.halt(&bench.config).is_empty());
}

#[test]
fn a_server_that_answered_is_left_to_its_api() {
    let mut bench = Bench::new(|_| {});
    bench.tick();
    bench.host.world().serve();
    // Even when the hold is what notices the answer.
    assert!(bench.supervisor.halt(&bench.config).is_empty());
    assert_eq!(bench.after(1), ServerState::Running);
    // Later silence changes nothing.
    bench.host.world().answers = Some(false);
    assert!(bench.supervisor.halt(&bench.config).is_empty());
    bench.host.world().listeners = Some(vec![]);
    bench.host.world().pass(60);
    assert!(bench.supervisor.halt(&bench.config).is_empty());
    assert_eq!(bench.host.world().stops, 0);
    assert_eq!(bench.tick(), ServerState::Waiting);
    assert_eq!(bench.launches(), 1);
}

#[test]
fn an_answer_that_proves_nothing_does_not_stop_the_process() {
    let mut bench = Bench::new(|_| {});
    bench.tick();
    let pid = bench.host.world().running[1].pid;
    bench.host.world().listeners = Some(vec![pid]);
    bench.host.world().answers = None;
    assert_eq!(bench.supervisor.halt(&bench.config).len(), 1);
    assert_eq!(bench.host.world().stops, 0);
}

#[test]
fn short_runs_back_off_and_are_reported_once() {
    let mut bench = Bench::new(|_| {});
    bench.tick();
    for (failure, wait) in [60, 120, 240, 480, 600, 600].into_iter().enumerate() {
        bench.host.world().crash();
        assert_eq!(bench.after(2), ServerState::BackingOff);
        let status = bench.status();
        assert_eq!(status.failed_starts as usize, failure + 1);
        assert_eq!(status.retry_in_seconds, Some(wait));
        let notices = bench.supervisor.take_notices();
        assert_eq!(notices.len(), usize::from(failure == 2), "{notices:?}");
        assert_eq!(bench.after(wait - 1), ServerState::BackingOff);
        assert_eq!(bench.after(1), ServerState::Starting);
    }
    // A run of five minutes starts the count again.
    bench.host.world().serve();
    bench.after(300);
    bench.host.world().crash();
    assert_eq!(bench.tick(), ServerState::Starting);
    assert_eq!(bench.status().failed_starts, 0);
}

#[test]
fn a_launch_error_backs_off_and_leaves_no_record() {
    let mut bench = Bench::new(|_| {});
    bench.host.world().launch_fails = true;
    assert_eq!(bench.tick(), ServerState::BackingOff);
    assert!(!bench.supervisor.in_flight(&bench.config));
    bench.host.world().launch_fails = false;
    assert_eq!(bench.after(30), ServerState::BackingOff);
    assert_eq!(bench.after(30), ServerState::Starting);
}

#[test]
fn a_restarted_gamepause_recognises_its_server() {
    let mut bench = Bench::new(|_| {});
    bench.tick();
    bench.host.world().pass(400);
    bench.restart_gamepause();
    assert_eq!(bench.tick(), ServerState::Starting);
    // It may have ended between creating the launcher and letting it run.
    assert_eq!(bench.host.world().resumed.len(), 1);
    bench.host.world().serve();
    assert_eq!(bench.tick(), ServerState::Running);
    bench.restart_gamepause();
    assert_eq!(bench.tick(), ServerState::Running);
    assert_eq!(bench.host.world().resumed.len(), 1);
    assert_eq!(bench.launches(), 1);
    // Its run counts from the launch, not from when it was recognised.
    bench.host.world().crash();
    assert_eq!(bench.tick(), ServerState::Starting);
    assert_eq!(bench.status().failed_starts, 0);
}

#[test]
fn a_server_that_ended_unseen_is_not_a_failed_start() {
    let mut bench = Bench::new(|_| {});
    bench.tick();
    bench.host.world().crash();
    bench.restart_gamepause();
    assert_eq!(bench.tick(), ServerState::Starting);
    assert_eq!((bench.status().failed_starts, bench.launches()), (0, 2));
}

#[test]
fn turning_it_off_and_on_never_starts_a_second_copy() {
    let mut bench = Bench::new(|_| {});
    bench.tick();
    bench.managed().enabled = false;
    bench.supervisor.run(&mut Turn {
        config: &bench.config,
        gate: Gate::Clear,
        recovering: &|_| false,
        still_clear: &mut || true,
        claim: &mut |_, _| Ok(()),
        is_game: &|_| false,
    });
    assert_eq!(bench.supervisor.halt(&bench.config).len(), 0);
    assert_eq!(bench.host.world().stops, 0);
    bench.managed().enabled = true;
    assert_eq!(bench.after(100), ServerState::Starting);
    assert_eq!(bench.launches(), 1);
}

#[test]
fn an_unreadable_record_starts_nothing_and_is_kept() {
    let mut bench = Bench::new(|_| {});
    let file = bench.folder.join("managed-servers.json");
    for text in ["{", r#"{"version":2}"#] {
        std::fs::write(&file, text).unwrap();
        bench.restart_gamepause();
        assert_eq!(bench.tick(), ServerState::Waiting);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    }
    assert_eq!(bench.launches(), 0);
}

#[test]
fn a_launch_that_cannot_be_recorded_does_not_run() {
    let mut bench = Bench::new(|_| {});
    // A folder in its place makes every write fail.
    std::fs::create_dir(bench.folder.join("managed-servers.json")).unwrap();
    assert_eq!(bench.tick(), ServerState::BackingOff);
    assert!(bench.host.world().running.is_empty());
}

#[test]
fn conditions_wait_without_counting_as_failures() {
    let mut bench = Bench::new(|managed| {
        managed.min_available_ram_mib = Some(8_000);
        managed.max_gpu_used_mib = Some(1_000);
    });
    bench.host.world().ram = Some(7_999);
    assert_eq!(bench.tick(), ServerState::Waiting);
    assert_eq!(
        bench.reason(),
        "7999 MiB of memory is available, 8000 MiB is needed"
    );
    // Read again after five seconds, not on every tick.
    bench.host.world().ram = Some(8_000);
    assert_eq!(bench.after(4), ServerState::Waiting);
    bench.host.world().gpu = Some(1_001);
    assert_eq!(bench.after(1), ServerState::Waiting);
    assert_eq!(
        bench.reason(),
        "1001 MiB of GPU memory is in use, at most 1000 MiB is allowed"
    );
    bench.host.world().gpu = None;
    assert_eq!(bench.after(5), ServerState::Waiting);
    assert!(bench.reason().contains("could not be read"));
    bench.host.world().gpu = Some(1_000);
    bench.host.world().ram = None;
    assert_eq!(bench.after(5), ServerState::Waiting);
    assert!(bench.reason().contains("could not be read"));
    assert_eq!((bench.launches(), bench.status().failed_starts), (0, 0));
    bench.host.world().ram = Some(8_000);
    assert_eq!(bench.after(5), ServerState::Starting);
    // A running server is never stopped for them.
    bench.host.world().serve();
    bench.host.world().ram = Some(1);
    bench.host.world().gpu = Some(20_000);
    assert_eq!(bench.after(60), ServerState::Running);
    assert_eq!(bench.host.world().stops, 0);
}

const A: &str = r"D:\Apps\a.exe";
const B: &str = r"D:\Apps\b.exe";
const C: &str = r"D:\Apps\c.exe";
fn short_of_memory(programs: Vec<ProgramToClose>) -> Bench {
    let bench = Bench::new(|managed| {
        managed.min_available_ram_mib = Some(8_000);
        managed.close_programs = true;
        managed.programs = programs;
    });
    bench.host.world().ram = Some(6_000);
    bench
}

#[test]
fn programs_close_from_the_top_until_there_is_enough() {
    let mut bench = short_of_memory(vec![
        program(A, false),
        program(B, false),
        program(C, false),
    ]);
    for (path, frees) in [(A, 500), (B, 1_600), (C, 5_000)] {
        bench.host.world().program(path, true, frees);
    }
    assert_eq!(bench.tick(), ServerState::Waiting);
    assert!(bench.reason().ends_with("closing a.exe"));
    assert_eq!(bench.after(4), ServerState::Waiting);
    assert_eq!(bench.host.world().asked, [A]);
    assert_eq!(bench.after(1), ServerState::Waiting);
    assert_eq!(bench.host.world().asked, [A, B]);
    assert_eq!(bench.after(5), ServerState::Starting);
    assert_eq!(bench.host.world().asked, [A, B]);
    let notices = bench.supervisor.take_notices();
    assert_eq!(
        notices[0].text,
        "Closed a.exe, b.exe for Basalt. About 2100 MiB of memory became available."
    );
}

#[test]
fn only_a_program_marked_for_it_is_ended_and_only_after_ten_seconds() {
    let mut bench = short_of_memory(vec![program(A, false), program(B, true)]);
    bench.host.world().program(A, false, 9_000);
    bench.host.world().program(B, false, 9_000);
    bench.tick();
    bench.after(5);
    assert_eq!(bench.host.world().asked, [A, B]);
    bench.after(5);
    bench.after(4);
    assert!(bench.host.world().forced.is_empty());
    bench.after(1);
    assert_eq!(bench.host.world().forced, [B]);
    assert_eq!(bench.after(5), ServerState::Starting);
}

#[test]
fn each_program_gets_one_turn_until_the_server_ran_or_the_list_changed() {
    let mut bench = short_of_memory(vec![program(A, false)]);
    bench.host.world().program(A, true, 100);
    bench.tick();
    bench.after(5);
    // It came back by itself.
    bench.host.world().program(A, true, 100);
    for _ in 0..5 {
        assert_eq!(bench.after(5), ServerState::Waiting);
    }
    bench.restart_gamepause();
    bench.after(5);
    assert_eq!(bench.host.world().asked.len(), 1);
    // An edited entry is a new decision.
    bench.managed().programs[0].force = true;
    bench.after(5);
    assert_eq!(bench.host.world().asked.len(), 2);
    // So is the next start after a successful one.
    bench.host.world().ram = Some(9_000);
    assert_eq!(bench.after(5), ServerState::Starting);
    bench.host.world().serve();
    bench.after(400);
    bench.host.world().crash();
    bench.host.world().ram = Some(6_000);
    bench.host.world().program(A, true, 100);
    bench.after(5);
    assert_eq!(bench.host.world().asked.len(), 3);
}

#[test]
fn nothing_is_closed_unless_memory_is_the_only_obstacle() {
    let mut bench = short_of_memory(vec![program(A, true)]);
    bench.managed().max_gpu_used_mib = Some(100);
    bench.host.world().program(A, true, 9_000);
    bench.after(5);
    bench.managed().max_gpu_used_mib = None;
    bench.gate = Gate::Wait("a game is running");
    bench.after(5);
    bench.gate = Gate::Clear;
    bench.still_clear = false;
    bench.after(5);
    bench.still_clear = true;
    bench.host.world().listeners = Some(vec![1]);
    bench.after(5);
    bench.host.world().listeners = Some(vec![]);
    bench.host.world().ram = None;
    bench.after(5);
    assert!(bench.host.world().asked.is_empty());
}

#[test]
fn a_hold_ends_the_closing_before_the_next_program() {
    let mut bench = short_of_memory(vec![program(A, true), program(B, true)]);
    bench.host.world().program(A, false, 9_000);
    bench.host.world().program(B, true, 9_000);
    bench.tick();
    bench.gate = Gate::Wait("a game is running");
    bench.after(20);
    let world = bench.host.world();
    assert_eq!(world.asked, [A]);
    assert!(world.forced.is_empty());
}

#[test]
fn engines_games_and_servers_are_never_closed() {
    let mut bench = short_of_memory(vec![
        ProgramToClose {
            by_name: true,
            ..program(r"D:\Other\python.exe", true)
        },
        program(A, true),
        program(B, true),
    ]);
    // Another program with the name of a game's or an engine's file.
    bench.host.world().program(r"D:\Engine\python.exe", true, 1);
    bench.host.world().program(A, true, 1);
    bench.host.world().program(B, true, 1);
    bench.config.providers.push(Provider::Process {
        id: "apps".into(),
        enabled: true,
        apps: vec![crate::config::ProcessApp {
            name: "Engine".into(),
            path: r"D:\Engine\python.exe".into(),
            relaunch: false,
        }],
    });
    bench.game = Some(A.into());
    bench.tick();
    assert_eq!(bench.host.world().asked, [B]);
}

#[test]
fn status_text_names_the_state_and_what_is_missing() {
    let status = |state, reason: Option<&str>, retry| ServerStatus {
        state,
        reason: reason.map(str::to_owned),
        retry_in_seconds: retry,
        failed_starts: 1,
    };
    assert_eq!(
        status(ServerState::BackingOff, Some("x"), Some(60)).text(),
        "Start failed, next try in 60 s"
    );
    assert_eq!(
        status(ServerState::Waiting, Some("a game is running"), None).text(),
        "Waiting to start: a game is running"
    );
    assert_eq!(
        serde_json::to_value(status(ServerState::NotRunning, None, None)).unwrap(),
        serde_json::json!({"state": "not_running", "failed_starts": 1})
    );
}
