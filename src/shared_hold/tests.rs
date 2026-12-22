use super::*;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

const NOW: u64 = 2_000_000_000;

impl Registry {
    /// One request as a program would send it, answered at the current time.
    pub(crate) fn ask(&self, request: Value) -> Value {
        self.answer(request.to_string().as_bytes(), unix_now()).0
    }
    fn ask_at(&self, request: Value, now: u64) -> Value {
        self.answer(request.to_string().as_bytes(), now).0
    }
}
fn managing() -> View {
    View {
        managing: true,
        mode: "active".into(),
        ..Default::default()
    }
}
fn registry() -> Registry {
    let registry = Registry::default();
    registry.publish(Activity::Watching, managing());
    registry
}
fn unique(prefix: &str) -> String {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    format!(
        "{prefix}-{}-{}",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    )
}

#[test]
fn only_the_token_owner_can_release_a_hold() {
    let registry = registry();
    let first = registry.ask(json!({"op":"acquire","name":"One","reason":"render"}));
    let second = registry.ask(json!({"op":"acquire","name":"Two"}));
    let token = first["token"].as_str().unwrap();
    assert_eq!(token.len(), 64);
    assert_ne!(first["token"], second["token"]);
    assert_eq!(registry.names().as_deref(), Some("One, Two"));
    for guess in ["", "One", &token[1..]] {
        let reply = registry.ask(json!({"op":"release","token":guess}));
        assert_eq!(reply["error"], "unknown_token");
    }
    // Nobody can read another program's token from the status.
    let status = registry.ask(json!({"op":"status"}));
    assert!(!status.to_string().contains(token));
    assert_eq!(status["status"]["holds"]["external"][0]["reason"], "render");
    let reply = registry.ask(json!({"op":"release","token":token}));
    assert_eq!(reply["ok"], true);
    assert_eq!(registry.names().as_deref(), Some("Two"));
    let again = registry.ask(json!({"op":"release","token":token}));
    assert_eq!(again["error"], "unknown_token");
}

#[test]
fn malformed_and_unknown_requests_change_nothing() {
    let registry = registry();
    for request in [
        json!({"op":"run","command":"calc.exe"}),
        json!({"op":"resume"}),
        json!({"op":"status","extra":1}),
        json!({"op":"acquire"}),
        json!({"op":"acquire","name":" "}),
        json!({"op":"acquire","name":"a\nb"}),
        json!({"op":"acquire","name":"x".repeat(65)}),
        json!({"op":"acquire","name":"a","ttl_seconds":9}),
        json!({"op":"acquire","name":"a","ttl_seconds":86_401}),
        json!({"op":"acquire","name":"a","path":"C:\\x"}),
        json!([]),
    ] {
        let reply = registry.ask(request.clone());
        assert_eq!(reply["error"], "bad_request", "{request}");
    }
    assert_eq!(registry.answer(b"\xff{", NOW).0["ok"], false);
    assert!(!registry.active());
}

