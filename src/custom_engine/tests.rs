//! Profile validation and preset tests. Pure data only: nothing here touches
//! the filesystem, network or DPAPI.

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
