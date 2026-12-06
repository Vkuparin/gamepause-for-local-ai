//! Profile validation, preset and process-boundary tests. The mock
//! boundary tests are pure: nothing here touches the filesystem, network or
//! DPAPI. The launcher replay tests are split the same way: pure
//! construction and validation tests run everywhere, while the fixture
//! tests spawn real stand-in processes or touch real files and are
//! #[ignore]d; run them explicitly with `cargo test -- --ignored`.
//! The HTTP probe tests bind ephemeral localhost fixtures and use DPAPI
//! sealing; they run in the normal suite and never touch default services.

use super::config::{
    BusyProbe, CustomProfile, DEFAULT_STARTUP_TIMEOUT_SECS, DEFAULT_STOP_TIMEOUT_SECS, Endpoint,
    Launcher, Preset, ProbeValue, ReadyProbe, StopMethod,
};
use super::launch::{
    LaunchReceipt, LauncherKind, LauncherPlan, build_command, capture_evidence, check_path,
    check_working_dir, default_working_dir, launcher_kind, verify_evidence,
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

// --- Launcher replay (ticket 03) ------------------------------------------
// Pure construction and validation tests. Expected command shapes are
// asserted here exactly; real files and processes prove behaviour in the
// fixture tests at the bottom.

#[test]
fn launcher_kind_follows_the_extension() {
    assert_eq!(
        launcher_kind(r"C:\AI\engine.exe").unwrap(),
        LauncherKind::Executable
    );
    assert_eq!(
        launcher_kind(r"C:\AI\start.BAT").unwrap(),
        LauncherKind::Batch
    );
    assert_eq!(
        launcher_kind(r"C:\AI\start.cmd").unwrap(),
        LauncherKind::CommandScript
    );
    assert_eq!(
        launcher_kind(r"C:\AI\start.PS1").unwrap(),
        LauncherKind::PowerShellScript
    );
    for bad in [
        "",
        r"C:\AI\engine",
        r"C:\AI\engine.sh",
        r"C:\AI\engine.vbs",
        r"C:\AI\engine.",
        "no_extension_here",
    ] {
        assert!(launcher_kind(bad).is_err(), "{bad:?} must be refused");
    }
    // Only interpreter kinds get the stricter path rules.
    assert!(!LauncherKind::Executable.is_script());
    assert!(LauncherKind::Batch.is_script());
    assert!(LauncherKind::CommandScript.is_script());
    assert!(LauncherKind::PowerShellScript.is_script());
}

#[test]
fn script_paths_reject_shell_metacharacters() {
    // cmd.exe and PowerShell would interpret these inside a script path;
    // GamePause refuses rather than promises arbitrary escaping.
    for ch in ['%', '!', '^', '&', '|', '<', '>'] {
        let path = format!(r"C:\AI\{ch}dir\start.bat");
        assert!(
            check_path(&path, true).is_err(),
            "{ch:?} must be refused in script paths"
        );
    }
    // Quotes, line breaks and NULs break every code path, executables too.
    for ch in ['"', '\r', '\n', '\0'] {
        let bat = format!(r"C:\AI\{ch}dir\start.bat");
        let exe = format!(r"C:\AI\{ch}dir\engine.exe");
        assert!(check_path(&bat, true).is_err());
        assert!(check_path(&exe, false).is_err());
    }
    // Spaces, parentheses and Unicode are fine everywhere.
    check_path(r"C:\AI stuff\élny\start script (v2).bat", true).unwrap();
    check_path(r"C:\AI stuff\élny\engine.exe", false).unwrap();
}

#[test]
fn launcher_paths_must_be_absolute_and_local() {
    for script in [true, false] {
        // Relative and drive-relative references are refused.
        assert!(check_path(r"relative\start.bat", script).is_err());
        assert!(check_path(r"C:engine.exe", script).is_err());
        // Device and UNC paths are refused.
        assert!(check_path(r"\\server\share\start.bat", script).is_err());
        assert!(check_path(r"\\?\C:\AI\start.bat", script).is_err());
        // The empty path is refused.
        assert!(check_path("", script).is_err());
    }
}

#[test]
fn build_command_shapes_are_exact() {
    // Direct executable: explicit application, quoted argv[0], no shell.
    let exe = LauncherPlan {
        kind: LauncherKind::Executable,
        launcher: r"C:\AI\engine\engine.exe".into(),
        working_dir: r"C:\AI\engine".into(),
        interpreter: None,
    };
    let (application, command) = build_command(&exe).unwrap();
    assert_eq!(application, Path::new(r"C:\AI\engine\engine.exe"));
    assert_eq!(command, r#""C:\AI\engine\engine.exe""#);

    // Batch and cmd: the system cmd.exe with /D /V:OFF /S /C and the
    // doubled-quoted absolute script path. The shape is exact by
    // construction; nothing here is logged or sealed.
    let bat = LauncherPlan {
        kind: LauncherKind::Batch,
        launcher: r"C:\AI\engine\start.bat".into(),
        working_dir: r"C:\AI\engine".into(),
        interpreter: Some(r"C:\Windows\System32\cmd.exe".into()),
    };
    let (application, command) = build_command(&bat).unwrap();
    assert_eq!(application, Path::new(r"C:\Windows\System32\cmd.exe"));
    assert_eq!(
        command,
        r#""C:\Windows\System32\cmd.exe" /D /V:OFF /S /C ""C:\AI\engine\start.bat"""#
    );

    // PowerShell: trusted system location, -NoProfile -File, quoted path.
    // No execution-policy override ever appears.
    let ps1 = LauncherPlan {
        kind: LauncherKind::PowerShellScript,
        launcher: r"C:\AI\engine\start.ps1".into(),
        working_dir: r"C:\AI\engine".into(),
        interpreter: Some(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe".into()),
    };
    let (application, command) = build_command(&ps1).unwrap();
    assert_eq!(
        application,
        Path::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe")
    );
    assert_eq!(
        command,
        r#""C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -File "C:\AI\engine\start.ps1""#
    );
}

#[test]
fn build_command_strips_the_verbatim_prefix_from_the_command_line() {
    // resolve_plan canonicalizes, and std::fs::canonicalize returns Windows
    // paths with a `\\?\` extended-length prefix. cmd.exe and PowerShell
    // cannot parse that prefix and refuse the script, so build_command hands
    // them the ordinary spelling. The same plan built with and without the
    // prefix must therefore produce the same command line.
    let bat_verbatim = LauncherPlan {
        kind: LauncherKind::Batch,
        launcher: r"\\?\C:\AI\engine\start.bat".into(),
        working_dir: r"\\?\C:\AI\engine".into(),
        interpreter: Some(r"C:\Windows\System32\cmd.exe".into()),
    };
    let bat_plain = LauncherPlan {
        kind: LauncherKind::Batch,
        launcher: r"C:\AI\engine\start.bat".into(),
        working_dir: r"C:\AI\engine".into(),
        interpreter: Some(r"C:\Windows\System32\cmd.exe".into()),
    };
    let (_, verbatim_cmd) = build_command(&bat_verbatim).unwrap();
    let (_, plain_cmd) = build_command(&bat_plain).unwrap();
    assert_eq!(verbatim_cmd, plain_cmd);
    assert!(!verbatim_cmd.contains(r"\\?\"));

    // The direct executable keeps its canonical application path (which
    // CreateProcessW understands); only the quoted argv[0] is normalized.
    let exe_verbatim = LauncherPlan {
        kind: LauncherKind::Executable,
        launcher: r"\\?\C:\AI\engine\engine.exe".into(),
        working_dir: r"\\?\C:\AI\engine".into(),
        interpreter: None,
    };
    let exe_plain = LauncherPlan {
        kind: LauncherKind::Executable,
        launcher: r"C:\AI\engine\engine.exe".into(),
        working_dir: r"C:\AI\engine".into(),
        interpreter: None,
    };
    let (exe_app, exe_cmd) = build_command(&exe_verbatim).unwrap();
    let (_, exe_plain_cmd) = build_command(&exe_plain).unwrap();
    assert_eq!(exe_app, Path::new(r"\\?\C:\AI\engine\engine.exe"));
    assert_eq!(exe_cmd, exe_plain_cmd);
    assert!(!exe_cmd.contains(r"\\?\"));
}

#[test]
fn script_launches_require_a_resolved_interpreter() {
    // A script kind without its resolved system interpreter is refused,
    // never silently run through a PATH search or an implicit shell.
    let bat = LauncherPlan {
        kind: LauncherKind::Batch,
        launcher: r"C:\AI\engine\start.bat".into(),
        working_dir: r"C:\AI\engine".into(),
        interpreter: None,
    };
    assert!(build_command(&bat).is_err());
    let ps1 = LauncherPlan {
        kind: LauncherKind::PowerShellScript,
        launcher: r"C:\AI\engine\start.ps1".into(),
        working_dir: r"C:\AI\engine".into(),
        interpreter: None,
    };
    assert!(build_command(&ps1).is_err());
}

#[test]
fn the_launcher_schema_has_no_arguments_field() {
    // v1 replays launchers without arguments; an arguments field would be
    // a schema the code cannot honour, so serde refuses it outright.
    for json in [
        r#"{"path": "C:\\AI\\start.bat", "args": ["--fast"]}"#,
        r#"{"path": "C:\\AI\\start.bat", "argument": "--fast"}"#,
    ] {
        assert!(
            serde_json::from_str::<Launcher>(json).is_err(),
            "an arguments field must be refused: {json}"
        );
    }
    serde_json::from_str::<Launcher>(r#"{"path": "C:\\AI\\start.bat"}"#).unwrap();
}

#[test]
fn the_receipt_carries_identity_only() {
    let receipt = LaunchReceipt {
        pid: 4242,
        created_at: 1,
        image: r"C:\AI\engine\engine.exe".into(),
    };
    let debug = format!("{receipt:?}");
    assert!(debug.contains("engine.exe"));
    // No command text, arguments or environment can appear: the struct
    // simply does not carry them.
    assert!(!debug.contains("--"));
}

#[test]
fn launcher_dispatch_is_recorded_and_receipted() {
    // The seam contract: dispatch records the exact plan and returns a
    // receipt proving creation only. A failing dispatch is an error, never
    // a silent success.
    let plan = LauncherPlan {
        kind: LauncherKind::Executable,
        launcher: r"C:\AI\engine\engine.exe".into(),
        working_dir: r"C:\AI\engine".into(),
        interpreter: None,
    };
    let mut os = FakeOs::new();
    let (helper, receipt) = os.start_launcher(&plan).unwrap();
    assert_eq!(receipt.pid, helper.pid());
    assert_eq!(receipt.image, plan.launcher);
    assert_eq!(os.launched.len(), 1);
    assert_eq!(os.launched[0], plan);
    let mut os = FakeOs::new();
    os.launch_engine_result = Err("Windows could not start the launcher".into());
    assert!(os.start_launcher(&plan).is_err());
}

// --- Process boundary ------------------------------------------------------

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::native::{WindowsEngineOs, resolve_plan};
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
    launched: Vec<LauncherPlan>,
    launch_engine_result: Result<(), String>,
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
            launched: Vec::new(),
            launch_engine_result: Ok(()),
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
    fn start_launcher(&mut self, plan: &LauncherPlan) -> anyhow::Result<(Helper, LaunchReceipt)> {
        self.launched.push(plan.clone());
        self.launch_engine_result
            .clone()
            .map_err(anyhow::Error::msg)?;
        Ok((
            Helper::new(4343, 2, std::ptr::null_mut()),
            LaunchReceipt {
                pid: 4343,
                created_at: 2,
                image: plan.launcher.clone(),
            },
        ))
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

/// A temporary directory for fixture artifacts, removed on drop. The
/// process-boundary fixtures copy the test binary into it as stand-in
/// engines; the launcher fixtures compile their own tiny engine there.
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

// --- Launcher replay fixtures (ticket 03) ----------------------------------
// These start real stand-in processes and touch real files. The stand-in
// engine is compiled with the repo's own rustc: it records its working
// directory and the GP_FIXTURE_SENTINEL environment variable, then exits.
// Wrapper scripts prove the resolved command lines actually run, and the
// receipt proves creation only - never readiness.

/// Compile a tiny stand-in engine that records its working directory and
/// the GP_FIXTURE_SENTINEL environment variable into `record`, then exits.
fn compile_fixture_engine(fixture: &FixtureDir, name: &str, record: &Path) -> PathBuf {
    let source = fixture.0.join("fixture-engine.rs");
    std::fs::write(
        &source,
        format!(
            "fn main() {{\n\
             \x20   let dir = std::path::Path::new({record:?});\n\
             \x20   let _ = std::fs::create_dir_all(dir);\n\
             \x20   let sentinel = std::env::var(\"GP_FIXTURE_SENTINEL\").unwrap_or_else(|_| \"unset\".into());\n\
             \x20   let cwd = std::env::current_dir().unwrap_or_default();\n\
             \x20   let _ = std::fs::write(dir.join(\"cwd.txt\"), cwd.to_string_lossy().as_bytes());\n\
             \x20   let _ = std::fs::write(dir.join(\"sentinel.txt\"), sentinel.as_bytes());\n\
             }}\n"
        ),
    )
    .unwrap();
    let exe = fixture.0.join(name);
    let output = Command::new("rustc")
        .args([
            "--edition",
            "2021",
            source.to_str().unwrap(),
            "-o",
            exe.to_str().unwrap(),
        ])
        .stdin(Stdio::null())
        .output()
        .expect("rustc could not be started; the Rust toolchain is required");
    assert!(
        output.status.success(),
        "the fixture engine could not be compiled: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    exe
}

/// Poll for the fixture engine's record. The engine writes the working
/// directory first and the sentinel second, so a readable sentinel proves
/// both records are complete.
fn wait_record(record: &Path) -> (String, String) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let (Ok(sentinel), Ok(cwd)) = (
            std::fs::read_to_string(record.join("sentinel.txt")),
            std::fs::read_to_string(record.join("cwd.txt")),
        ) {
            return (cwd, sentinel);
        }
        assert!(
            Instant::now() < deadline,
            "the fixture engine never recorded its launch"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Poll until the started helper leaves the running state, bounded; a
/// dispatch that never settles is a test failure, not a hang.
fn wait_helper_exit(os: &mut WindowsEngineOs, helper: &Helper) -> HelperState {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let state = os.helper_exited(helper).unwrap();
        if !matches!(state, HelperState::Running) {
            return state;
        }
        assert!(Instant::now() < deadline, "the helper process never exited");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Canonical spelling for case- and spelling-insensitive comparison.
fn canonical_of(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

#[test]
#[ignore = "starts real launcher processes"]
fn native_launch_direct_executable_records_cwd_and_receipt() {
    let dir = FixtureDir::new("launch exe (quoted argv)");
    let record = dir.0.join("record");
    let engine = compile_fixture_engine(&dir, "engine.exe", &record);
    let plan = resolve_plan(engine.to_str().unwrap(), None).unwrap();
    assert_eq!(plan.kind, LauncherKind::Executable);
    assert!(plan.interpreter.is_none());
    // The default working directory is the launcher's own parent, never
    // GamePause's install folder.
    assert_eq!(canonical_of(&plan.working_dir), canonical_of(&dir.0));
    let mut os = WindowsEngineOs;
    let (helper, receipt) = os.start_launcher(&plan).unwrap();
    // The receipt proves creation with identity only.
    assert_eq!(receipt.pid, helper.pid());
    assert_eq!(receipt.image, plan.launcher);
    let (cwd, sentinel) = wait_record(&record);
    assert_eq!(
        canonical_of(Path::new(&cwd)),
        canonical_of(&plan.working_dir)
    );
    // The engine inherited the test's environment: no sentinel was set
    // anywhere, and a direct launch claims nothing about readiness.
    assert_eq!(sentinel, "unset");
    assert_eq!(wait_helper_exit(&mut os, &helper), HelperState::Exited(0));
}

#[test]
#[ignore = "starts real launcher processes"]
fn native_launch_batch_and_cmd_wrappers() {
    // Paths with spaces and parentheses: the quoting must survive cmd.
    for (label, ext, kind) in [
        ("launch bat (spaces)", "bat", LauncherKind::Batch),
        ("launch cmd (parens)", "cmd", LauncherKind::CommandScript),
    ] {
        let dir = FixtureDir::new(label);
        let record = dir.0.join("record");
        let engine = compile_fixture_engine(&dir, "engine.exe", &record);
        let script = dir.0.join(format!("start.{ext}"));
        std::fs::write(
            &script,
            format!(
                "@echo off\r\nset GP_FIXTURE_SENTINEL=from-wrapper\r\n\"{}\"\r\n",
                engine.display()
            ),
        )
        .unwrap();
        let plan = resolve_plan(script.to_str().unwrap(), None).unwrap();
        assert_eq!(plan.kind, kind);
        // The interpreter is the system cmd.exe, never a PATH search.
        let cmd = plan
            .interpreter
            .as_deref()
            .expect("the script plan resolves an interpreter");
        assert_eq!(
            cmd.file_name()
                .unwrap()
                .to_string_lossy()
                .to_ascii_lowercase(),
            "cmd.exe"
        );
        assert!(cmd.is_file());
        let mut os = WindowsEngineOs;
        let (helper, receipt) = os.start_launcher(&plan).unwrap();
        assert_eq!(receipt.pid, helper.pid());
        assert_eq!(receipt.image, plan.launcher);
        // The wrapper really ran: the engine started from it, inherited
        // its environment and the plan's working directory.
        let (cwd, sentinel) = wait_record(&record);
        assert_eq!(sentinel, "from-wrapper");
        assert_eq!(
            canonical_of(Path::new(&cwd)),
            canonical_of(&plan.working_dir)
        );
        // The wrapper exits cleanly once its child does.
        assert_eq!(wait_helper_exit(&mut os, &helper), HelperState::Exited(0));
    }
}

#[test]
#[ignore = "starts real launcher processes"]
fn native_launch_powershell_respects_policy_or_skips() {
    let dir = FixtureDir::new("launch ps1 (policy)");
    let record = dir.0.join("record");
    let engine = compile_fixture_engine(&dir, "engine.exe", &record);
    let script = dir.0.join("start.ps1");
    std::fs::write(
        &script,
        format!(
            "$env:GP_FIXTURE_SENTINEL = 'from-wrapper'\r\n& '{}'\r\n",
            engine.display()
        ),
    )
    .unwrap();
    // Resolve first: this also resolves the trusted system PowerShell.
    let plan = match resolve_plan(script.to_str().unwrap(), None) {
        Ok(plan) => plan,
        Err(error) => {
            eprintln!("powershell fixture skipped: {error}");
            return;
        }
    };
    assert_eq!(plan.kind, LauncherKind::PowerShellScript);
    let powershell = plan
        .interpreter
        .as_deref()
        .expect("the script plan resolves an interpreter");
    // Probe the effective execution policy read-only. GamePause never
    // overrides it: a policy that blocks unsigned scripts skips the
    // fixture instead of being bypassed.
    let policy = Command::new(powershell)
        .args(["-NoProfile", "-Command", "(Get-ExecutionPolicy).ToString()"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .trim()
                .to_ascii_lowercase()
        });
    let policy = match policy {
        Some(policy) => policy,
        None => {
            eprintln!("powershell fixture skipped: the policy could not be probed; not bypassed");
            return;
        }
    };
    if !matches!(policy.as_str(), "remotesigned" | "unrestricted" | "bypass") {
        eprintln!(
            "powershell fixture skipped: execution policy {policy} blocks unsigned \
             -File scripts; not bypassed"
        );
        return;
    }
    let mut os = WindowsEngineOs;
    let (helper, receipt) = os.start_launcher(&plan).unwrap();
    assert_eq!(receipt.pid, helper.pid());
    assert_eq!(receipt.image, plan.launcher);
    let (cwd, sentinel) = wait_record(&record);
    assert_eq!(sentinel, "from-wrapper");
    assert_eq!(
        canonical_of(Path::new(&cwd)),
        canonical_of(&plan.working_dir)
    );
    assert_eq!(wait_helper_exit(&mut os, &helper), HelperState::Exited(0));
}

#[test]
#[ignore = "resolves launcher paths against the real filesystem"]
fn native_launch_missing_file_refuses() {
    let dir = FixtureDir::new("launch missing");
    let record = dir.0.join("record");
    let missing = dir.0.join("gone.bat");
    let error = resolve_plan(missing.to_str().unwrap(), None).unwrap_err();
    assert!(
        error.to_string().contains("does not exist"),
        "unexpected error: {error}"
    );
    // Nothing ran: no record was written.
    assert!(!record.exists());
}

#[test]
#[ignore = "starts real launcher processes"]
fn native_launch_wrapper_error_does_not_hide_child() {
    let dir = FixtureDir::new("launch wrapper error");
    let record = dir.0.join("record");
    let engine = compile_fixture_engine(&dir, "engine.exe", &record);
    let script = dir.0.join("start.bat");
    std::fs::write(
        &script,
        format!(
            "@echo off\r\nset GP_FIXTURE_SENTINEL=from-wrapper\r\n\"{}\"\r\nexit /b 3\r\n",
            engine.display()
        ),
    )
    .unwrap();
    let plan = resolve_plan(script.to_str().unwrap(), None).unwrap();
    let mut os = WindowsEngineOs;
    let (helper, _receipt) = os.start_launcher(&plan).unwrap();
    // The child still ran and recorded, even though the wrapper exited
    // with an error: a failed wrapper is not proof that no child started.
    let (_cwd, sentinel) = wait_record(&record);
    assert_eq!(sentinel, "from-wrapper");
    assert_eq!(wait_helper_exit(&mut os, &helper), HelperState::Exited(3));
}

#[test]
#[ignore = "starts real launcher processes"]
fn native_launch_stubborn_wrapper_stays_running() {
    let dir = FixtureDir::new("launch stubborn wrapper");
    let record = dir.0.join("record");
    let engine = compile_fixture_engine(&dir, "engine.exe", &record);
    let script = dir.0.join("start.bat");
    // ping holds the wrapper for ~2 seconds; right after dispatch the
    // helper must still be observably running, and no second launch is
    // ever issued for a known still-running wrapper.
    std::fs::write(
        &script,
        format!(
            "@echo off\r\nping -n 3 127.0.0.1 >nul\r\nset GP_FIXTURE_SENTINEL=from-wrapper\r\n\"{}\"\r\n",
            engine.display()
        ),
    )
    .unwrap();
    let plan = resolve_plan(script.to_str().unwrap(), None).unwrap();
    let mut os = WindowsEngineOs;
    let (helper, _receipt) = os.start_launcher(&plan).unwrap();
    assert_eq!(
        os.helper_exited(&helper).unwrap(),
        HelperState::Running,
        "a known still-running wrapper must stay observable"
    );
    // The child still starts from the wrapper once it gets there.
    let (_cwd, sentinel) = wait_record(&record);
    assert_eq!(sentinel, "from-wrapper");
    assert_eq!(wait_helper_exit(&mut os, &helper), HelperState::Exited(0));
}

#[test]
#[ignore = "starts real launcher processes"]
fn native_stop_command_runs_resolved_script() {
    let dir = FixtureDir::new("stop script");
    let marker = dir.0.join("stop-ran.txt");
    let script = dir.0.join("stop.bat");
    std::fs::write(
        &script,
        format!("@echo off\r\necho done > \"{}\"\r\n", marker.display()),
    )
    .unwrap();
    let mut os = WindowsEngineOs;
    let helper = os
        .start_stop_command(script.to_str().unwrap(), None)
        .unwrap();
    // The stop command is a launcher too: the .bat runs through the
    // resolved system cmd.exe, windowless. The marker proves it ran.
    let deadline = Instant::now() + Duration::from_secs(30);
    while !marker.exists() {
        assert!(Instant::now() < deadline, "the stop script never ran");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(std::fs::read_to_string(&marker).unwrap().trim(), "done");
    assert_eq!(wait_helper_exit(&mut os, &helper), HelperState::Exited(0));
}

#[test]
#[ignore = "touches the filesystem"]
fn native_evidence_capture_detects_edits() {
    let dir = FixtureDir::new("evidence");
    let script = dir.0.join("start.bat");
    std::fs::write(&script, "@echo off\r\necho first\r\n").unwrap();
    let plan = LauncherPlan {
        kind: LauncherKind::Batch,
        launcher: canonical_of(&script),
        working_dir: canonical_of(&dir.0),
        interpreter: None,
    };
    let evidence = capture_evidence(&plan).unwrap();
    // Read-only capture: the script is untouched afterwards.
    assert_eq!(
        std::fs::read_to_string(&script).unwrap(),
        "@echo off\r\necho first\r\n"
    );
    verify_evidence(&evidence, &plan).unwrap();
    // An intentional edit while recovery is pending must refuse replay.
    std::fs::write(&script, "@echo off\r\necho edited\r\n").unwrap();
    assert!(verify_evidence(&evidence, &plan).is_err());
    // A replacement file is refused too, even at the same path.
    std::fs::remove_file(&script).unwrap();
    std::fs::write(&script, "@echo off\r\necho third\r\n").unwrap();
    assert!(verify_evidence(&evidence, &plan).is_err());
    // Executables are fingerprinted by identity and metadata only: no
    // content read, but the same file identity.
    let exe_plan = LauncherPlan {
        kind: LauncherKind::Executable,
        ..plan.clone()
    };
    let exe_evidence = capture_evidence(&exe_plan).unwrap();
    assert!(exe_evidence.fingerprint.content.is_none());
    // Identity is kind-independent: a fresh capture of the same current
    // file - still spelled as a batch script here - fingerprints to the
    // same identity and size; the executable only skips the content read.
    let current = capture_evidence(&plan).unwrap();
    assert_eq!(
        exe_evidence.fingerprint.identity,
        current.fingerprint.identity
    );
    assert_eq!(exe_evidence.fingerprint.size, current.fingerprint.size);
}

#[test]
#[ignore = "touches the filesystem"]
fn native_working_dir_rules() {
    let dir = FixtureDir::new("workdir");
    // An existing absolute local directory passes.
    check_working_dir(dir.0.to_str().unwrap()).unwrap();
    // A missing directory is refused.
    assert!(check_working_dir(dir.0.join("gone").to_str().unwrap()).is_err());
    // Relative and UNC references never do.
    assert!(check_working_dir(r"relative\dir").is_err());
    assert!(check_working_dir(r"\\server\share\dir").is_err());
    // The default working directory is the launcher's own parent, never
    // GamePause's install folder; a path without a parent is refused.
    assert_eq!(
        default_working_dir(Path::new(r"C:\AI\sub\run.bat")).unwrap(),
        PathBuf::from(r"C:\AI\sub")
    );
    assert!(default_working_dir(Path::new("C:\\")).is_err());
}

// ======================= HTTP probe tests =======================
//
// These bind ephemeral localhost fixtures and use DPAPI sealing; they run
// in the normal suite. Nothing here touches default services, real URLs or
// listeners the fixtures do not own.

use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use super::probe::{
    BusyObservation, MAX_PROBE_DEADLINE, MAX_PROBE_RESPONSE_BYTES, PROBE_DEADLINE, Probe,
    ProbeCategory, ProbeKind, ReadyObservation,
};
use crate::process_session::seal_value;

/// One scripted server response.
struct Scripted {
    status: u16,
    body: Vec<u8>,
    location: Option<String>,
    /// Delay before writing anything (deadline tests).
    stall: Duration,
}

impl Scripted {
    fn new(status: u16, body: Vec<u8>) -> Scripted {
        Scripted {
            status,
            body,
            location: None,
            stall: Duration::ZERO,
        }
    }
    fn json(status: u16, value: serde_json::Value) -> Scripted {
        Scripted::new(status, serde_json::to_vec(&value).unwrap())
    }
    fn redirect(status: u16, location: &str) -> Scripted {
        Scripted {
            status,
            body: Vec::new(),
            location: Some(location.into()),
            stall: Duration::ZERO,
        }
    }
    fn stalling(status: u16, stall: Duration) -> Scripted {
        Scripted {
            status,
            body: b"{}".to_vec(),
            location: None,
            stall,
        }
    }
}

/// One request as the fixture saw it: path and Authorization header only.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RecordedRequest {
    path: String,
    authorization: Option<String>,
}

/// A localhost stand-in that records every request it receives and serves
/// scripted responses. After the script runs out it keeps accepting for a
/// short grace window and records anything else, so an accidental redirect
/// follow or duplicate request is caught instead of silently refused.
/// Binds an ephemeral port only. Windows accepted sockets inherit the
/// listener's non-blocking mode, so every accepted stream is set back to
/// blocking, exactly like `ollama_session::tests::http_server`.
struct Recorder {
    endpoint: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Recorder {
    fn start(script: Vec<Scripted>) -> Recorder {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let endpoint = format!(
            "127.0.0.1:{}",
            listener.local_addr().expect("address").port()
        );
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let requests: Arc<Mutex<Vec<RecordedRequest>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let handle = std::thread::spawn(move || {
            let started = Instant::now();
            let mut script = script.into_iter().peekable();
            let mut last = started;
            loop {
                // Safety valve: the thread never outlives the test.
                if started.elapsed() > Duration::from_secs(10) {
                    break;
                }
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        last = Instant::now();
                        stream.set_nonblocking(false).expect("blocking stream");
                        stream
                            .set_read_timeout(Some(Duration::from_secs(2)))
                            .expect("read timeout");
                        stream
                            .set_write_timeout(Some(Duration::from_secs(2)))
                            .expect("write timeout");
                        if let Some(request) = read_request(&mut stream) {
                            recorded.lock().expect("request lock").push(request);
                        }
                        let response = script.next().unwrap_or(Scripted::new(500, b"{}".to_vec()));
                        write_response(&mut stream, &response);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        // Exit shortly after the script ran out so a stray
                        // extra request is recorded instead of refused.
                        if script.peek().is_none() && last.elapsed() > Duration::from_millis(250) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Recorder {
            endpoint,
            requests,
            handle: Some(handle),
        }
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().expect("request lock").clone()
    }

    fn join(self) {
        if let Some(handle) = self.handle {
            let _ = handle.join();
        }
    }
}

/// Read one request head and record its path and Authorization header.
/// A probe GET has no body; the head ends at the empty line.
fn read_request(stream: &mut TcpStream) -> Option<RecordedRequest> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while head.len() < 8192 {
        if stream.read_exact(&mut byte).is_err() {
            return None;
        }
        head.push(byte[0]);
        if head.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let head = String::from_utf8_lossy(&head);
    let mut lines = head.lines();
    let request_line = lines.next()?;
    let path = request_line.split_whitespace().nth(1)?.to_string();
    let authorization = lines.find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("authorization")
            .then(|| value.trim().to_string())
    });
    Some(RecordedRequest {
        path,
        authorization,
    })
}

/// Write one scripted response. Write errors are ignored: the client may
/// have hung up (cap or deadline tests), and the recorder must keep
/// looping regardless.
fn write_response(stream: &mut TcpStream, response: &Scripted) {
    if !response.stall.is_zero() {
        std::thread::sleep(response.stall);
    }
    let reason = match response.status {
        200 => "OK",
        302 => "Found",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    };
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        response.status,
        reason,
        response.body.len()
    );
    if let Some(location) = &response.location {
        head.push_str(&format!("Location: {location}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&response.body);
    let _ = stream.flush();
}

/// A minimal [`EngineOs`] for probe tests: only listener ownership is
/// simulated; every other method would mean the probe strayed outside its
/// read-only observation scope.
struct ProbeOs {
    owners: std::result::Result<Vec<u32>, ()>,
    queried: Vec<u16>,
}

impl ProbeOs {
    /// The tracked process (pid 4242) is the only listener on the port.
    fn tracked() -> ProbeOs {
        ProbeOs {
            owners: Ok(vec![4242]),
            queried: Vec::new(),
        }
    }
}

impl EngineOs for ProbeOs {
    fn observe(&mut self, _path: &str) -> anyhow::Result<Observation> {
        unimplemented!("a probe never observes processes");
    }
    fn launch_details(&mut self, _found: &Found) -> anyhow::Result<Launch> {
        unimplemented!("a probe never reads launch details");
    }
    fn children(&mut self, _pid: u32) -> anyhow::Result<Vec<Found>> {
        unimplemented!("a probe never walks children");
    }
    fn alive(&mut self, _found: &Found) -> anyhow::Result<bool> {
        unimplemented!("a probe never checks liveness");
    }
    fn terminate(&mut self, _found: &Found, _expected: Option<&Launch>) -> anyhow::Result<()> {
        unimplemented!("a probe never terminates");
    }
    fn start_stop_command(
        &mut self,
        _path: &str,
        _working_dir: Option<&str>,
    ) -> anyhow::Result<Helper> {
        unimplemented!("a probe never starts stop commands");
    }
    fn start_launcher(&mut self, _plan: &LauncherPlan) -> anyhow::Result<(Helper, LaunchReceipt)> {
        unimplemented!("a probe never starts launchers");
    }
    fn helper_exited(&mut self, _helper: &Helper) -> anyhow::Result<HelperState> {
        unimplemented!("a probe never checks helpers");
    }
    fn listener_owners(&mut self, port: u16) -> anyhow::Result<Vec<u32>> {
        self.queried.push(port);
        self.owners
            .clone()
            .map_err(|_| anyhow::anyhow!("listener query failed"))
    }
}

/// A profile pointing at `endpoint`, with the given busy/ready probes.
fn probe_profile(
    endpoint: &str,
    busy: Option<BusyProbe>,
    ready: Option<ReadyProbe>,
) -> CustomProfile {
    let mut profile = valid_profile();
    profile.endpoint = Some(Endpoint {
        address: endpoint.into(),
        sealed_bearer: None,
    });
    profile.busy = busy;
    profile.ready = ready;
    profile
}

fn busy_all_zero(path: &str, fields: Vec<Vec<&str>>) -> BusyProbe {
    BusyProbe::JsonAllZero {
        path: path.into(),
        fields: fields
            .into_iter()
            .map(|field| field.into_iter().map(Into::into).collect())
            .collect(),
    }
}

#[test]
fn probe_absent_probes_report_unmonitored_and_process_only() {
    // No endpoint traffic at all: the helper short-circuits before any
    // request, so a stale 127.0.0.1:8080 is fine here.
    let profile = probe_profile("127.0.0.1:8080", None, None);
    let probe = Probe::new(&profile).unwrap();
    let mut os = ProbeOs::tracked();
    let busy = probe.busy(&profile, &mut os, 4242);
    assert_eq!(busy.observation, BusyObservation::Unmonitored);
    assert_eq!(busy.diagnostic.kind, ProbeKind::Busy);
    assert_eq!(busy.diagnostic.category, None);
    let ready = probe.ready(&profile, &mut os, 4242);
    assert_eq!(ready.observation, ReadyObservation::ProcessOnly);
    assert_eq!(ready.diagnostic.kind, ProbeKind::Ready);
}

#[test]
fn configured_probe_failure_is_never_unmonitored_or_idle() {
    let recorder = Recorder::start(vec![Scripted::new(503, b"{}".to_vec())]);
    let profile = probe_profile(
        &recorder.endpoint,
        Some(busy_all_zero("/v1/requests", vec![vec!["running"]])),
        None,
    );
    let probe = Probe::new(&profile).unwrap();
    let mut os = ProbeOs::tracked();
    let busy = probe.busy(&profile, &mut os, 4242);
    assert_eq!(
        busy.observation,
        BusyObservation::Unknown(ProbeCategory::HttpStatus)
    );
    assert_eq!(busy.diagnostic.category, Some(ProbeCategory::HttpStatus));
    assert_eq!(busy.diagnostic.http_status, Some(503));
    // A listener mismatch must not become unmonitored permission either.
    let mut wrong_os = ProbeOs {
        owners: Ok(vec![999]),
        queried: Vec::new(),
    };
    let busy = probe.busy(&profile, &mut wrong_os, 4242);
    assert_eq!(
        busy.observation,
        BusyObservation::Unknown(ProbeCategory::ListenerMismatch)
    );
    let requests = recorder.requests();
    recorder.join();
    assert_eq!(requests.len(), 1);
}

#[test]
fn busy_all_zero_is_idle_with_exactly_one_request() {
    let recorder = Recorder::start(vec![Scripted::json(
        200,
        json!({"running": 0, "waiting": 0, "extra": 5}),
    )]);
    let profile = probe_profile(
        &recorder.endpoint,
        Some(busy_all_zero(
            "/v1/requests",
            vec![vec!["running"], vec!["waiting"]],
        )),
        None,
    );
    let probe = Probe::new(&profile).unwrap();
    let mut os = ProbeOs::tracked();
    let busy = probe.busy(&profile, &mut os, 4242);
    assert_eq!(busy.observation, BusyObservation::Idle);
    // Exactly one request in one unit, on the configured path only, and
    // the listener was re-checked around it (before and after).
    let requests = recorder.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/v1/requests");
    assert_eq!(requests[0].authorization, None);
    assert_eq!(os.queried.len(), 2);
    recorder.join();
}

#[test]
fn busy_nested_all_zero_is_idle() {
    let recorder = Recorder::start(vec![Scripted::json(200, json!({"metrics": {"queued": 0}}))]);
    let profile = probe_profile(
        &recorder.endpoint,
        Some(busy_all_zero("/metrics", vec![vec!["metrics", "queued"]])),
        None,
    );
    let probe = Probe::new(&profile).unwrap();
    let mut os = ProbeOs::tracked();
    assert_eq!(
        probe.busy(&profile, &mut os, 4242).observation,
        BusyObservation::Idle
    );
    recorder.join();
}

#[test]
fn busy_positive_count_wins_over_missing_and_invalid() {
    let recorder = Recorder::start(vec![
        Scripted::json(200, json!({"running": 0, "waiting": 3})),
        Scripted::json(200, json!({"running": 2})),
        Scripted::json(200, json!({"running": 1, "waiting": "x"})),
    ]);
    let profile = probe_profile(
        &recorder.endpoint,
        Some(busy_all_zero(
            "/v1/requests",
            vec![vec!["running"], vec!["waiting"]],
        )),
        None,
    );
    let probe = Probe::new(&profile).unwrap();
    let mut os = ProbeOs::tracked();
    assert_eq!(
        probe.busy(&profile, &mut os, 4242).observation,
        BusyObservation::Busy
    );
    // A positive count beats a missing field.
    assert_eq!(
        probe.busy(&profile, &mut os, 4242).observation,
        BusyObservation::Busy
    );
    // A positive count beats an invalid field.
    assert_eq!(
        probe.busy(&profile, &mut os, 4242).observation,
        BusyObservation::Busy
    );
    assert_eq!(recorder.requests().len(), 3);
    recorder.join();
}

#[test]
fn busy_missing_field_is_unknown_not_idle() {
    let recorder = Recorder::start(vec![Scripted::json(200, json!({"running": 0}))]);
    let profile = probe_profile(
        &recorder.endpoint,
        Some(busy_all_zero(
            "/v1/requests",
            vec![vec!["running"], vec!["waiting"]],
        )),
        None,
    );
    let probe = Probe::new(&profile).unwrap();
    let mut os = ProbeOs::tracked();
    // Partial zero data is not idle.
    assert_eq!(
        probe.busy(&profile, &mut os, 4242).observation,
        BusyObservation::Unknown(ProbeCategory::MissingField)
    );
    recorder.join();
}

#[test]
fn busy_invalid_counts_are_unknown() {
    let recorder = Recorder::start(vec![
        Scripted::json(200, json!({"running": -1})),
        Scripted::json(200, json!({"running": "0"})),
        Scripted::json(200, json!({"running": true})),
        Scripted::json(200, json!({"running": null})),
        Scripted::json(200, json!({"running": []})),
        Scripted::new(200, br#"{"running": 1e999}"#.to_vec()),
    ]);
    let profile = probe_profile(
        &recorder.endpoint,
        Some(busy_all_zero("/v1/requests", vec![vec!["running"]])),
        None,
    );
    let probe = Probe::new(&profile).unwrap();
    let mut os = ProbeOs::tracked();
    for _ in 0..5 {
        assert_eq!(
            probe.busy(&profile, &mut os, 4242).observation,
            BusyObservation::Unknown(ProbeCategory::InvalidField)
        );
    }
    // A number too large for f64 is not a count either; the exact
    // category depends on JSON parsing, but it is never idle.
    assert!(matches!(
        probe.busy(&profile, &mut os, 4242).observation,
        BusyObservation::Unknown(_)
    ));
    recorder.join();
}

#[test]
fn busy_malformed_json_is_unknown() {
    let recorder = Recorder::start(vec![Scripted::new(200, b"{not json".to_vec())]);
    let profile = probe_profile(
        &recorder.endpoint,
        Some(busy_all_zero("/v1/requests", vec![vec!["running"]])),
        None,
    );
    let probe = Probe::new(&profile).unwrap();
    let mut os = ProbeOs::tracked();
    assert_eq!(
        probe.busy(&profile, &mut os, 4242).observation,
        BusyObservation::Unknown(ProbeCategory::MalformedPayload)
    );
    recorder.join();
}

#[test]
fn oversized_response_is_capped_and_unknown() {
    let oversized = vec![b'a'; MAX_PROBE_RESPONSE_BYTES + 4096];
    let recorder = Recorder::start(vec![Scripted::new(200, oversized)]);
    let profile = probe_profile(
        &recorder.endpoint,
        Some(busy_all_zero("/v1/requests", vec![vec!["running"]])),
        None,
    );
    let probe = Probe::new(&profile).unwrap();
    let mut os = ProbeOs::tracked();
    // The reader stops at cap+1 bytes; the round is Unknown, never idle.
    assert_eq!(
        probe.busy(&profile, &mut os, 4242).observation,
        BusyObservation::Unknown(ProbeCategory::ResponseTooLarge)
    );
    recorder.join();
}

#[test]
fn redirect_is_not_followed_and_decoy_sees_nothing() {
    let decoy = Recorder::start(Vec::new());
    let recorder = Recorder::start(vec![Scripted::redirect(
        302,
        &format!("http://{}/stolen", decoy.endpoint),
    )]);
    let profile = probe_profile(
        &recorder.endpoint,
        Some(busy_all_zero("/v1/requests", vec![vec!["running"]])),
        None,
    );
    let probe = Probe::new(&profile).unwrap();
    let mut os = ProbeOs::tracked();
    let busy = probe.busy(&profile, &mut os, 4242);
    assert_eq!(
        busy.observation,
        BusyObservation::Unknown(ProbeCategory::Redirect)
    );
    assert_eq!(busy.diagnostic.http_status, Some(302));
    // The main fixture saw exactly the configured request; the decoy,
    // which the redirect pointed at, saw nothing.
    let requests = recorder.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/v1/requests");
    assert!(decoy.requests().is_empty());
    recorder.join();
    decoy.join();
}

#[test]
fn bearer_is_sent_from_the_sealed_value_only() {
    let sealed = seal_value(&"probe-sentinel-token").unwrap();
    let recorder = Recorder::start(vec![Scripted::json(200, json!({"running": 0}))]);
    let mut profile = probe_profile(
        &recorder.endpoint,
        Some(busy_all_zero("/v1/requests", vec![vec!["running"]])),
        None,
    );
    profile.endpoint.as_mut().unwrap().sealed_bearer = Some(sealed);
    let probe = Probe::new(&profile).unwrap();
    let mut os = ProbeOs::tracked();
    assert_eq!(
        probe.busy(&profile, &mut os, 4242).observation,
        BusyObservation::Idle
    );
    let requests = recorder.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].authorization.as_deref(),
        Some("Bearer probe-sentinel-token")
    );
    recorder.join();
}

#[test]
fn bearer_with_control_characters_is_refused_without_a_request() {
    let sealed = seal_value(&"bad\r\nX-Injected: 1").unwrap();
    let recorder = Recorder::start(Vec::new());
    let mut profile = probe_profile(
        &recorder.endpoint,
        Some(busy_all_zero("/v1/requests", vec![vec!["running"]])),
        None,
    );
    profile.endpoint.as_mut().unwrap().sealed_bearer = Some(sealed);
    let probe = Probe::new(&profile).unwrap();
    let mut os = ProbeOs::tracked();
    let busy = probe.busy(&profile, &mut os, 4242);
    assert_eq!(
        busy.observation,
        BusyObservation::Unknown(ProbeCategory::Bearer)
    );
    // Refused before the request: nothing reached the listener.
    assert!(recorder.requests().is_empty());
    recorder.join();
}

#[test]
fn listener_must_be_exactly_the_tracked_process() {
    let recorder = Recorder::start(Vec::new());
    let profile = probe_profile(
        &recorder.endpoint,
        Some(busy_all_zero("/v1/requests", vec![vec!["running"]])),
        None,
    );
    let probe = Probe::new(&profile).unwrap();
    // Another owner, no owner, two owners and a failed query are all
    // mismatches; none of them produces a request.
    let cases: Vec<std::result::Result<Vec<u32>, ()>> =
        vec![Ok(vec![999]), Ok(vec![]), Ok(vec![4242, 999]), Err(())];
    for owners in cases {
        let mut os = ProbeOs {
            owners,
            queried: Vec::new(),
        };
        let busy = probe.busy(&profile, &mut os, 4242);
        assert_eq!(
            busy.observation,
            BusyObservation::Unknown(ProbeCategory::ListenerMismatch)
        );
        // The mismatch was caught by the pre-request check.
        assert_eq!(os.queried.len(), 1);
    }
    assert!(recorder.requests().is_empty());
    recorder.join();
}

#[test]
fn proxy_environment_is_ignored() {
    // Edition 2024 makes these unsafe; no other test in the crate reads
    // them, and every agent in the crate disables environment proxies.
    unsafe {
        std::env::set_var("HTTP_PROXY", "http://127.0.0.1:1");
        std::env::set_var("ALL_PROXY", "http://127.0.0.1:1");
    }
    let recorder = Recorder::start(vec![Scripted::json(200, json!({"running": 0}))]);
    let profile = probe_profile(
        &recorder.endpoint,
        Some(busy_all_zero("/v1/requests", vec![vec!["running"]])),
        None,
    );
    let probe = Probe::new(&profile).unwrap();
    let mut os = ProbeOs::tracked();
    let busy = probe.busy(&profile, &mut os, 4242);
    unsafe {
        std::env::remove_var("HTTP_PROXY");
        std::env::remove_var("ALL_PROXY");
    }
    // The fixture was reached directly: a proxy at 127.0.0.1:1 would
    // have refused the connection.
    assert_eq!(busy.observation, BusyObservation::Idle);
    recorder.join();
}

#[test]
fn slow_server_cannot_extend_the_operation_deadline() {
    let recorder = Recorder::start(vec![Scripted::stalling(200, Duration::from_millis(800))]);
    let profile = probe_profile(
        &recorder.endpoint,
        Some(busy_all_zero("/v1/requests", vec![vec!["running"]])),
        None,
    );
    let probe = Probe::new(&profile)
        .unwrap()
        .with_deadline(Duration::from_millis(300));
    let mut os = ProbeOs::tracked();
    let started = Instant::now();
    let busy = probe.busy(&profile, &mut os, 4242);
    let elapsed = started.elapsed();
    // The caller's own clock ends the round; the stalled server cannot
    // extend it, and the failure is a timeout, never idle.
    assert_eq!(
        busy.observation,
        BusyObservation::Unknown(ProbeCategory::Timeout)
    );
    assert!(
        elapsed < Duration::from_millis(750),
        "round took {elapsed:?}"
    );
    recorder.join();
}

#[test]
fn deadline_is_bounded_by_configuration() {
    assert!(PROBE_DEADLINE <= MAX_PROBE_DEADLINE);
    assert!(MAX_PROBE_DEADLINE <= Duration::from_secs(5));
    let profile = valid_profile();
    let probe = Probe::new(&profile).unwrap();
    assert_eq!(probe.deadline(), PROBE_DEADLINE);
    let probe = Probe::new(&profile)
        .unwrap()
        .with_deadline(Duration::from_secs(1));
    assert_eq!(probe.deadline(), Duration::from_secs(1));
    // Larger values are clamped; no round may exceed the hard maximum.
    let probe = Probe::new(&profile)
        .unwrap()
        .with_deadline(Duration::from_secs(30));
    assert_eq!(probe.deadline(), MAX_PROBE_DEADLINE);
}

#[test]
fn non_local_or_malformed_endpoints_are_refused() {
    for address in [
        "example.com:80",
        "http://127.0.0.1:8080",
        "127.0.0.1:8080/x",
        "user:pass@127.0.0.1:8080",
        "127.0.0.1:0",
        "",
    ] {
        let profile = probe_profile(address, None, None);
        assert!(
            Probe::new(&profile).is_err(),
            "endpoint {address:?} must be refused"
        );
    }
    // localhost normalizes to the loopback address and is accepted.
    let profile = probe_profile("localhost:8080", None, None);
    let probe = Probe::new(&profile).unwrap();
    let mut os = ProbeOs::tracked();
    let busy = probe.busy(&profile, &mut os, 4242);
    assert_eq!(busy.diagnostic.endpoint, "127.0.0.1:8080");
}

#[test]
fn probe_paths_with_injection_shapes_are_refused_without_a_request() {
    let recorder = Recorder::start(Vec::new());
    for path in [
        "/a?b=c",
        "/a#f",
        "http://evil/x",
        "//evil/x",
        "/../x",
        "/a%2fb",
        "/a\\b",
    ] {
        let profile = probe_profile(
            &recorder.endpoint,
            Some(busy_all_zero(path, vec![vec!["running"]])),
            None,
        );
        let probe = Probe::new(&profile).unwrap();
        let mut os = ProbeOs::tracked();
        let busy = probe.busy(&profile, &mut os, 4242);
        assert_eq!(
            busy.observation,
            BusyObservation::Unknown(ProbeCategory::InvalidPath),
            "path {path:?} must be refused"
        );
    }
    assert!(recorder.requests().is_empty());
    recorder.join();
}

#[test]
fn diagnostics_carry_no_headers_bodies_or_tokens() {
    let sealed = seal_value(&"SENTINEL-TOKEN-do-not-log").unwrap();
    // A 401 whose body would scream if it were ever logged.
    let recorder = Recorder::start(vec![Scripted::new(
        401,
        b"SENTINEL-BODY-secret-state".to_vec(),
    )]);
    let mut profile = probe_profile(
        &recorder.endpoint,
        Some(busy_all_zero("/v1/requests", vec![vec!["running"]])),
        None,
    );
    profile.endpoint.as_mut().unwrap().sealed_bearer = Some(sealed);
    let probe = Probe::new(&profile).unwrap();
    let mut os = ProbeOs::tracked();
    let busy = probe.busy(&profile, &mut os, 4242);
    assert_eq!(
        busy.observation,
        BusyObservation::Unknown(ProbeCategory::HttpStatus)
    );
    let rendered = format!("{busy:?}");
    assert!(!rendered.contains("SENTINEL-TOKEN"));
    assert!(!rendered.contains("SENTINEL-BODY"));
    assert!(!rendered.contains("Authorization"));
    assert!(
        !rendered.contains("/v1/requests"),
        "the probe path must not leak"
    );
    recorder.join();
}

#[test]
fn ready_http_status_maps_only_200_to_ready_and_5xx_to_not_ready() {
    let recorder = Recorder::start(vec![
        Scripted::new(200, b"ok".to_vec()),
        Scripted::new(503, b"loading".to_vec()),
        Scripted::new(500, b"boom".to_vec()),
        Scripted::new(404, b"no".to_vec()),
        Scripted::new(401, b"denied".to_vec()),
        Scripted::new(429, b"slow".to_vec()),
    ]);
    let profile = probe_profile(
        &recorder.endpoint,
        None,
        Some(ReadyProbe::HttpStatus {
            path: "/health".into(),
        }),
    );
    let probe = Probe::new(&profile).unwrap();
    let mut os = ProbeOs::tracked();
    assert_eq!(
        probe.ready(&profile, &mut os, 4242).observation,
        ReadyObservation::Ready
    );
    // A 5xx is the server explicitly reporting it cannot serve yet.
    assert_eq!(
        probe.ready(&profile, &mut os, 4242).observation,
        ReadyObservation::NotReady
    );
    assert_eq!(
        probe.ready(&profile, &mut os, 4242).observation,
        ReadyObservation::NotReady
    );
    // Everything else says nothing about engine state.
    for _ in 0..3 {
        assert_eq!(
            probe.ready(&profile, &mut os, 4242).observation,
            ReadyObservation::Unknown(ProbeCategory::HttpStatus)
        );
    }
    assert_eq!(recorder.requests().len(), 6);
    recorder.join();
}

#[test]
fn ready_json_equals_is_typed_and_exact() {
    let recorder = Recorder::start(vec![
        // Right type, right value.
        Scripted::json(200, json!({"ready": {"count": 42}})),
        // Right type, wrong value.
        Scripted::json(200, json!({"ready": {"count": 43}})),
        // A JSON float is not an integer, however it looks.
        Scripted::json(200, json!({"ready": {"count": 42.0}})),
        // A string is not a number.
        Scripted::json(200, json!({"ready": {"count": "42"}})),
        // Absent key.
        Scripted::json(200, json!({"ready": {}})),
    ]);
    let profile = probe_profile(
        &recorder.endpoint,
        None,
        Some(ReadyProbe::JsonEquals {
            path: "/ready".into(),
            field: vec!["ready".into(), "count".into()],
            expected: ProbeValue::Int(42),
        }),
    );
    let probe = Probe::new(&profile).unwrap();
    let mut os = ProbeOs::tracked();
    assert_eq!(
        probe.ready(&profile, &mut os, 4242).observation,
        ReadyObservation::Ready
    );
    assert_eq!(
        probe.ready(&profile, &mut os, 4242).observation,
        ReadyObservation::NotReady
    );
    assert_eq!(
        probe.ready(&profile, &mut os, 4242).observation,
        ReadyObservation::Unknown(ProbeCategory::InvalidField)
    );
    assert_eq!(
        probe.ready(&profile, &mut os, 4242).observation,
        ReadyObservation::Unknown(ProbeCategory::InvalidField)
    );
    assert_eq!(
        probe.ready(&profile, &mut os, 4242).observation,
        ReadyObservation::Unknown(ProbeCategory::MissingField)
    );
    recorder.join();
}

#[test]
fn ready_json_equals_bool_and_text_are_exact() {
    let recorder = Recorder::start(vec![
        Scripted::json(200, json!({"status": true})),
        Scripted::json(200, json!({"status": false})),
        Scripted::json(200, json!({"status": "ok"})),
        Scripted::json(200, json!({"status": "busy"})),
        // A boolean is not a number, however it looks.
        Scripted::json(200, json!({"status": true})),
    ]);
    let bool_profile = probe_profile(
        &recorder.endpoint,
        None,
        Some(ReadyProbe::JsonEquals {
            path: "/s".into(),
            field: vec!["status".into()],
            expected: ProbeValue::Bool(true),
        }),
    );
    let text_profile = probe_profile(
        &recorder.endpoint,
        None,
        Some(ReadyProbe::JsonEquals {
            path: "/s".into(),
            field: vec!["status".into()],
            expected: ProbeValue::Text("ok".into()),
        }),
    );
    let num_profile = probe_profile(
        &recorder.endpoint,
        None,
        Some(ReadyProbe::JsonEquals {
            path: "/s".into(),
            field: vec!["status".into()],
            expected: ProbeValue::Int(1),
        }),
    );
    let mut os = ProbeOs::tracked();
    let probe = Probe::new(&bool_profile).unwrap();
    assert_eq!(
        probe.ready(&bool_profile, &mut os, 4242).observation,
        ReadyObservation::Ready
    );
    assert_eq!(
        probe.ready(&bool_profile, &mut os, 4242).observation,
        ReadyObservation::NotReady
    );
    let probe = Probe::new(&text_profile).unwrap();
    assert_eq!(
        probe.ready(&text_profile, &mut os, 4242).observation,
        ReadyObservation::Ready
    );
    assert_eq!(
        probe.ready(&text_profile, &mut os, 4242).observation,
        ReadyObservation::NotReady
    );
    let probe = Probe::new(&num_profile).unwrap();
    assert_eq!(
        probe.ready(&num_profile, &mut os, 4242).observation,
        ReadyObservation::Unknown(ProbeCategory::InvalidField)
    );
    recorder.join();
}

#[test]
fn ready_json_equals_malformed_payload_is_unknown() {
    let recorder = Recorder::start(vec![Scripted::new(200, b"{oops".to_vec())]);
    let profile = probe_profile(
        &recorder.endpoint,
        None,
        Some(ReadyProbe::JsonEquals {
            path: "/ready".into(),
            field: vec!["count".into()],
            expected: ProbeValue::Int(42),
        }),
    );
    let probe = Probe::new(&profile).unwrap();
    let mut os = ProbeOs::tracked();
    assert_eq!(
        probe.ready(&profile, &mut os, 4242).observation,
        ReadyObservation::Unknown(ProbeCategory::MalformedPayload)
    );
    recorder.join();
}

// ===================================================================
// Ticket-05: the checkpointed custom-engine session adapter.
// ===================================================================
use super::session::{PAYLOAD_VERSION, VERSION};
use super::{Adapter, ClaimBoundary, NoClaims, Receipt, Replacement, Snapshot, Stage};
use crate::coordinator::Runtime;
use crate::process_session::seal;
use crate::provider::{Guarantee, Kind};
use crate::recovery::{Binding, Entry, Intent};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A custom-engine binding that satisfies [`Adapter::new`]'s checks: the fixed
/// route, the payload version and the process-relaunch guarantee.
fn custom_binding() -> Binding {
    Binding {
        id: "custom-fixture".into(),
        kind: Kind::Custom,
        endpoint: super::ROUTE.into(),
        configured_endpoint: super::ROUTE.into(),
        payload_version: PAYLOAD_VERSION,
        guarantee: Guarantee::ProcessRelaunch,
    }
}

/// A profile with a local endpoint but no probes, so the busy gate resolves to
/// Unmonitored without any HTTP traffic.
fn unmonitored_profile() -> CustomProfile {
    let mut profile = profile_with(StopMethod::Terminate);
    profile.endpoint = Some(Endpoint {
        address: "127.0.0.1:8188".into(),
        sealed_bearer: None,
    });
    profile
}

/// A synthetic snapshot whose sealed fields are valid hex stand-ins. Only
/// structural validation is under test here, so no DPAPI sealing is needed.
fn synthetic_snapshot(stage: Stage) -> Snapshot {
    let hex = "ab".repeat(32);
    let absent = stage == Stage::Absent;
    Snapshot {
        version: VERSION,
        provider_id: "custom-fixture".into(),
        target_exe: r"C:\AI\engine\engine.exe".into(),
        sealed_profile: hex.clone(),
        original_pid: if absent { 0 } else { 4242 },
        original_created_at: if absent { 0 } else { 7 },
        sealed_launch: if absent { String::new() } else { hex.clone() },
        sealed_stop: hex.clone(),
        sealed_evidence: hex,
        launch_receipt: None,
        replacement: None,
        stage,
        pause_complete: false,
    }
}

/// A claim boundary that counts acquisitions so a test can assert ownership
/// was (or was not) taken before capture touched anything.
struct RecordingClaims {
    calls: Arc<AtomicUsize>,
}
impl ClaimBoundary for RecordingClaims {
    fn claim(&self, _binding: &Binding) -> anyhow::Result<()> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[test]
fn adapter_new_rejects_a_binding_that_is_not_the_custom_route() {
    // Wrong guarantee.
    let mut binding = custom_binding();
    binding.guarantee = Guarantee::MonitorOnly;
    assert!(
        Adapter::new(
            FakeOs::new(),
            binding,
            unmonitored_profile(),
            Box::new(NoClaims)
        )
        .is_err()
    );

    // Wrong payload version.
    let mut binding = custom_binding();
    binding.payload_version = PAYLOAD_VERSION + 1;
    assert!(
        Adapter::new(
            FakeOs::new(),
            binding,
            unmonitored_profile(),
            Box::new(NoClaims)
        )
        .is_err()
    );

    // Wrong route.
    let mut binding = custom_binding();
    binding.endpoint = "ollama".into();
    assert!(
        Adapter::new(
            FakeOs::new(),
            binding,
            unmonitored_profile(),
            Box::new(NoClaims)
        )
        .is_err()
    );

    // The valid custom binding is accepted.
    assert!(
        Adapter::new(
            FakeOs::new(),
            custom_binding(),
            unmonitored_profile(),
            Box::new(NoClaims)
        )
        .is_ok()
    );
}

#[test]
fn snapshot_validate_rejects_forged_and_inconsistent_states() {
    // Structurally valid snapshots pass.
    assert!(synthetic_snapshot(Stage::Captured).validate().is_ok());
    assert!(synthetic_snapshot(Stage::Absent).validate().is_ok());

    // Unsupported version.
    let mut s = synthetic_snapshot(Stage::Captured);
    s.version = VERSION + 1;
    assert!(s.validate().is_err());

    // Missing provider id or target executable.
    let mut s = synthetic_snapshot(Stage::Captured);
    s.provider_id = String::new();
    assert!(s.validate().is_err());
    let mut s = synthetic_snapshot(Stage::Captured);
    s.target_exe = String::new();
    assert!(s.validate().is_err());

    // Sealed field that is not valid hex.
    let mut s = synthetic_snapshot(Stage::Captured);
    s.sealed_evidence = "not-hex".into();
    assert!(s.validate().is_err());

    // An absent engine must carry neither an original pid nor a sealed launch.
    let mut s = synthetic_snapshot(Stage::Absent);
    s.original_pid = 4242;
    assert!(s.validate().is_err());
    let mut s = synthetic_snapshot(Stage::Absent);
    s.sealed_launch = "ab".repeat(32);
    assert!(s.validate().is_err());

    // A present engine must carry an original pid and a sealed launch.
    let mut s = synthetic_snapshot(Stage::Captured);
    s.original_pid = 0;
    assert!(s.validate().is_err());
    let mut s = synthetic_snapshot(Stage::Captured);
    s.sealed_launch = String::new();
    assert!(s.validate().is_err());

    // pause_complete is forged before the terminal stage, and legal only there.
    let mut s = synthetic_snapshot(Stage::Captured);
    s.pause_complete = true;
    assert!(s.validate().is_err());
    let mut s = synthetic_snapshot(Stage::StoppedVerified);
    s.pause_complete = true;
    assert!(s.validate().is_ok());
}

#[test]
fn validate_transition_rejects_tampered_evidence_but_allows_progress() {
    let old = synthetic_snapshot(Stage::Captured);

    // Tampering with immutable evidence is refused.
    let mut tampered = old.clone();
    tampered.sealed_evidence = "cd".repeat(32);
    assert!(old.validate_transition(&tampered).is_err());
    let mut tampered = old.clone();
    tampered.original_pid = 999;
    assert!(old.validate_transition(&tampered).is_err());
    let mut tampered = old.clone();
    tampered.target_exe = r"C:\elsewhere.exe".into();
    assert!(old.validate_transition(&tampered).is_err());

    // Mutable progress may change as long as the new state is valid.
    let mut progressed = old.clone();
    progressed.stage = Stage::StopDispatched;
    assert!(old.validate_transition(&progressed).is_ok());
}

#[test]
fn begin_resets_progress_and_keeps_an_absent_engine_absent() {
    let mut s = synthetic_snapshot(Stage::StoppedVerified);
    s.pause_complete = true;
    s.launch_receipt = Some(Receipt {
        pid: 1,
        created_at: 2,
    });
    s.replacement = Some(Replacement {
        pid: 3,
        created_at: 4,
        path: r"C:\AI\engine\engine.exe".into(),
    });
    s.begin();
    assert_eq!(s.stage, Stage::Captured);
    assert!(!s.pause_complete);
    assert!(s.launch_receipt.is_none());
    assert!(s.replacement.is_none());

    // An absent engine stays absent.
    let mut absent = synthetic_snapshot(Stage::Absent);
    absent.begin();
    assert_eq!(absent.stage, Stage::Absent);
}

#[test]
fn capture_refuses_before_claiming_when_the_binding_is_wrong() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut adapter = Adapter::new(
        FakeOs::new(),
        custom_binding(),
        unmonitored_profile(),
        Box::new(RecordingClaims {
            calls: calls.clone(),
        }),
    )
    .unwrap();
    let mut other = custom_binding();
    other.id = "different".into();
    assert!(adapter.capture(&other, &[]).is_err());
    // Ownership was not taken and nothing was touched.
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(adapter.os.observed.is_empty());
    assert!(adapter.os.terminated.is_empty());
    assert!(adapter.os.started.is_empty());
    assert!(adapter.os.launched.is_empty());
}

#[test]
fn capture_refuses_without_the_launcher_model_state_acknowledgment() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut profile = unmonitored_profile();
    profile.accept_launcher_model_state = false;
    let mut adapter = Adapter::new(
        FakeOs::new(),
        custom_binding(),
        profile,
        Box::new(RecordingClaims {
            calls: calls.clone(),
        }),
    )
    .unwrap();
    assert!(adapter.capture(&custom_binding(), &[]).is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(adapter.os.observed.is_empty());
}

#[test]
fn capture_refuses_when_no_stop_method_is_configured() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut profile = unmonitored_profile();
    profile.stop = None;
    let mut adapter = Adapter::new(
        FakeOs::new(),
        custom_binding(),
        profile,
        Box::new(RecordingClaims {
            calls: calls.clone(),
        }),
    )
    .unwrap();
    assert!(adapter.capture(&custom_binding(), &[]).is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(adapter.os.observed.is_empty());
}

#[test]
fn plan_pause_walks_the_stop_state_machine() {
    let mut adapter = Adapter::new(
        FakeOs::new(),
        custom_binding(),
        unmonitored_profile(),
        Box::new(NoClaims),
    )
    .unwrap();
    let binding = custom_binding();

    // Captured passes the unmonitored busy gate and checkpoints StopIntent.
    let entry = Entry {
        binding: binding.clone(),
        payload: synthetic_snapshot(Stage::Captured),
        restore_complete: false,
    };
    let planned = adapter.plan(&entry, Intent::Pause).unwrap();
    assert_eq!(planned.checkpoint.stage, Stage::StopIntent);

    // StopIntent re-dispatches the stop without advancing the checkpoint.
    let entry = Entry {
        binding: binding.clone(),
        payload: synthetic_snapshot(Stage::StopIntent),
        restore_complete: false,
    };
    let planned = adapter.plan(&entry, Intent::Pause).unwrap();
    assert_eq!(planned.checkpoint.stage, Stage::StopIntent);

    // StopDispatched and StoppedVerified verify the stop in place.
    for stage in [Stage::StopDispatched, Stage::StoppedVerified] {
        let entry = Entry {
            binding: binding.clone(),
            payload: synthetic_snapshot(stage),
            restore_complete: false,
        };
        let planned = adapter.plan(&entry, Intent::Pause).unwrap();
        assert_eq!(planned.checkpoint.stage, stage);
    }

    // Absent has nothing to stop.
    let entry = Entry {
        binding: binding.clone(),
        payload: synthetic_snapshot(Stage::Absent),
        restore_complete: false,
    };
    let planned = adapter.plan(&entry, Intent::Pause).unwrap();
    assert_eq!(planned.checkpoint.stage, Stage::Absent);

    // A restore-stage engine cannot be paused without reconciling first.
    for stage in [
        Stage::StartIntent,
        Stage::StartDispatched,
        Stage::ReadyVerified,
    ] {
        let entry = Entry {
            binding: binding.clone(),
            payload: synthetic_snapshot(stage),
            restore_complete: false,
        };
        assert!(adapter.plan(&entry, Intent::Pause).is_err());
    }
}

#[test]
fn plan_restore_walks_the_start_state_machine() {
    let mut adapter = Adapter::new(
        FakeOs::new(),
        custom_binding(),
        unmonitored_profile(),
        Box::new(NoClaims),
    )
    .unwrap();
    let binding = custom_binding();

    // StoppedVerified checkpoints StartIntent and dispatches the launcher.
    let entry = Entry {
        binding: binding.clone(),
        payload: synthetic_snapshot(Stage::StoppedVerified),
        restore_complete: false,
    };
    let planned = adapter.plan(&entry, Intent::Restore).unwrap();
    assert_eq!(planned.checkpoint.stage, Stage::StartIntent);

    // A mid-pause engine is reconciled to StartIntent.
    for stage in [Stage::Captured, Stage::StopIntent, Stage::StopDispatched] {
        let entry = Entry {
            binding: binding.clone(),
            payload: synthetic_snapshot(stage),
            restore_complete: false,
        };
        let planned = adapter.plan(&entry, Intent::Restore).unwrap();
        assert_eq!(planned.checkpoint.stage, Stage::StartIntent);
    }

    // StartIntent dispatches, StartDispatched verifies readiness and
    // ReadyVerified verifies the restore; none advance the checkpoint stage.
    for (stage, expected) in [
        (Stage::StartIntent, Stage::StartIntent),
        (Stage::StartDispatched, Stage::StartDispatched),
        (Stage::ReadyVerified, Stage::ReadyVerified),
        (Stage::Absent, Stage::Absent),
    ] {
        let entry = Entry {
            binding: binding.clone(),
            payload: synthetic_snapshot(stage),
            restore_complete: false,
        };
        let planned = adapter.plan(&entry, Intent::Restore).unwrap();
        assert_eq!(planned.checkpoint.stage, expected);
    }
}

#[test]
fn plan_reconcile_is_refused_for_a_custom_engine() {
    let mut adapter = Adapter::new(
        FakeOs::new(),
        custom_binding(),
        unmonitored_profile(),
        Box::new(NoClaims),
    )
    .unwrap();
    let entry = Entry {
        binding: custom_binding(),
        payload: synthetic_snapshot(Stage::Captured),
        restore_complete: false,
    };
    assert!(adapter.plan(&entry, Intent::Reconcile).is_err());
}

#[test]
fn busy_gate_defers_an_unmonitored_engine_without_permission() {
    let mut profile = unmonitored_profile();
    profile.allow_unmonitored_interrupt = false;
    let mut adapter =
        Adapter::new(FakeOs::new(), custom_binding(), profile, Box::new(NoClaims)).unwrap();
    // Pause from Captured hits the busy gate, which defers without permission.
    let entry = Entry {
        binding: custom_binding(),
        payload: synthetic_snapshot(Stage::Captured),
        restore_complete: false,
    };
    assert!(adapter.plan(&entry, Intent::Pause).is_err());
}

#[test]
fn complete_is_true_only_for_a_finished_pause() {
    let adapter = Adapter::new(
        FakeOs::new(),
        custom_binding(),
        unmonitored_profile(),
        Box::new(NoClaims),
    )
    .unwrap();
    let mut paused = synthetic_snapshot(Stage::StoppedVerified);
    paused.pause_complete = true;
    assert!(adapter.complete(&paused, Intent::Pause));
    assert!(!adapter.complete(&paused, Intent::Restore));

    let not_done = synthetic_snapshot(Stage::StoppedVerified);
    assert!(!adapter.complete(&not_done, Intent::Pause));
}

#[test]
fn note_flags_process_only_readiness_when_no_probe_is_configured() {
    let adapter = Adapter::new(
        FakeOs::new(),
        custom_binding(),
        unmonitored_profile(),
        Box::new(NoClaims),
    )
    .unwrap();
    // A present engine with no ready probe is only process-verified.
    assert!(
        adapter
            .note(&synthetic_snapshot(Stage::ReadyVerified))
            .contains("process-verified")
    );
    // An absent engine has nothing to verify.
    assert!(adapter.note(&synthetic_snapshot(Stage::Absent)).is_empty());

    // With a ready probe configured, no caveat is added.
    let mut profile = unmonitored_profile();
    profile.ready = Some(ReadyProbe::HttpStatus {
        path: "/health".into(),
    });
    let adapter =
        Adapter::new(FakeOs::new(), custom_binding(), profile, Box::new(NoClaims)).unwrap();
    assert!(
        adapter
            .note(&synthetic_snapshot(Stage::ReadyVerified))
            .is_empty()
    );
}

#[test]
fn pause_stops_the_exact_instance_then_verifies_it_gone() {
    let profile = unmonitored_profile();
    let binding = custom_binding();
    let target = profile.target_exe.clone();
    let mut os = FakeOs::new();
    // The captured instance is running at capture time.
    os.observation = Observation::One(fixture_found(4242, 7, &target));
    let mut adapter = Adapter::new(os, binding.clone(), profile, Box::new(NoClaims)).unwrap();

    // Capture-time evidence: a real sealed launch, structural hex stand-ins.
    let mut snapshot = synthetic_snapshot(Stage::Captured);
    snapshot.target_exe = target;
    snapshot.sealed_launch = seal(&fixture_launch()).unwrap();
    let entry = Entry {
        binding: binding.clone(),
        payload: snapshot,
        restore_complete: false,
    };

    // Pause dispatches a stop against the exact captured instance.
    let planned = adapter.plan(&entry, Intent::Pause).unwrap();
    assert_eq!(planned.checkpoint.stage, Stage::StopIntent);
    let outcome = adapter.execute(&binding, planned.work).unwrap();
    assert_eq!(outcome.payload.stage, Stage::StopDispatched);
    assert!(!outcome.restore_complete);
    assert_eq!(adapter.os.terminated.len(), 1);
    assert_eq!(adapter.os.terminated[0].0, 4242);

    // Verifying the stop confirms the instance is gone and completes the pause.
    let verify = Entry {
        binding: binding.clone(),
        payload: outcome.payload,
        restore_complete: false,
    };
    let planned = adapter.plan(&verify, Intent::Pause).unwrap();
    assert_eq!(planned.checkpoint.stage, Stage::StopDispatched);
    let outcome = adapter.execute(&binding, planned.work).unwrap();
    assert_eq!(outcome.payload.stage, Stage::StoppedVerified);
    assert!(outcome.payload.pause_complete);
    assert!(!outcome.restore_complete);
    assert!(adapter.complete(&outcome.payload, Intent::Pause));
}
