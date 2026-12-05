//! Profile validation, preset and process-boundary tests. The mock
//! boundary tests are pure: nothing here touches the filesystem, network or
//! DPAPI. The fixture tests at the bottom spawn real stand-in processes and
//! are #[ignore]d; run them explicitly with `cargo test -- --ignored`.

use super::config::{
    BusyProbe, CustomProfile, DEFAULT_STARTUP_TIMEOUT_SECS, DEFAULT_STOP_TIMEOUT_SECS, Endpoint,
    Launcher, Preset, ProbeValue, ReadyProbe, StopMethod,
};
use super::presets::PresetTemplate;
use serde_json::json;

/// The ticket example, structurally valid and disabled.
const EXAMPLE_JSON: &str = r#"{
  "name": "Basalt", "preset": "basalt",
  "target_exe": "C:\\AI\\basalt\\bin\\basalt.exe",
  "launcher": {"path": "C:\\AI\\basalt\\start.bat", "working_dir": "C:\\AI\\basalt"},
  "stop": {"kind": "command", "path": "C:\\AI\\basalt\\stop.bat", "working_dir": "C:\\AI\\basalt"},
  "allow_unmonitored_interrupt": false,
  "accept_launcher_model_state": false,
  "endpoint": {"address": "127.0.0.1:8080", "sealed_bearer": null},
  "busy": null, "ready": null,
  "startup_timeout_secs": 180, "stop_timeout_secs": 15
}"#;

/// A structurally valid disabled profile used as the mutation base.
fn valid_profile() -> CustomProfile {
    CustomProfile {
        name: "Basalt".into(),
        preset: Preset::Basalt,
        target_exe: r"C:\AI\basalt\bin\basalt.exe".into(),
        launcher: Launcher {
            path: r"C:\AI\basalt\start.bat".into(),
            working_dir: Some(r"C:\AI\basalt".into()),
        },
        stop: Some(StopMethod::Command {
            path: r"C:\AI\basalt\stop.bat".into(),
            working_dir: Some(r"C:\AI\basalt".into()),
        }),
        allow_unmonitored_interrupt: false,
        accept_launcher_model_state: false,
        endpoint: Some(Endpoint {
            address: "127.0.0.1:8080".into(),
            sealed_bearer: None,
        }),
        busy: Some(BusyProbe::JsonAllZero {
            path: "/v1/requests".into(),
            fields: vec![vec!["running".into()], vec!["waiting".into()]],
        }),
        ready: Some(ReadyProbe::HttpStatus {
            path: "/health".into(),
        }),
        startup_timeout_secs: DEFAULT_STARTUP_TIMEOUT_SECS,
        stop_timeout_secs: DEFAULT_STOP_TIMEOUT_SECS,
    }
}

#[test]
fn example_profile_round_trips() {
    let profile: CustomProfile = serde_json::from_str(EXAMPLE_JSON).unwrap();
    assert_eq!(profile.name, "Basalt");
    assert_eq!(profile.preset, Preset::Basalt);
    assert_eq!(profile.target_exe, r"C:\AI\basalt\bin\basalt.exe");
    assert_eq!(profile.launcher.path, r"C:\AI\basalt\start.bat");
    assert_eq!(
        profile.stop,
        Some(StopMethod::Command {
            path: r"C:\AI\basalt\stop.bat".into(),
            working_dir: Some(r"C:\AI\basalt".into()),
        })
    );
    assert!(!profile.allow_unmonitored_interrupt);
    assert!(!profile.accept_launcher_model_state);
    let endpoint = profile.endpoint.as_ref().unwrap();
    assert_eq!(endpoint.address, "127.0.0.1:8080");
    assert!(endpoint.sealed_bearer.is_none());
    assert!(profile.busy.is_none());
    assert!(profile.ready.is_none());
    assert_eq!(profile.startup_timeout_secs, 180);
    assert_eq!(profile.stop_timeout_secs, 15);
    // The disabled example is structurally valid but not enable-ready.
    profile.validate().unwrap();
    assert!(profile.validate_enabled().is_err());

    // Round-trip: explicit nulls serialize away, the profile survives a
    // second parse unchanged.
    let serialized = serde_json::to_string(&profile).unwrap();
    assert!(!serialized.contains("sealed_bearer"));
    assert!(!serialized.contains("\"busy\""));
    let reparsed: CustomProfile = serde_json::from_str(&serialized).unwrap();
    assert_eq!(reparsed, profile);
}

#[test]
fn serde_is_strict_about_fields_tags_and_presets() {
    // Unknown fields everywhere are refused.
    for target in [
        json!({"name": "x", "target_exe": "C:\\a.exe", "launcher": {"path": "C:\\a.bat"}, "stop": {"kind": "terminate"}, "extra": 1}),
        json!({"name": "x", "target_exe": "C:\\a.exe", "launcher": {"path": "C:\\a.bat", "extra": 1}, "stop": {"kind": "terminate"}}),
        json!({"name": "x", "target_exe": "C:\\a.exe", "launcher": {"path": "C:\\a.bat"}, "stop": {"kind": "terminate"}, "endpoint": {"address": "127.0.0.1:1", "extra": 1}}),
    ] {
        assert!(
            serde_json::from_value::<CustomProfile>(target).is_err(),
            "unknown field must be refused"
        );
    }
    // Unknown enum variants and wrong tags are refused.
    for target in [
        json!({"name": "x", "preset": "strata", "target_exe": "C:\\a.exe", "launcher": {"path": "C:\\a.bat"}, "stop": {"kind": "terminate"}}),
        json!({"name": "x", "target_exe": "C:\\a.exe", "launcher": {"path": "C:\\a.bat"}, "stop": {"kind": "shutdown"}}),
        json!({"name": "x", "target_exe": "C:\\a.exe", "launcher": {"path": "C:\\a.bat"}, "stop": {"kind": "terminate"}, "busy": {"kind": "http_status", "path": "/x"}}),
        json!({"name": "x", "target_exe": "C:\\a.exe", "launcher": {"path": "C:\\a.bat"}, "stop": {"kind": "terminate"}, "ready": {"kind": "bogus"}}),
    ] {
        assert!(
            serde_json::from_value::<CustomProfile>(target).is_err(),
            "unknown variant or tag must be refused"
        );
    }
}

