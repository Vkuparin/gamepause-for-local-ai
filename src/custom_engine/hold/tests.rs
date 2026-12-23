use std::cell::{Cell, RefCell};
use std::rc::Rc;

use serde_json::json;

use super::*;
use crate::custom_engine::fake_basalt::{FakeBasalt, KEY, Scripted};

#[derive(Clone, Default)]
struct FakeClock(Rc<Cell<Duration>>);
impl Clock for FakeClock {
    fn now(&self) -> Duration {
        self.0.get()
    }
}
#[derive(Clone)]
struct FakeOs(Rc<RefCell<(Vec<u32>, bool)>>);
impl HoldOs for FakeOs {
    fn endpoint_owners(&mut self, _: u16) -> Result<Vec<u32>> {
        Ok(self.0.borrow().0.clone())
    }
    fn process_gone(&mut self, _: u32, _: u64) -> bool {
        self.0.borrow().1
    }
}
struct NoClaims;
impl ClaimBoundary for NoClaims {
    fn claim(&self, _: &Binding, _: &CustomProfile) -> Result<()> {
        Ok(())
    }
}

/// One adapter, its server, and the journal entry a coordinator would keep.
struct Fixture {
    server: FakeBasalt,
    adapter: HoldAdapter<FakeOs, FakeClock>,
    clock: FakeClock,
    os: FakeOs,
    entry: Option<Entry<HoldSnapshot>>,
}
impl Fixture {
    fn new() -> Self {
        let server = FakeBasalt::start();
        let clock = FakeClock::default();
        let os = FakeOs(Rc::new(RefCell::new((vec![42], false))));
        let adapter = HoldAdapter::with_parts(
            os.clone(),
            clock.clone(),
            hold_binding("basalt-1"),
            server.profile(),
            Box::new(NoClaims),
        )
        .unwrap();
        Self {
            server,
            adapter,
            clock,
            os,
            entry: None,
        }
    }
    fn capture(&mut self) -> Result<()> {
        self.entry = Some(self.adapter.capture(&hold_binding("basalt-1"), &[])?);
        Ok(())
    }
    /// Plan, checkpoint, execute, and keep only what would be durable.
    fn unit(&mut self, intent: Intent) -> Result<()> {
        let entry = self.entry.as_mut().unwrap();
        let planned = self.adapter.plan(entry, intent)?;
        entry.payload.validate_transition(&planned.checkpoint)?;
        entry.payload = planned.checkpoint;
        let outcome = self.adapter.execute(&entry.binding.clone(), planned.work)?;
        entry.payload.validate_transition(&outcome.payload)?;
        entry.payload = outcome.payload;
        entry.restore_complete = outcome.restore_complete;
        validate_entry(entry)
    }
    fn held() -> Self {
        let mut fixture = Self::new();
        fixture.capture().unwrap();
        fixture.unit(Intent::Pause).unwrap();
        assert_eq!(fixture.stage(), HoldStage::Held);
        fixture
    }
    fn begin(&mut self, intent: Intent) {
        let entry = self.entry.as_mut().unwrap();
        self.adapter.begin(&mut entry.payload, intent).unwrap();
    }
    fn watch(&mut self) -> bool {
        let entry = self.entry.as_mut().unwrap();
        let Some(lost) = self.adapter.watch(&entry.payload) else {
            return false;
        };
        entry.payload.validate_transition(&lost).unwrap();
        entry.payload = lost;
        true
    }
    fn snapshot(&self) -> &HoldSnapshot {
        &self.entry.as_ref().unwrap().payload
    }
    fn stage(&self) -> HoldStage {
        self.snapshot().stage
    }
    fn error(&mut self, intent: Intent) -> anyhow::Error {
        self.unit(intent).unwrap_err()
    }
}