#[test]
fn holds_expire_unless_renewed_and_end_with_their_process() {
    let registry = registry();
    let reply = registry.ask_at(json!({"op":"acquire","name":"A","ttl_seconds":10}), NOW);
    let token = &reply["token"];
    registry.ask_at(
        json!({"op":"renew","token":token,"ttl_seconds":100}),
        NOW + 9,
    );
    registry.prune_at(NOW + 50);
    assert_eq!(registry.lock().holds.len(), 1);
    registry.prune_at(NOW + 109);
    assert!(registry.lock().holds.is_empty());
    let late = registry.ask_at(json!({"op":"renew","token":token}), NOW + 109);
    assert_eq!(late["error"], "unknown_token");

    let mut child = std::process::Command::new("cmd")
        .args(["/c", "pause"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let reply = registry.ask(json!({"op":"acquire","name":"B","pid":child.id()}));
    assert_eq!(reply["ok"], true, "{reply}");
    registry.prune();
    assert!(registry.active());
    drop(child.stdin.take());
    let _ = child.wait();
    registry.prune();
    assert!(!registry.active());
    assert!(registry.take_events().last().unwrap().contains("exited"));
}

#[test]
fn holds_are_limited_and_refused_when_nothing_is_managed() {
    let registry = registry();
    for _ in 0..MAX_HOLDS {
        assert_eq!(registry.ask(json!({"op":"acquire","name":"A"}))["ok"], true);
    }
    let reply = registry.ask(json!({"op":"acquire","name":"A"}));
    assert_eq!(reply["error"], "too_many_holds");
    let idle = Registry::default();
    let reply = idle.ask(json!({"op":"acquire","name":"A"}));
    assert_eq!(reply["error"], "not_managing");
    assert_eq!(
        idle.ask(json!({"op":"status"}))["status"]["managing"],
        false
    );
}

#[test]
fn paused_needs_a_tick_that_saw_the_newest_hold() {
    let registry = registry();
    let paused = |generation| View {
        paused: true,
        generation,
        ..managing()
    };
    let status = || registry.ask(json!({"op":"status"}))["status"].clone();
    registry.publish(Activity::Countdown, paused(0));
    assert_eq!(status()["paused"], true);
    registry.ask(json!({"op":"acquire","name":"A"}));
    assert_eq!(status()["paused"], false);
    registry.publish(Activity::ManualHold, paused(registry.generation()));
    assert_eq!(status()["paused"], true);
    registry.progress(Activity::Restoring);
    assert_eq!(status()["paused"], false);
    assert_eq!(status()["state"], "resuming");
}

#[test]
fn saved_holds_contain_no_token_and_unknown_files_are_kept() {
    let folder = std::env::temp_dir().join(unique("gamepause-holds"));
    std::fs::create_dir_all(&folder).unwrap();
    let registry = Registry::open(&folder).unwrap();
    registry.publish(Activity::Watching, managing());
    let reply = registry.ask(json!({"op":"acquire","name":"A"}));
    let text = std::fs::read_to_string(folder.join(FILE)).unwrap();
    assert!(!text.contains(reply["token"].as_str().unwrap()));
    let reopened = Registry::open(&folder).unwrap();
    assert!(reopened.active());
    let released = reopened.ask(json!({"op":"release","token":reply["token"]}));
    assert_eq!(released["ok"], true);
    assert!(!Registry::open(&folder).unwrap().active());

    std::fs::write(folder.join(FILE), r#"{"version":9,"holds":[]}"#).unwrap();
    assert!(Registry::open(&folder).is_err());
    assert!(
        std::fs::read_to_string(folder.join(FILE))
            .unwrap()
            .contains('9')
    );

    // A hold that cannot be saved is not granted.
    std::fs::remove_dir_all(&folder).unwrap();
    std::fs::write(&folder, "not a folder").unwrap();
    let reply = registry.ask(json!({"op":"acquire","name":"B"}));
    assert_eq!(reply["error"], "not_saved");
    std::fs::remove_file(&folder).unwrap();
}

#[test]
fn programs_reach_the_interface_through_the_pipe() {
    let name = format!(r"\\.\pipe\{}", unique("GamePause.Test"));
    let registry = Arc::new(registry());
    let woken = Arc::new(AtomicUsize::new(0));
    let counter = woken.clone();
    let server = Server::start_named(registry.clone(), name.clone(), move || {
        counter.fetch_add(1, Ordering::Relaxed);
    })
    .unwrap();
    assert_eq!(registry.address().as_deref(), Some(name.as_str()));
    // A second GamePause of the same user cannot take the name over.
    assert!(Server::start_named(registry.clone(), name.clone(), || ()).is_err());

    let poll = Duration::from_millis(5);
    let status = run_named(&name, &Command::Status, poll).unwrap();
    assert_eq!(status["status"]["managing"], true);
    let acquire = |wait| Command::Acquire {
        name: "Renderer".into(),
        reason: None,
        ttl: Some(60),
        pid: None,
        wait,
    };
    // Nothing verifies the pause, so waiting fails and leaves no hold.
    let error = run_named(&name, &acquire(Some(0)), poll).unwrap_err();
    assert!(error.to_string().contains("was released"), "{error:#}");
    assert!(!registry.active());

    let held = run_named(&name, &acquire(None), poll).unwrap();
    assert!(registry.active());
    let token = held["token"].as_str().unwrap().to_string();
    let renew = Command::Renew {
        token: token.clone(),
        ttl: None,
    };
    assert_eq!(
        run_named(&name, &renew, poll).unwrap()["expires_in_seconds"],
        3600
    );
    run_named(&name, &Command::Release { token }, poll).unwrap();
    assert_eq!(woken.load(Ordering::Relaxed), 4);

    // Several programs at once take turns.
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| run_named(&name, &Command::Status, poll).unwrap());
        }
    });
    let long = "x".repeat(pipe::MAX_REQUEST);
    assert!(pipe::request(&name, &long).unwrap().contains("bad_request"));
    run_named(&name, &Command::Status, poll).unwrap();

    drop(server);
    assert!(registry.address().is_none());
    let error = run_named(&name, &Command::Status, poll).unwrap_err();
    assert!(error.to_string().contains("not running"), "{error:#}");
}