#[test]
fn defaults_fill_omitted_fields() {
    let profile: CustomProfile = serde_json::from_value(json!({
        "name": "x", "target_exe": "C:\\a.exe",
        "launcher": {"path": "C:\\a.bat"}, "stop": {"kind": "terminate"},
    }))
    .unwrap();
    assert_eq!(profile.preset, Preset::Generic);
    assert!(!profile.allow_unmonitored_interrupt);
    assert!(!profile.accept_launcher_model_state);
    assert!(profile.endpoint.is_none());
    assert!(profile.busy.is_none());
    assert!(profile.ready.is_none());
    assert_eq!(profile.startup_timeout_secs, DEFAULT_STARTUP_TIMEOUT_SECS);
    assert_eq!(profile.stop_timeout_secs, DEFAULT_STOP_TIMEOUT_SECS);
    assert!(profile.launcher.working_dir.is_none());
}

#[test]
fn unicode_spaces_and_missing_files_are_accepted() {
    // Structural validation never touches the filesystem, so paths with
    // Unicode, spaces and files that do not exist are all fine.
    let mut profile = valid_profile();
    profile.target_exe = r"C:\AI stuff\élny\basalt.exe".into();
    profile.launcher.path = r"C:\AI stuff\élny\start script.bat".into();
    profile.stop = Some(StopMethod::Command {
        path: r"Z:\removable\stop script.ps1".into(),
        working_dir: None,
    });
    profile.validate().unwrap();
}