#[test]
fn capture_only_reads_and_a_round_trip_holds_then_releases() {
    let mut fixture = Fixture::new();
    fixture.capture().unwrap();
    assert_eq!(fixture.stage(), HoldStage::Captured);
    assert_eq!(fixture.server.count("GET /v1/status"), 1);
    assert_eq!(fixture.server.state.lock().unwrap().requests.len(), 1);

    fixture.unit(Intent::Pause).unwrap();
    assert!(fixture.snapshot().pause_complete);
    fixture.begin(Intent::Restore);
    fixture.unit(Intent::Restore).unwrap();
    assert_eq!(fixture.stage(), HoldStage::Released);
    assert!(fixture.entry.as_ref().unwrap().restore_complete);
    assert_eq!(fixture.snapshot().loaded_after_wake, Some(true));
    assert_eq!(
        fixture.server.state.lock().unwrap().bodies,
        [r#"{"unload":true}"#, "{}"]
    );
}

#[test]
fn busy_answers_drain_until_the_server_really_unloaded() {
    let mut fixture = Fixture::new();
    fixture.capture().unwrap();
    fixture.server.edit(|state| {
        state.pause = [Scripted::Busy, Scripted::Busy].into();
        state.running = 1;
        state.queued = 2;
    });
    for _ in 0..2 {
        let error = fixture.error(Intent::Pause);
        assert!(error.downcast_ref::<InferenceBusy>().is_some());
        let detail = &error.downcast_ref::<Draining>().unwrap().0;
        assert!(
            detail.contains("draining (1 running, 2 queued)"),
            "{detail}"
        );
        assert_eq!(fixture.stage(), HoldStage::PauseIntent);
        assert!(!fixture.snapshot().pause_complete);
        let usual = Duration::from_secs(30);
        let delay = fixture
            .adapter
            .retry_delay(&hold_binding("basalt-1"), &error, usual);
        assert_eq!(delay, DRAIN_RETRY);
    }
    fixture.unit(Intent::Pause).unwrap();
    assert_eq!(fixture.stage(), HoldStage::Held);
    assert_eq!(fixture.server.count("POST /pause"), 3);
}

#[test]
fn drain_timeout_asks_for_a_manual_retry_and_keeps_the_hold_owed() {
    let mut fixture = Fixture::new();
    fixture.capture().unwrap();
    fixture.server.edit(|state| {
        state.pause = vec![Scripted::Busy; 3].into();
        state.running = 1;
    });
    fixture.error(Intent::Pause);
    fixture.clock.0.set(DRAIN_BUDGET - Duration::from_secs(1));
    let error = fixture.error(Intent::Pause);
    assert!(error.downcast_ref::<InferenceBusy>().is_some());
    fixture.clock.0.set(DRAIN_BUDGET);
    let error = fixture.error(Intent::Pause);
    let manual = error.downcast_ref::<ManualRetryRequired>().unwrap();
    assert!(manual.0.contains("1 running, 0 queued"), "{}", manual.0);
    // Admission is closed on the server, so the release is still owed.
    assert!(fixture.snapshot().held());
    fixture.begin(Intent::Restore);
    fixture.unit(Intent::Restore).unwrap();
    assert_eq!(fixture.stage(), HoldStage::Released);
}

#[test]
fn only_a_verified_unload_counts_as_paused() {
    for reply in [
        "not json",
        "[]",
        r#"{"status":"paused"}"#,
        r#"{"status":"paused","unload":"maybe"}"#,
        r#"{"status":"ok","unload":"unloaded"}"#,
        // Claims success, but the server's own state says otherwise.
        r#"{"status":"paused","unload":"unloaded"}"#,
    ] {
        let mut fixture = Fixture::new();
        fixture.capture().unwrap();
        fixture
            .server
            .edit(|state| state.pause = [Scripted::Reply(200, reply)].into());
        fixture.error(Intent::Pause);
        assert_eq!(fixture.stage(), HoldStage::PauseIntent, "{reply}");
        assert!(!fixture.snapshot().pause_complete, "{reply}");
    }
}

#[test]
fn a_server_that_proves_too_little_is_refused_without_any_change() {
    type Change = fn(&mut crate::custom_engine::fake_basalt::State);
    let cases: [(Change, &str); 7] = [
        (|s| s.engine = json!("0.9.0"), "too old"),
        (|s| s.engine = json!("0.10.0-rc1"), "did not report"),
        (|s| s.engine = json!(null), "did not report"),
        (
            |s| {
                s.status = Some((
                    200,
                    r#"{"engine":"0.10.0","loaded":true,"loading":false}"#.into(),
                ))
            },
            "unexpected answer (started)",
        ),
        (
            |s| s.status = Some((401, "{}".into())),
            "refused the API key (HTTP 401)",
        ),
        (
            |s| s.status = Some((403, "{}".into())),
            "refused the API key (HTTP 403)",
        ),
        (|s| s.status = Some((404, "{}".into())), "does not offer"),
    ];
    for (change, expected) in cases {
        let mut fixture = Fixture::new();
        fixture.server.edit(change);
        let error = format!("{:#}", fixture.capture().unwrap_err());
        assert!(error.contains(expected), "{error}");
        assert!(!error.contains(KEY));
        assert_eq!(fixture.server.count("POST /pause"), 0);
        assert_eq!(fixture.server.count("POST /wake"), 0);
    }
}

#[test]
fn the_key_goes_only_to_a_single_listener() {
    let mut fixture = Fixture::new();
    fixture.os.0.borrow_mut().0 = vec![42, 43];
    assert!(fixture.capture().is_err());
    assert!(fixture.server.state.lock().unwrap().requests.is_empty());
}

#[test]
fn a_server_held_by_someone_else_is_neither_paused_nor_woken() {
    let mut fixture = Fixture::new();
    fixture.server.edit(|state| {
        state.paused = true;
        state.loaded = false;
    });
    fixture.capture().unwrap();
    assert_eq!(fixture.stage(), HoldStage::Foreign);
    fixture.unit(Intent::Pause).unwrap();
    assert!(fixture.snapshot().note().contains("another controller"));
    assert!(!fixture.watch());
    fixture.begin(Intent::Restore);
    fixture.unit(Intent::Restore).unwrap();
    assert!(fixture.entry.as_ref().unwrap().restore_complete);
    assert_eq!(fixture.server.count("POST /pause"), 0);
    assert_eq!(fixture.server.count("POST /wake"), 0);
}

#[test]
fn an_absent_server_is_a_quiet_session() {
    let mut fixture = Fixture::new();
    fixture.os.0.borrow_mut().0.clear();
    fixture.capture().unwrap();
    assert_eq!(fixture.stage(), HoldStage::Absent);
    fixture.unit(Intent::Pause).unwrap();
    assert!(fixture.snapshot().pause_complete);
    fixture.begin(Intent::Restore);
    fixture.unit(Intent::Restore).unwrap();
    assert!(fixture.server.state.lock().unwrap().requests.is_empty());
}

#[test]
fn a_failed_load_says_how_much_gpu_memory_is_missing_and_where_to_look() {
    let error = |message: &str| {
        let mut fixture = Fixture::held();
        let body = serde_json::json!({"error": {"type": "server_error", "message": message}});
        fixture
            .server
            .edit(|state| state.wake = [Scripted::Reply(503, body.to_string().leak())].into());
        fixture.begin(Intent::Restore);
        format!("{:#}", fixture.error(Intent::Restore))
    };
    let text = error(
        "Secret-Model did not load: --max-context 1048576 needs 9720 MiB, 8947 MiB available; \
         lower --max-context; the next request restarts it",
    );
    assert!(
        text.contains("773 MiB short of GPU memory (needs 9720, has 8947)"),
        "{text}"
    );
    assert!(text.contains("own log"), "{text}");
    assert!(!text.contains("Secret") && !text.contains("--"), "{text}");
    for other in [
        "Secret-Model did not load: the file is damaged",
        "it needs secret MiB, 12 MiB available",
        "it needs 10 MiB, 12 MiB available",
        "it needs 99999999999999999999 MiB, 12 MiB available",
    ] {
        let text = error(other);
        assert!(text.contains("the server reported an error"), "{text}");
        assert!(!text.to_lowercase().contains("secret"), "{text}");
    }
}

#[test]
fn a_refused_wake_keeps_the_hold_and_backs_off() {
    let mut fixture = Fixture::held();
    fixture.server.edit(|state| {
        state.wake = [
            Scripted::Busy,
            Scripted::Reply(503, r#"{"status":"no ram","error":"secret detail"}"#),
            Scripted::Reply(503, "not json"),
        ]
        .into();
    });
    fixture.begin(Intent::Restore);
    let usual = Duration::from_secs(10);
    let mut delays = vec![];
    for expected in ["busy", "not enough free memory (RAM)", "reported an error"] {
        let error = fixture.error(Intent::Restore);
        let text = format!("{error:#}");
        assert!(text.contains(expected), "{text}");
        assert!(!text.contains("secret"));
        assert_eq!(fixture.stage(), HoldStage::WakeIntent);
        delays.push(
            fixture
                .adapter
                .retry_delay(&hold_binding("basalt-1"), &error, usual),
        );
    }
    assert_eq!(delays, [usual, usual * 2, usual * 4]);
    fixture.unit(Intent::Restore).unwrap();
    assert_eq!(fixture.stage(), HoldStage::Released);
    assert_eq!(fixture.server.count("POST /wake"), 4);
}

#[test]
fn a_wake_may_take_as_long_as_a_reload() {
    let server = FakeBasalt::start();
    for (configured, expected) in [(60, 120), (300, 300)] {
        let mut profile = server.profile();
        profile.startup_timeout_secs = configured;
        let client = Client::new(&profile).unwrap();
        assert_eq!(client.wake_deadline(), Duration::from_secs(expected));
    }
}

#[test]
fn a_dropped_wake_is_settled_by_the_servers_state() {
    // Not applied: the server still reports the hold, so it stays owed.
    let mut fixture = Fixture::held();
    fixture
        .server
        .edit(|state| state.wake = [Scripted::Drop(false)].into());
    fixture.begin(Intent::Restore);
    fixture.error(Intent::Restore);
    assert_eq!(fixture.stage(), HoldStage::WakeIntent);
    fixture.unit(Intent::Restore).unwrap();
    assert_eq!(fixture.server.count("POST /wake"), 2);

    // Applied: the same silence, but the server accepts requests again.
    let mut fixture = Fixture::held();
    fixture
        .server
        .edit(|state| state.wake = [Scripted::Drop(true)].into());
    fixture.begin(Intent::Restore);
    fixture.unit(Intent::Restore).unwrap();
    assert_eq!(fixture.stage(), HoldStage::Released);
    assert_eq!(fixture.server.count("POST /wake"), 1);
}

#[test]
fn a_dropped_pause_is_sent_again_and_verified() {
    let mut fixture = Fixture::new();
    fixture.capture().unwrap();
    fixture
        .server
        .edit(|state| state.pause = [Scripted::Drop(true)].into());
    fixture.error(Intent::Pause);
    assert_eq!(fixture.stage(), HoldStage::PauseIntent);
    // Already paused, by this journal's own request: not another controller.
    fixture.unit(Intent::Pause).unwrap();
    assert_eq!(fixture.stage(), HoldStage::Held);
}

#[test]
fn a_restart_during_the_hold_is_reported_and_paused_again() {
    let mut fixture = Fixture::held();
    assert!(!fixture.watch());
    fixture.server.restart();
    assert!(fixture.watch());
    assert_eq!(fixture.stage(), HoldStage::Lost);
    assert_eq!(fixture.snapshot().last_gap, Some(GapReason::Restarted));
    assert_eq!(
        fixture.adapter.take_events(),
        ["Basalt: protection gap: the server restarted"]
    );
    fixture.unit(Intent::Pause).unwrap();
    assert_eq!(fixture.stage(), HoldStage::Held);
    assert_eq!(fixture.snapshot().held.as_ref().unwrap().started, 1_100);
    assert_eq!(fixture.snapshot().original.as_ref().unwrap().started, 1_000);
    assert!(fixture.snapshot().note().contains("Protection gap"));
    fixture.begin(Intent::Restore);
    fixture.unit(Intent::Restore).unwrap();
    assert_eq!(fixture.server.count("POST /wake"), 1);
}

#[test]
fn a_restarted_server_is_never_woken_for_the_old_hold() {
    let mut fixture = Fixture::held();
    fixture.server.restart();
    // Even when someone else has paused the new process meanwhile.
    fixture.server.edit(|state| state.paused = true);
    fixture.begin(Intent::Restore);
    fixture.unit(Intent::Restore).unwrap();
    assert_eq!(fixture.stage(), HoldStage::Lost);
    assert_eq!(fixture.server.count("POST /wake"), 0);
    assert_eq!(fixture.adapter.take_events().len(), 1);
}

#[test]
fn a_hold_released_or_broken_by_others_is_restored() {
    let mut fixture = Fixture::held();
    fixture.server.edit(|state| {
        state.paused = false;
        state.loaded = true;
    });
    assert!(fixture.watch());
    assert_eq!(fixture.snapshot().last_gap, Some(GapReason::Released));
    fixture.unit(Intent::Pause).unwrap();
    assert_eq!(fixture.snapshot().gaps, 1);

    fixture.server.edit(|state| state.loaded = true);
    assert!(fixture.watch());
    assert_eq!(fixture.stage(), HoldStage::PauseIntent);
    fixture.unit(Intent::Pause).unwrap();
    assert_eq!(fixture.snapshot().gaps, 2);
    assert_eq!(fixture.server.count("POST /pause"), 3);
}

#[test]
fn a_stopped_server_owes_nothing_and_is_held_when_it_returns() {
    let mut fixture = Fixture::held();
    *fixture.os.0.borrow_mut() = (vec![], true);
    assert!(fixture.watch());
    assert_eq!(fixture.snapshot().last_gap, Some(GapReason::Stopped));
    fixture.unit(Intent::Pause).unwrap();
    assert!(fixture.snapshot().pause_complete);
    assert!(!fixture.watch());

    fixture.server.restart();
    *fixture.os.0.borrow_mut() = (vec![43], true);
    assert!(fixture.watch());
    fixture.unit(Intent::Pause).unwrap();
    assert_eq!(fixture.stage(), HoldStage::Held);
    assert_eq!(fixture.server.count("POST /pause"), 2);
}

#[test]
fn a_silent_server_stops_counting_as_held_after_a_few_checks() {
    let mut fixture = Fixture::held();
    fixture.os.0.borrow_mut().0.clear();
    for _ in 1..MAX_SILENT_CHECKS {
        assert!(!fixture.watch());
    }
    assert!(fixture.watch());
    assert!(!fixture.snapshot().pause_complete);
    // Not provably gone, so the hold is still owed.
    assert!(fixture.snapshot().held());
    assert!(fixture.unit(Intent::Pause).is_err());
    fixture.os.0.borrow_mut().0 = vec![42];
    fixture.unit(Intent::Pause).unwrap();
    assert_eq!(fixture.snapshot().gaps, 0);
}

#[test]
fn several_models_keep_one_identity_while_the_shown_model_changes() {
    let mut fixture = Fixture::new();
    let rows = |first: &str| {
        vec![
            json!({"id":"a","created":1_000,"status":{"value":first}}),
            json!({"id":"b","created":1_001,"status":{"value":"unloaded"}}),
        ]
    };
    fixture.server.edit(|state| state.models = rows("loaded"));
    fixture.capture().unwrap();
    // Another model is shown once the first one unloaded.
    fixture.server.edit(|state| {
        state.started = 1_001;
        state.models = rows("unloaded");
    });
    fixture.unit(Intent::Pause).unwrap();
    assert!(!fixture.watch());
    // A model that is loaded, but not the shown one, still uses the GPU.
    fixture.server.edit(|state| state.models = rows("loaded"));
    assert!(fixture.watch());
    assert_eq!(fixture.snapshot().last_gap, Some(GapReason::Loaded));
}

#[test]
fn a_new_key_is_accepted_during_a_hold_but_a_new_address_is_not() {
    let mut fixture = Fixture::held();
    let mut rotated = fixture.server.profile();
    rotated.name = "Renamed".into();
    fixture.adapter.reconfigure(&rotated).unwrap();
    let mut moved = rotated;
    moved.endpoint.as_mut().unwrap().address = "127.0.0.1:9".into();
    assert!(fixture.adapter.reconfigure(&moved).is_err());
    fixture.begin(Intent::Restore);
    fixture.unit(Intent::Restore).unwrap();
}

#[test]
fn saved_evidence_is_strict_and_holds_no_secret() {
    let fixture = Fixture::held();
    let text = serde_json::to_string(fixture.snapshot()).unwrap();
    assert!(!text.contains(KEY) && !text.contains("bearer"));
    let mut value = serde_json::to_value(fixture.snapshot()).unwrap();
    value["extra"] = json!(1);
    assert!(serde_json::from_value::<HoldSnapshot>(value).is_err());
    let mut other = fixture.snapshot().clone();
    other.original.as_mut().unwrap().started += 1;
    assert!(fixture.snapshot().validate_transition(&other).is_err());
    other = fixture.snapshot().clone();
    other.version = 2;
    assert!(other.validate().is_err());
}

#[test]
fn an_api_profile_cannot_reach_process_control() {
    let server = FakeBasalt::start();
    let profile = server.profile();
    assert!(
        crate::custom_engine::Adapter::new(
            WindowsEngineOs,
            crate::custom_engine::binding("basalt-1"),
            profile.clone(),
            Box::new(NoClaims),
        )
        .is_err()
    );
    for field in [
        |p: &mut CustomProfile| p.target_exe = r"C:\AI\basalt.exe".into(),
        |p: &mut CustomProfile| p.launcher.path = r"C:\AI\start.bat".into(),
        |p: &mut CustomProfile| p.stop_descendants = true,
        |p: &mut CustomProfile| p.endpoint.as_mut().unwrap().sealed_bearer = None,
        |p: &mut CustomProfile| p.endpoint.as_mut().unwrap().address = "192.168.1.5:80".into(),
    ] {
        let mut changed = profile.clone();
        field(&mut changed);
        assert!(changed.validate().is_err());
    }
    profile.validate().unwrap();
}