#[test]
fn a_waiting_program_is_told_the_truth_about_its_hold() {
    let name = format!(r"\\.\pipe\{}", unique("GamePause.Test"));
    let registry = Arc::new(registry());
    let _server = Server::start_named(registry.clone(), name.clone(), || ()).unwrap();
    let poll = Duration::from_millis(5);
    let acquire = |wait| Command::Acquire {
        name: "Renderer".into(),
        reason: None,
        ttl: Some(60),
        pid: None,
        wait: Some(wait),
    };
    let paused = |registry: &Registry| {
        registry.publish(
            Activity::ManualHold,
            View {
                paused: true,
                generation: registry.generation(),
                ..managing()
            },
        );
    };
    let until_held = |registry: &Registry| {
        while !registry.active() {
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    // Verified while the hold lives: the answer carries a working token.
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| run_named(&name, &acquire(30), poll));
        until_held(&registry);
        paused(&registry);
        let reply = waiting.join().unwrap().unwrap();
        assert_eq!(reply["status"]["paused"], true);
        assert_eq!(reply["expires_in_seconds"], 60);
        let token = reply["token"].as_str().unwrap().into();
        run_named(&name, &Command::Release { token }, poll).unwrap();
    });
    // The user resumed AI during the wait, and AI is paused again for
    // something else: this program does not hold it.
    registry.publish(Activity::Watching, managing());
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| run_named(&name, &acquire(30), poll));
        until_held(&registry);
        registry.clear();
        paused(&registry);
        let error = format!("{:#}", waiting.join().unwrap().unwrap_err());
        assert!(error.contains("ended before the pause"), "{error}");
        assert!(error.contains("unknown_token"), "{error}");
    });
    // Ended during a wait that ran out: nothing is left active.
    registry.publish(Activity::Watching, managing());
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| run_named(&name, &acquire(1), poll));
        until_held(&registry);
        registry.clear();
        let error = format!("{:#}", waiting.join().unwrap().unwrap_err());
        assert!(error.contains("had already ended"), "{error}");
    });
}

#[test]
fn a_stalled_program_does_not_block_the_next_one() {
    let name = format!(r"\\.\pipe\{}", unique("GamePause.Test"));
    let _server = Server::start_named(Arc::new(registry()), name.clone(), || ()).unwrap();
    let stalled = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&name)
        .unwrap();
    let started = Instant::now();
    run_named(&name, &Command::Status, Duration::ZERO).unwrap();
    assert!(started.elapsed() < Duration::from_secs(8));
    drop(stalled);
}