#[test]
fn invalid_target_paths_are_rejected() {
    let cases: Vec<(&str, &str)> = vec![
        ("empty", ""),
        ("relative", r"AI\basalt\bin\basalt.exe"),
        ("drive relative", r"C:basalt.exe"),
        ("UNC", r"\\server\share\basalt.exe"),
        ("device path", r"\\?\C:\AI\basalt.exe"),
        ("wrong extension", r"C:\AI\basalt\bin\basalt.bat"),
        ("no extension", r"C:\AI\basalt\bin\basalt"),
        ("trailing separator", r"C:\AI\basalt.exe\"),
        ("shell target", r"C:\Windows\System32\cmd.exe"),
        (
            "powershell target",
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
        ),
        ("pwsh target", r"C:\Program Files\PowerShell\7\pwsh.exe"),
        ("bash target", r"C:\Program Files\Git\bin\bash.exe"),
        ("wsl target", r"C:\Windows\System32\wsl.exe"),
        ("interpreter target", r"C:\Python\python.exe"),
        ("node target", r"C:\Program Files\nodejs\node.exe"),
        ("service host", r"C:\Windows\System32\svchost.exe"),
        ("self target", r"C:\Program Files\GamePause\GamePause.exe"),
        (
            "self cli target",
            r"C:\Program Files\GamePause\GamePauseCli.exe",
        ),
        ("embedded nul", "C:\\AI\u{0}basalt.exe"),
        ("newline", "C:\\AI\nbasalt.exe"),
        ("dot segment", r"C:\AI\..\bin\basalt.exe"),
    ];
    for (_, path) in cases {
        let mut profile = valid_profile();
        profile.target_exe = path.into();
        assert!(
            profile.validate().is_err(),
            "target {path:?} must be rejected"
        );
    }
}

#[test]
fn launcher_and_stop_rules() {
    // Launch/stop only accept .bat/.cmd/.ps1/.exe.
    let mut profile = valid_profile();
    profile.launcher.path = r"C:\AI\basalt\start.sh".into();
    assert!(profile.validate().is_err());
    profile.launcher.path = r"C:\AI\basalt\start".into();
    assert!(profile.validate().is_err());
    profile.launcher.path = r"C:\AI\basalt\start.EXE".into();
    profile.validate().unwrap();

    // Working directories must be absolute local paths.
    let mut profile = valid_profile();
    profile.launcher.working_dir = Some("AI\\basalt".into());
    assert!(profile.validate().is_err());
    profile.launcher.working_dir = Some(r"D:\".into());
    profile.validate().unwrap();

    // Stop script equal to the launcher is refused, case- and
    // separator-insensitively.
    for stop_path in [r"c:\ai\basalt\START.BAT", r"C:/AI/basalt/start.bat"] {
        let mut profile = valid_profile();
        profile.stop = Some(StopMethod::Command {
            path: stop_path.into(),
            working_dir: None,
        });
        assert!(
            profile.validate().is_err(),
            "stop {stop_path:?} equals launcher"
        );
    }
    // A different script with the same name is fine.
    let mut profile = valid_profile();
    profile.stop = Some(StopMethod::Command {
        path: r"C:\AI\basalt\stop.cmd".into(),
        working_dir: None,
    });
    profile.validate().unwrap();

    // Helpers must not target WSL or GamePause.
    let mut profile = valid_profile();
    profile.stop = Some(StopMethod::Command {
        path: r"C:\Windows\System32\wsl.exe".into(),
        working_dir: None,
    });
    assert!(profile.validate().is_err());
    profile.stop = Some(StopMethod::Command {
        path: r"C:\Program Files\GamePause\GamePauseCli.exe".into(),
        working_dir: None,
    });
    assert!(profile.validate().is_err());
}

#[test]
fn stop_choice_is_explicit() {
    // No stop method: refused on save.
    let mut profile = valid_profile();
    profile.stop = None;
    assert!(profile.validate().is_err());
    // Explicit Terminate is a valid saved choice.
    profile.stop = Some(StopMethod::Terminate);
    profile.validate().unwrap();
}

#[test]
fn endpoint_rules() {
    let invalid = [
        "http://127.0.0.1:8080",
        "[::1]:8080",
        "192.168.1.5:8080",
        "127.0.0.1",
        "127.0.0.1:0",
        "127.0.0.1:8080/path",
        "user:pass@localhost:8080",
    ];
    for address in invalid {
        let mut profile = valid_profile();
        profile.endpoint.as_mut().unwrap().address = address.into();
        assert!(
            profile.validate().is_err(),
            "endpoint {address:?} must be rejected"
        );
    }
    for address in ["localhost:8080", "127.0.0.1:1", "localhost:65535"] {
        let mut profile = valid_profile();
        profile.endpoint.as_mut().unwrap().address = address.into();
        profile
            .validate()
            .unwrap_or_else(|e| panic!("{address} rejected: {e}"));
    }
}

#[test]
fn sealed_bearer_format_and_redaction() {
    // Format rules: even-length hex, bounded length.
    let invalid: Vec<String> = vec![
        "".into(),
        "abc".into(),
        "zz".into(),
        "0x1f".into(),
        "a".repeat(4098),
    ];
    for sealed in invalid {
        let mut profile = valid_profile();
        profile.endpoint.as_mut().unwrap().sealed_bearer = Some(sealed.clone());
        assert!(
            profile.validate().is_err(),
            "sealed blob {sealed:?} must be refused"
        );
    }
    let mut profile = valid_profile();
    profile.endpoint.as_mut().unwrap().sealed_bearer = Some("0a1Bc9".into());
    profile.validate().unwrap();

    // Debug redacts the blob; serialization keeps the sealed ciphertext.
    profile.endpoint.as_mut().unwrap().sealed_bearer = Some("SENSITIVESENTINEL".into());
    let debug = format!("{profile:?}");
    assert!(!debug.contains("SENSITIVESENTINEL"));
    assert!(debug.contains("<sealed>"));
    let json = serde_json::to_string(&profile).unwrap();
    assert!(json.contains("SENSITIVESENTINEL"));

    // A malformed blob never appears in an error message.
    let mut profile = valid_profile();
    profile.endpoint.as_mut().unwrap().sealed_bearer = Some("SENSITIVE-not-hex".into());
    let error = profile.validate().unwrap_err().to_string();
    assert!(
        !error.contains("SENSITIVE"),
        "sealed data leaked into error: {error}"
    );
}

#[test]
fn probe_paths_reject_dangerous_forms() {
    let invalid = [
        "v1/requests",
        "//host/v1",
        "/v1//requests",
        "/v1/..",
        "/../admin",
        "/%2e%2e/admin",
        "/v1?query=1",
        "/v1#frag",
        "/v1\\requests",
        "/v1/\u{0}requests",
        "/v1/",
    ];
    for path in invalid {
        let mut profile = valid_profile();
        profile.busy = Some(BusyProbe::JsonAllZero {
            path: path.into(),
            fields: vec![vec!["running".into()]],
        });
        assert!(
            profile.validate().is_err(),
            "probe path {path:?} must be rejected"
        );
        let mut profile = valid_profile();
        profile.ready = Some(ReadyProbe::HttpStatus { path: path.into() });
        assert!(
            profile.validate().is_err(),
            "ready path {path:?} must be rejected"
        );
    }
    for path in ["/", "/v1/requests", "/health", "/v1/my path"] {
        let mut profile = valid_profile();
        profile.busy = Some(BusyProbe::JsonAllZero {
            path: path.into(),
            fields: vec![vec!["running".into()]],
        });
        profile
            .validate()
            .unwrap_or_else(|e| panic!("{path} rejected: {e}"));
    }
}

#[test]
fn busy_field_rules() {
    // Empty list, too many fields, too deep nesting, empty keys, duplicates.
    let mut profile = valid_profile();
    profile.busy = Some(BusyProbe::JsonAllZero {
        path: "/v1/requests".into(),
        fields: vec![],
    });
    assert!(profile.validate().is_err());

    let mut profile = valid_profile();
    profile.busy = Some(BusyProbe::JsonAllZero {
        path: "/v1/requests".into(),
        fields: (0..17).map(|i| vec![format!("field{i}")]).collect(),
    });
    assert!(profile.validate().is_err());

    let mut profile = valid_profile();
    profile.busy = Some(BusyProbe::JsonAllZero {
        path: "/v1/requests".into(),
        fields: vec![vec!["a".into(); 9]],
    });
    assert!(profile.validate().is_err());
    let mut profile = valid_profile();
    profile.busy = Some(BusyProbe::JsonAllZero {
        path: "/v1/requests".into(),
        fields: vec![vec!["a".into(); 8]],
    });
    profile.validate().unwrap();

    let mut profile = valid_profile();
    profile.busy = Some(BusyProbe::JsonAllZero {
        path: "/v1/requests".into(),
        fields: vec![vec!["running".into()], vec![String::new()]],
    });
    assert!(profile.validate().is_err());

    let mut profile = valid_profile();
    profile.busy = Some(BusyProbe::JsonAllZero {
        path: "/v1/requests".into(),
        fields: vec![vec!["running".into()], vec!["running".into()]],
    });
    assert!(profile.validate().is_err());

    // Readiness json_equals rejects an empty field path too.
    let mut profile = valid_profile();
    profile.ready = Some(ReadyProbe::JsonEquals {
        path: "/health".into(),
        field: vec![],
        expected: ProbeValue::Bool(true),
    });
    assert!(profile.validate().is_err());
}

#[test]
fn timeouts_are_bounded() {
    for (startup, stop) in [(9, 15), (901, 15), (180, 0), (180, 61)] {
        let mut profile = valid_profile();
        profile.startup_timeout_secs = startup;
        profile.stop_timeout_secs = stop;
        assert!(
            profile.validate().is_err(),
            "{startup}/{stop} must be rejected"
        );
    }
    for (startup, stop) in [(10, 1), (900, 60), (180, 15)] {
        let mut profile = valid_profile();
        profile.startup_timeout_secs = startup;
        profile.stop_timeout_secs = stop;
        profile.validate().unwrap();
    }
}

#[test]
fn probes_require_an_endpoint() {
    let mut profile = valid_profile();
    profile.endpoint = None;
    assert!(profile.validate().is_err());
    profile.endpoint = Some(Endpoint {
        address: "127.0.0.1:8080".into(),
        sealed_bearer: None,
    });
    profile.validate().unwrap();
}

#[test]
fn enablement_requires_acceptance_and_idle_check() {
    // The disabled example cannot be enabled as-is.
    let example: CustomProfile = serde_json::from_str(EXAMPLE_JSON).unwrap();
    let error = example.validate_enabled().unwrap_err().to_string();
    assert!(error.contains("launcher"), "missing acceptance: {error}");

    // Acceptance alone is not enough without a busy probe or permission.
    let mut profile = example.clone();
    profile.accept_launcher_model_state = true;
    assert!(profile.validate_enabled().is_err());

    // Explicit unmonitored permission completes the set.
    profile.allow_unmonitored_interrupt = true;
    profile.validate_enabled().unwrap();

    // A busy probe also completes the set, without force permission.
    let mut profile = example;
    profile.accept_launcher_model_state = true;
    profile.busy = Some(BusyProbe::JsonAllZero {
        path: "/v1/requests".into(),
        fields: vec![vec!["running".into()]],
    });
    profile.validate_enabled().unwrap();
}

#[test]
fn probe_value_is_a_typed_scalar() {
    let parse = |expected: serde_json::Value| -> Option<ProbeValue> {
        serde_json::from_value(expected).ok()
    };
    assert_eq!(parse(json!(true)), Some(ProbeValue::Bool(true)));
    assert_eq!(parse(json!(42)), Some(ProbeValue::Int(42)));
    assert_eq!(
        parse(json!("ready")),
        Some(ProbeValue::Text("ready".into()))
    );
    // Floats, null and integers beyond i64 are not typed scalars.
    assert!(serde_json::from_value::<ProbeValue>(json!(1.5)).is_err());
    assert!(serde_json::from_value::<ProbeValue>(json!(null)).is_err());
    assert!(serde_json::from_str::<ProbeValue>("99999999999999999999999").is_err());
}

#[test]
fn preset_templates_are_pure_and_incomplete() {
    let templates = PresetTemplate::all();
    assert_eq!(templates.len(), 2);
    assert_eq!(templates[0].preset, Preset::Generic);
    assert_eq!(templates[1].preset, Preset::Basalt);

    // Generic: no endpoint, no probes, no secrets, no commands.
    let generic = PresetTemplate::generic().draft_profile();
    assert_eq!(generic.name, "Custom engine");
    assert_eq!(generic.preset, Preset::Generic);
    assert!(generic.endpoint.is_none());
    assert!(generic.busy.is_none());
    assert!(generic.ready.is_none());
    assert!(generic.stop.is_none());
    assert!(!generic.allow_unmonitored_interrupt);
    assert!(!generic.accept_launcher_model_state);
    assert!(generic.target_exe.is_empty());
    assert!(generic.launcher.path.is_empty());

    // Basalt: suggested editable address only; nothing claimed or prefilled.
    let basalt = PresetTemplate::basalt().draft_profile();
    assert_eq!(basalt.name, "Basalt");
    let endpoint = basalt.endpoint.as_ref().unwrap();
    assert_eq!(endpoint.address, "127.0.0.1:8080");
    assert!(endpoint.sealed_bearer.is_none());
    assert!(basalt.busy.is_none());
    assert!(basalt.ready.is_none());
    assert!(basalt.stop.is_none());
    assert!(!basalt.allow_unmonitored_interrupt);
    assert!(!basalt.accept_launcher_model_state);

    // Drafts are incomplete by construction: saving them unchanged is
    // refused, and construction has no side effects (pure, repeatable).
    for template in PresetTemplate::all() {
        assert!(template.draft_profile().validate().is_err());
        assert_eq!(template.draft_profile(), template.draft_profile());
    }
}

// --- Process boundary ------------------------------------------------------

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::native::WindowsEngineOs;
use super::target::{
    Candidate, Captured, Confirmation, EngineOs, Helper, HelperState, Observation, StopResult,
    capture_target, classify, confirm_gone, confirm_stop, same_instance, stop_target,
};
use crate::process_session::{Found, Launch};

/// Programmable stand-in for the OS seam. Every method records its calls
/// and returns what the test programmed; failures are explicit, never
/// silent, and the fake never invents an observation of its own.
struct FakeOs {
    observation: Observation,
    observed: Vec<String>,
    launch_result: Result<Launch, String>,
    children_result: Result<Vec<Found>, String>,
    started: Vec<(String, Option<String>)>,
    start_result: Result<(), String>,
    helper_result: Result<HelperState, String>,
    terminated: Vec<(u32, Option<Launch>)>,
    terminate_result: Result<(), String>,
    alive_result: Result<bool, String>,
}

impl FakeOs {
    fn new() -> Self {
        Self {
            observation: Observation::Absent,
            observed: Vec::new(),
            launch_result: Ok(Launch {
                command_line: String::new(),
                directory: String::new(),
            }),
            children_result: Ok(Vec::new()),
            started: Vec::new(),
            start_result: Ok(()),
            helper_result: Ok(HelperState::Exited(0)),
            terminated: Vec::new(),
            terminate_result: Ok(()),
            alive_result: Ok(false),
        }
    }
}

impl EngineOs for FakeOs {
    fn observe(&mut self, path: &str) -> anyhow::Result<Observation> {
        self.observed.push(path.to_string());
        Ok(self.observation.clone())
    }
    fn launch_details(&mut self, _found: &Found) -> anyhow::Result<Launch> {
        self.launch_result.clone().map_err(anyhow::Error::msg)
    }
    fn children(&mut self, _pid: u32) -> anyhow::Result<Vec<Found>> {
        self.children_result.clone().map_err(anyhow::Error::msg)
    }
    fn alive(&mut self, _found: &Found) -> anyhow::Result<bool> {
        self.alive_result.clone().map_err(anyhow::Error::msg)
    }
    fn terminate(&mut self, found: &Found, expected: Option<&Launch>) -> anyhow::Result<()> {
        self.terminated.push((found.pid, expected.cloned()));
        self.terminate_result.clone().map_err(anyhow::Error::msg)
    }
    fn start_stop_command(
        &mut self,
        path: &str,
        working_dir: Option<&str>,
    ) -> anyhow::Result<Helper> {
        self.started
            .push((path.to_string(), working_dir.map(String::from)));
        self.start_result.clone().map_err(anyhow::Error::msg)?;
        Ok(Helper::new(4242, 1, std::ptr::null_mut()))
    }
    fn helper_exited(&mut self, _helper: &Helper) -> anyhow::Result<HelperState> {
        self.helper_result.clone().map_err(anyhow::Error::msg)
    }
    fn listener_owners(&mut self, _port: u16) -> anyhow::Result<Vec<u32>> {
        Ok(Vec::new())
    }
}

fn fixture_found(pid: u32, birth: u64, path: &str) -> Found {
    Found {
        pid,
        created_at: birth,
        parent: 1,
        path: path.into(),
    }
}

fn fixture_launch() -> Launch {
    Launch {
        command_line: r#""C:\AI\engine\engine.exe" --serve"#.into(),
        directory: r"C:\AI\engine".into(),
    }
}

fn profile_with(stop: StopMethod) -> CustomProfile {
    CustomProfile {
        name: "Fixture".into(),
        preset: Preset::Generic,
        target_exe: r"C:\AI\engine\engine.exe".into(),
        launcher: Launcher {
            path: r"C:\AI\engine\start.cmd".into(),
            working_dir: None,
        },
        stop: Some(stop),
        allow_unmonitored_interrupt: true,
        accept_launcher_model_state: true,
        endpoint: None,
        busy: None,
        ready: None,
        startup_timeout_secs: DEFAULT_STARTUP_TIMEOUT_SECS,
        stop_timeout_secs: DEFAULT_STOP_TIMEOUT_SECS,
    }
}

fn fake_helper() -> Helper {
    Helper::new(4242, 1, std::ptr::null_mut())
}

#[test]
fn classify_separates_instances_by_file_identity() {
    let configured = r"C:\AI\engine\engine.exe";
    let identity = (7u64, 9u64);
    let candidate = |path: &str, identity: Option<(u64, u64)>| Candidate {
        process: fixture_found(100, 555, path),
        identity,
    };
    // The configured file itself is the only match.
    let one = classify(
        configured,
        Some(identity),
        &[candidate(configured, Some(identity))],
    );
    assert_eq!(one, Observation::One(fixture_found(100, 555, configured)));
    // Nothing running: absence.
    assert_eq!(
        classify(configured, Some(identity), &[]),
        Observation::Absent
    );
    // Same name in another directory, different file: ignored, not ambiguous.
    let ignored = classify(
        configured,
        Some(identity),
        &[candidate(r"D:\Other\engine.exe", Some((7, 10)))],
    );
    assert_eq!(ignored, Observation::Absent);
    // Two spellings of the same file (junction or hardlink): both count,
    // and two instances of one file are ambiguous, never a safe single stop.
    let aliased = classify(
        configured,
        Some(identity),
        &[
            candidate(configured, Some(identity)),
            candidate(r"D:\Alias\engine.exe", Some(identity)),
        ],
    );
    assert!(matches!(aliased, Observation::Ambiguous(_)));
    // Same path, replaced file: a conflict, never silently ignored.
    let replaced = classify(
        configured,
        Some(identity),
        &[candidate(configured, Some((7, 999)))],
    );
    assert!(matches!(replaced, Observation::Unknown(_)));
    // Unreadable identity at the configured path: unknown, not absence.
    let unreadable = classify(configured, Some(identity), &[candidate(configured, None)]);
    assert!(matches!(unreadable, Observation::Unknown(_)));
    // Configured file gone but one process still running from it: that
    // instance is still the engine, and still stoppable.
    let orphan = classify(configured, None, &[candidate(configured, Some((7, 9)))]);
    assert_eq!(
        orphan,
        Observation::One(fixture_found(100, 555, configured))
    );
}

#[test]
fn same_instance_requires_pid_birth_and_path() {
    let captured = fixture_found(100, 555, r"C:\AI\engine\engine.exe");
    assert!(same_instance(
        &fixture_found(100, 555, r"C:\AI\ENGINE\Engine.EXE"),
        &captured
    ));
    assert!(!same_instance(
        &fixture_found(101, 555, r"C:\AI\engine\engine.exe"),
        &captured
    ));
    assert!(!same_instance(
        &fixture_found(100, 556, r"C:\AI\engine\engine.exe"),
        &captured
    ));
    assert!(!same_instance(
        &fixture_found(100, 555, r"D:\Other\engine.exe"),
        &captured
    ));
}

#[test]
fn capture_refuses_everything_but_one_verified_instance() {
    let profile = profile_with(StopMethod::Terminate);
    let found = fixture_found(100, 555, r"C:\AI\engine\engine.exe");
    // One verified instance captures with its start details.
    let mut os = FakeOs::new();
    os.observation = Observation::One(found.clone());
    let captured = capture_target(&mut os, &profile).unwrap().unwrap();
    assert_eq!(captured.found, found);
    // Absence captures nothing and stops nothing.
    let mut os = FakeOs::new();
    assert!(capture_target(&mut os, &profile).unwrap().is_none());
    // Ambiguity refuses.
    let mut os = FakeOs::new();
    os.observation = Observation::Ambiguous(vec![
        found.clone(),
        fixture_found(101, 556, r"C:\AI\engine\engine.exe"),
    ]);
    assert!(capture_target(&mut os, &profile).is_err());
    // Unknown refuses.
    let mut os = FakeOs::new();
    os.observation = Observation::Unknown("snapshot failed".into());
    assert!(capture_target(&mut os, &profile).is_err());
    // Unreadable start details refuse the capture too.
    let mut os = FakeOs::new();
    os.observation = Observation::One(found);
    os.launch_result = Err("start details unreadable".into());
    assert!(capture_target(&mut os, &profile).is_err());
}

#[test]
fn stop_never_touches_anything_unprovable() {
    let profile = profile_with(StopMethod::Terminate);
    let found = fixture_found(100, 555, r"C:\AI\engine\engine.exe");
    let captured = Captured {
        found: found.clone(),
        launch: fixture_launch(),
    };
    // Absent: a no-op that touches nothing.
    let mut os = FakeOs::new();
    assert!(matches!(
        stop_target(&mut os, &profile, &captured).unwrap(),
        StopResult::AlreadyGone
    ));
    assert!(os.terminated.is_empty() && os.started.is_empty());
    // A changed instance (new birth on the same pid) is refused.
    let mut os = FakeOs::new();
    os.observation = Observation::One(fixture_found(100, 999, r"C:\AI\engine\engine.exe"));
    assert!(stop_target(&mut os, &profile, &captured).is_err());
    assert!(os.terminated.is_empty());
    // Ambiguous now: refused, the captured instance is left running.
    let mut os = FakeOs::new();
    os.observation = Observation::Ambiguous(vec![
        found.clone(),
        fixture_found(101, 1, r"C:\AI\engine\engine.exe"),
    ]);
    assert!(stop_target(&mut os, &profile, &captured).is_err());
    // Unknown: refused.
    let mut os = FakeOs::new();
    os.observation = Observation::Unknown("no".into());
    assert!(stop_target(&mut os, &profile, &captured).is_err());
    // Unreadable children: refused, termination not attempted.
    let mut os = FakeOs::new();
    os.observation = Observation::One(found.clone());
    os.children_result = Err("children unreadable".into());
    assert!(stop_target(&mut os, &profile, &captured).is_err());
    // Live children: refused, termination not attempted.
    let mut os = FakeOs::new();
    os.observation = Observation::One(found.clone());
    os.children_result = Ok(vec![fixture_found(200, 1, r"C:\AI\engine\worker.exe")]);
    assert!(stop_target(&mut os, &profile, &captured).is_err());
    assert!(os.terminated.is_empty());
}

#[test]
fn terminate_dispatch_only_touches_the_captured_instance() {
    let profile = profile_with(StopMethod::Terminate);
    let found = fixture_found(100, 555, r"C:\AI\engine\engine.exe");
    let launch = fixture_launch();
    let captured = Captured {
        found: found.clone(),
        launch: launch.clone(),
    };
    let mut os = FakeOs::new();
    os.observation = Observation::One(found.clone());
    assert!(matches!(
        stop_target(&mut os, &profile, &captured).unwrap(),
        StopResult::TerminateIssued
    ));
    // Exactly one termination request, carrying the sealed start details.
    assert_eq!(os.terminated.len(), 1);
    assert_eq!(os.terminated[0].0, 100);
    assert_eq!(os.terminated[0].1, Some(launch));
    // Dispatch never waits: absence is confirmed later, and only then.
    os.alive_result = Ok(true);
    assert_eq!(
        confirm_gone(&mut os, &captured).unwrap(),
        Confirmation::Running
    );
    os.alive_result = Ok(false);
    assert_eq!(
        confirm_gone(&mut os, &captured).unwrap(),
        Confirmation::Stopped
    );
}

#[test]
fn stop_command_never_falls_back_to_termination() {
    let profile = profile_with(StopMethod::Command {
        path: r"C:\AI\engine\stop.bat".into(),
        working_dir: None,
    });
    let found = fixture_found(100, 555, r"C:\AI\engine\engine.exe");
    let captured = Captured {
        found: found.clone(),
        launch: fixture_launch(),
    };
    // Dispatch starts the configured command and records it; termination
    // is never requested, whatever the command does afterwards.
    let mut os = FakeOs::new();
    os.observation = Observation::One(found.clone());
    assert!(matches!(
        stop_target(&mut os, &profile, &captured).unwrap(),
        StopResult::CommandIssued(_)
    ));
    assert_eq!(os.started.len(), 1);
    assert_eq!(os.started[0].0, r"C:\AI\engine\stop.bat");
    assert_eq!(os.started[0].1, None);
    assert!(os.terminated.is_empty());
    // A failing start never terminates either.
    let mut os = FakeOs::new();
    os.observation = Observation::One(found);
    os.start_result = Err("Windows could not start the stop command".into());
    assert!(stop_target(&mut os, &profile, &captured).is_err());
    assert!(os.terminated.is_empty());
}

#[test]
fn successful_command_dispatch_is_not_confirmation() {
    let profile = profile_with(StopMethod::Command {
        path: r"C:\AI\engine\stop.bat".into(),
        working_dir: None,
    });
    let found = fixture_found(100, 555, r"C:\AI\engine\engine.exe");
    let captured = Captured {
        found,
        launch: fixture_launch(),
    };
    let helper = fake_helper();
    // Still running: hold.
    let mut os = FakeOs::new();
    os.helper_result = Ok(HelperState::Running);
    assert_eq!(
        confirm_stop(&mut os, &profile, &captured, &helper).unwrap(),
        Confirmation::Running
    );
    // Exited 0 but the instance is still there: hold, never terminate.
    let mut os = FakeOs::new();
    os.observation = Observation::One(fixture_found(100, 555, r"C:\AI\engine\engine.exe"));
    assert!(confirm_stop(&mut os, &profile, &captured, &helper).is_err());
    // Exited 0 and the instance is gone: stopped.
    let mut os = FakeOs::new();
    os.observation = Observation::Absent;
    assert_eq!(
        confirm_stop(&mut os, &profile, &captured, &helper).unwrap(),
        Confirmation::Stopped
    );
    // Non-zero exit: hold, recovery retained.
    let mut os = FakeOs::new();
    os.helper_result = Ok(HelperState::Exited(1));
    assert!(confirm_stop(&mut os, &profile, &captured, &helper).is_err());
    // Exit status unreadable: hold.
    let mut os = FakeOs::new();
    os.helper_result = Err("exit status unavailable".into());
    assert!(confirm_stop(&mut os, &profile, &captured, &helper).is_err());
    // Unprovable evidence after exit: hold.
    let mut os = FakeOs::new();
    os.observation = Observation::Unknown("gone mid-check".into());
    assert!(confirm_stop(&mut os, &profile, &captured, &helper).is_err());
    // A different instance holding the path is not our stopped engine.
    let mut os = FakeOs::new();
    os.observation = Observation::One(fixture_found(101, 2, r"C:\AI\engine\engine.exe"));
    assert!(confirm_stop(&mut os, &profile, &captured, &helper).is_err());
}

// --- Native fixture tests --------------------------------------------------
// These spawn real stand-in processes (copies of the test binary running
// the ignored fixture_child test below). They are #[ignore]d because they
// touch the real process table; run with `cargo test -- --ignored`.

/// Fixture child: sleeps until its abort file appears or the backstop
/// expires, so tests can exercise real process identity safely.
#[test]
#[ignore = "spawns and observes a real fixture process"]
fn fixture_child() {
    let abort = std::env::var("GAMEPAUSE_FIXTURE_ABORT").expect("abort path");
    let deadline = Instant::now() + Duration::from_secs(120);
    while Instant::now() < deadline {
        if Path::new(&abort).exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// A temporary directory holding copies of the test binary as stand-in
/// engine executables, removed on drop.
struct FixtureDir(PathBuf);

impl FixtureDir {
    fn new(label: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("gamepause-boundary-{}-{label}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn engine(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::copy(std::env::current_exe().unwrap(), &path).unwrap();
        path
    }
}

impl Drop for FixtureDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn spawn_fixture(engine: &Path, abort: &Path) -> u32 {
    Command::new(engine)
        .args([
            "--ignored",
            "--exact",
            "custom_engine::tests::fixture_child",
        ])
        .env("GAMEPAUSE_FIXTURE_ABORT", abort)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
        .id()
}

/// Poll observation until exactly one instance of the fixture shows up.
fn wait_one(os: &mut WindowsEngineOs, engine: &str) -> Found {
    for _ in 0..150 {
        if let Observation::One(found) = os.observe(engine).unwrap() {
            return found;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("the fixture process never became observable");
}

fn wait_absent(os: &mut WindowsEngineOs, engine: &str) {
    for _ in 0..150 {
        if os.observe(engine).unwrap() == Observation::Absent {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("the fixture process never left the process table");
}

#[test]
#[ignore = "observes a real fixture process"]
fn native_liveness_tracks_the_exact_instance() {
    let dir = FixtureDir::new("liveness");
    let engine = dir.engine("engine-fixture-liveness.exe");
    let abort = dir.0.join("abort");
    let pid = spawn_fixture(&engine, &abort);
    let mut os = WindowsEngineOs;
    let found = wait_one(&mut os, &engine.to_string_lossy());
    assert_eq!(found.pid, pid);
    assert!(os.alive(&found).unwrap());
    // A different birth time on the same pid is not this instance.
    let mut stale = found.clone();
    stale.created_at += 1;
    assert!(!os.alive(&stale).unwrap());
    std::fs::write(&abort, "").unwrap();
    wait_absent(&mut os, &engine.to_string_lossy());
    assert!(!os.alive(&found).unwrap());
}

#[test]
#[ignore = "captures and stops real fixture processes"]
fn native_capture_stop_and_stale_refusal() {
    let dir = FixtureDir::new("capture");
    let engine = dir.engine("engine-fixture-capture.exe");
    let abort = dir.0.join("abort");
    let pid = spawn_fixture(&engine, &abort);
    let mut os = WindowsEngineOs;
    let profile = CustomProfile {
        target_exe: engine.to_string_lossy().into(),
        ..profile_with(StopMethod::Terminate)
    };
    let found = wait_one(&mut os, &engine.to_string_lossy());
    assert_eq!(found.pid, pid);
    let captured = capture_target(&mut os, &profile).unwrap().unwrap();
    assert_eq!(captured.found.pid, pid);
    // A stale capture is refused and the process is untouched.
    let mut stale = captured.clone();
    stale.found.created_at += 1;
    assert!(stop_target(&mut os, &profile, &stale).is_err());
    assert!(os.alive(&captured.found).unwrap());
    // The real stop dispatches termination of the exact instance.
    assert!(matches!(
        stop_target(&mut os, &profile, &captured).unwrap(),
        StopResult::TerminateIssued
    ));
    // Absence is confirmable with a later bounded check.
    wait_absent(&mut os, &engine.to_string_lossy());
    assert_eq!(
        confirm_gone(&mut os, &captured).unwrap(),
        Confirmation::Stopped
    );
    std::fs::write(&abort, "").unwrap();
}

#[test]
#[ignore = "observes real fixture processes"]
fn native_same_name_different_file_is_left_alone() {
    let dir_a = FixtureDir::new("untouched-a");
    let dir_b = FixtureDir::new("untouched-b");
    let engine_a = dir_a.engine("engine-fixture-untouched.exe");
    let engine_b = dir_b.engine("engine-fixture-untouched.exe");
    let abort_a = dir_a.0.join("abort");
    let abort_b = dir_b.0.join("abort");
    let pid_b = spawn_fixture(&engine_b, &abort_b);
    let pid_a = spawn_fixture(&engine_a, &abort_a);
    let mut os = WindowsEngineOs;
    // Observation of path A sees only A: same-named B is a different file.
    let found_a = wait_one(&mut os, &engine_a.to_string_lossy());
    assert_eq!(found_a.pid, pid_a);
    let profile = CustomProfile {
        target_exe: engine_a.to_string_lossy().into(),
        ..profile_with(StopMethod::Terminate)
    };
    let captured = capture_target(&mut os, &profile).unwrap().unwrap();
    assert!(matches!(
        stop_target(&mut os, &profile, &captured).unwrap(),
        StopResult::TerminateIssued
    ));
    wait_absent(&mut os, &engine_a.to_string_lossy());
    // B is untouched, still running under its own identity.
    let found_b = wait_one(&mut os, &engine_b.to_string_lossy());
    assert_eq!(found_b.pid, pid_b);
    assert!(os.alive(&found_b).unwrap());
    std::fs::write(&abort_a, "").unwrap();
    std::fs::write(&abort_b, "").unwrap();
}

#[test]
#[ignore = "observes real fixture processes"]
fn native_hardlinked_instances_are_ambiguous() {
    let dir_a = FixtureDir::new("hardlink-a");
    let dir_b = FixtureDir::new("hardlink-b");
    let engine_a = dir_a.engine("engine-fixture-hardlink.exe");
    let engine_b = dir_b.0.join("engine-fixture-hardlink.exe");
    std::fs::hard_link(&engine_a, &engine_b).unwrap();
    let abort_a = dir_a.0.join("abort");
    let abort_b = dir_b.0.join("abort");
    let pid_a = spawn_fixture(&engine_a, &abort_a);
    let pid_b = spawn_fixture(&engine_b, &abort_b);
    let mut os = WindowsEngineOs;
    // Two processes, one file: ambiguity, never a capture.
    let deadline = Instant::now() + Duration::from_secs(15);
    let observation = loop {
        let observation = os.observe(&engine_a.to_string_lossy()).unwrap();
        if matches!(observation, Observation::Ambiguous(_)) {
            break observation;
        }
        assert!(
            Instant::now() < deadline,
            "both hardlinked instances never became observable"
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    let Observation::Ambiguous(instances) = observation else {
        unreachable!("the loop only breaks on Ambiguous")
    };
    assert_eq!(instances.len(), 2);
    // Stop refuses even with a manually captured instance of one of them.
    let profile = CustomProfile {
        target_exe: engine_a.to_string_lossy().into(),
        ..profile_with(StopMethod::Terminate)
    };
    let captured = Captured {
        found: instances
            .iter()
            .find(|found| found.pid == pid_a)
            .unwrap()
            .clone(),
        launch: fixture_launch(),
    };
    assert!(stop_target(&mut os, &profile, &captured).is_err());
    // Both processes are untouched.
    let found_b = instances.iter().find(|found| found.pid == pid_b).unwrap();
    assert!(os.alive(&captured.found).unwrap());
    assert!(os.alive(found_b).unwrap());
    std::fs::write(&abort_a, "").unwrap();
    std::fs::write(&abort_b, "").unwrap();
}
