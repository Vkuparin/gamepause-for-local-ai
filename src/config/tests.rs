use super::*;
#[test]
fn desktop_opt_in_defaults_off_and_round_trips_without_format_migration() {
    let mut config = Config::default();
    assert!(matches!(
        config.providers[1],
        Provider::Ollama {
            prevent_reload: false,
            ..
        }
    ));
    let old = serde_json::to_value(&config).unwrap();
    assert!(old["providers"][1].get("prevent_reload").is_none());
    assert_eq!(Config::parse(&old.to_string()).unwrap(), config);
    if let Provider::Ollama { prevent_reload, .. } = &mut config.providers[1] {
        *prevent_reload = true;
    }
    let saved = serde_json::to_string(&config).unwrap();
    let parsed = Config::parse(&saved).unwrap();
    assert_eq!(parsed.settings_version, 5);
    assert_eq!(parsed, config);
}
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!(
            "gamepause-settings-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        )))
    }
    fn path(&self) -> PathBuf {
        self.0.join("config.json")
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn appearance_defaults_for_existing_settings_and_round_trips_each_choice() {
    let old = serde_json::json!({"settings_version": 3});
    assert_eq!(
        Config::parse(&old.to_string()).unwrap().appearance,
        Appearance::System
    );
    for appearance in [Appearance::System, Appearance::Light, Appearance::Dark] {
        let config = Config {
            appearance,
            ..Default::default()
        };
        assert_eq!(
            Config::parse(&serde_json::to_string(&config).unwrap())
                .unwrap()
                .appearance,
            appearance
        );
    }
    assert!(Config::parse(r#"{"settings_version":3,"appearance":"invalid"}"#).is_err());
}

#[test]
fn version_two_preserves_choices_and_backups_are_not_authority() {
    let fixture = Fixture::new();
    let legacy = serde_json::json!({"settings_version":2,"mode":"observe","automation_enabled":false,"api_host":"localhost:4321","lms_path":"D:\\Fixture\\lms.exe","stop_server_during_gaming":false,"restore_delay_seconds":41,"ignored_games":["D:\\Fixture\\game.exe"],"extra_games":[{"name":"Fixture","path":"D:\\Fixture\\game.exe"}],"excluded_paths":["D:\\Fixture\\Tools"],"excluded_executables":["tool.exe"],"steam_roots":["D:\\Fixture Steam"]});
    write_json(&fixture.path(), &legacy).unwrap();
    let original = fs::read(fixture.path()).unwrap();
    let mut migrated = Config::load(&fixture.path()).unwrap();
    assert_eq!(migrated.settings_version, 5);
    assert_eq!(migrated.mode, "observe");
    assert!(!migrated.automation_enabled);
    assert_eq!(migrated.lm_endpoint(), "localhost:4321");
    assert_eq!(migrated.lms_path(), r"D:\Fixture\lms.exe");
    assert!(!migrated.stop_server_during_gaming());
    assert_eq!(migrated.restore_delay_seconds, 41.);
    for key in [
        "ignored_games",
        "extra_games",
        "excluded_paths",
        "excluded_executables",
        "steam_roots",
    ] {
        assert_eq!(serde_json::to_value(&migrated).unwrap()[key], legacy[key]);
    }
    assert!(!migrated.advanced_settings_visible);
    assert!(migrated.notifications_enabled && migrated.sound_enabled);
    assert!(!migrated.providers[1].enabled());
    assert_eq!(
        fs::read(fixture.path().with_extension("v2.backup.json")).unwrap(),
        original
    );
    migrated.advanced_settings_visible = true;
    migrated.notifications_enabled = false;
    migrated.sound_enabled = false;
    write_json(&fixture.path(), &migrated).unwrap();
    fs::write(
        fixture.path().with_extension("v2.backup.json"),
        b"not active settings",
    )
    .unwrap();
    let restarted = Config::load(&fixture.path()).unwrap();
    assert!(restarted.advanced_settings_visible);
    assert!(!restarted.notifications_enabled);
    assert!(!restarted.sound_enabled);
    assert_eq!(restarted.providers, migrated.providers);
}
#[test]
fn invalid_migration_retains_source_without_backup() {
    for raw in [
        serde_json::json!({"settings_version":99}),
        serde_json::json!({"settings_version":2,"api_host":"remote:1234"}),
        serde_json::json!({"mode":"typo"}),
        serde_json::json!({"settings_version":2,"unknown":true}),
        serde_json::json!({"providers":[]}),
    ] {
        let fixture = Fixture::new();
        write_json(&fixture.path(), &raw).unwrap();
        let original = fs::read(fixture.path()).unwrap();
        assert!(Config::load(&fixture.path()).is_err());
        assert_eq!(fs::read(fixture.path()).unwrap(), original);
        assert!(!fixture.path().with_extension("v2.backup.json").exists());
    }
}
#[test]
fn failed_atomic_migration_retains_legacy_source_and_retry_uses_same_backup() {
    use std::os::windows::fs::OpenOptionsExt;
    let fixture = Fixture::new();
    write_json(
        &fixture.path(),
        &serde_json::json!({"settings_version":2,"automation_enabled":false}),
    )
    .unwrap();
    let original = fs::read(fixture.path()).unwrap();
    let held = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(fixture.path())
        .unwrap();
    assert!(Config::load(&fixture.path()).is_err());
    assert_eq!(fs::read(fixture.path()).unwrap(), original);
    assert_eq!(
        fs::read(fixture.path().with_extension("v2.backup.json")).unwrap(),
        original
    );
    drop(held);
    assert!(!Config::load(&fixture.path()).unwrap().automation_enabled);
    let conflict = Fixture::new();
    write_json(&conflict.path(), &serde_json::json!({"settings_version":2})).unwrap();
    fs::write(
        conflict.path().with_extension("v2.backup.json"),
        b"different legacy source",
    )
    .unwrap();
    let original = fs::read(conflict.path()).unwrap();
    assert!(Config::load(&conflict.path()).is_err());
    assert_eq!(fs::read(conflict.path()).unwrap(), original);
}
#[test]
fn version_three_migrates_with_backup_and_takes_the_ollama_default_once() {
    let fixture = Fixture::new();
    let mut three = serde_json::to_value(Config::default()).unwrap();
    three["settings_version"] = 3.into();
    three["providers"]
        .as_array_mut()
        .unwrap()
        .retain(|p| p["kind"] != "hermes");
    three["providers"][1]["enabled"] = false.into();
    three["restore_delay_seconds"] = 41.into();
    write_json(&fixture.path(), &three).unwrap();
    let original = fs::read(fixture.path()).unwrap();
    let backup = fixture.path().with_extension("v3.backup.json");
    // Doctor's in-memory parse migrates without writing.
    let text = String::from_utf8(original.clone()).unwrap();
    let parsed = Config::parse(&text).unwrap();
    assert!(parsed.ollama_enabled() && parsed.settings_version == 5);
    assert_eq!(fs::read(fixture.path()).unwrap(), original);
    assert!(!backup.exists());
    let mut loaded = Config::load(&fixture.path()).unwrap();
    assert!(loaded.ollama_enabled());
    assert_eq!(loaded.restore_delay_seconds, 41.);
    assert_eq!(fs::read(&backup).unwrap(), original);
    let saved: serde_json::Value =
        serde_json::from_slice(&fs::read(fixture.path()).unwrap()).unwrap();
    assert_eq!(saved["settings_version"], 5);
    assert!(saved.get("ollama_default_applied").is_none());
    // Version 4 keeps a later choice to turn Ollama off.
    if let Provider::Ollama { enabled, .. } = &mut loaded.providers[1] {
        *enabled = false;
    }
    write_json(&fixture.path(), &loaded).unwrap();
    assert!(!Config::load(&fixture.path()).unwrap().ollama_enabled());
    // An interim version-3 file that carries the marker already chose.
    let mut chosen = three.clone();
    chosen["ollama_default_applied"] = true.into();
    assert!(!Config::parse(&chosen.to_string()).unwrap().ollama_enabled());
    // A different existing backup refuses migration and keeps the source.
    let conflict = Fixture::new();
    write_json(&conflict.path(), &three).unwrap();
    fs::write(conflict.path().with_extension("v3.backup.json"), b"other").unwrap();
    assert!(Config::load(&conflict.path()).is_err());
    assert_eq!(fs::read(conflict.path()).unwrap(), original);
    // The marker is not a version-4 field.
    let mut four = serde_json::to_value(Config::default()).unwrap();
    four["ollama_default_applied"] = true.into();
    assert!(Config::parse(&four.to_string()).is_err());
}
#[test]
fn ollama_endpoint_and_enablement_persist() {
    let fixture = Fixture::new();
    let mut config = Config::default();
    if let Provider::Ollama {
        enabled, endpoint, ..
    } = &mut config.providers[1]
    {
        *enabled = true;
        *endpoint = "localhost:24680".into();
    }
    config.validate().unwrap();
    write_json(&fixture.path(), &config).unwrap();
    let loaded = Config::load(&fixture.path()).unwrap();
    assert!(loaded.providers[1].enabled());
    assert_eq!(
        normalized_endpoint(loaded.providers[1].endpoint()).unwrap(),
        "127.0.0.1:24680"
    );
    assert!(!Config::default().providers[1].enabled());
}
#[test]
fn version_four_enables_new_hermes_with_guarded_backup_and_preserves_later_choices() {
    let fixture = Fixture::new();
    let mut four = serde_json::to_value(Config::default()).unwrap();
    four["settings_version"] = 4.into();
    four["providers"]
        .as_array_mut()
        .unwrap()
        .retain(|p| p["kind"] != "hermes");
    four["providers"][1]["enabled"] = false.into();
    write_json(&fixture.path(), &four).unwrap();
    let original = fs::read(fixture.path()).unwrap();
    let migrated = Config::load(&fixture.path()).unwrap();
    assert_eq!(migrated.settings_version, 5);
    assert_eq!(migrated.providers.len(), 4);
    assert!(migrated.hermes_enabled() && !migrated.ollama_enabled());
    assert_eq!(
        fs::read(fixture.path().with_extension("v4.backup.json")).unwrap(),
        original
    );
    let mut opted_out = migrated;
    if let Provider::Hermes { enabled, .. } = &mut opted_out.providers[3] {
        *enabled = false;
    }
    write_json(&fixture.path(), &opted_out).unwrap();
    assert!(!Config::load(&fixture.path()).unwrap().hermes_enabled());
    opted_out
        .providers
        .retain(|p| p.kind() != crate::provider::Kind::Hermes);
    write_json(&fixture.path(), &opted_out).unwrap();
    assert_eq!(
        Config::load(&fixture.path()).unwrap().providers,
        opted_out.providers
    );
    write_json(&fixture.path(), &four).unwrap();
    fs::write(
        fixture.path().with_extension("v4.backup.json"),
        b"conflicting source",
    )
    .unwrap();
    assert!(Config::load(&fixture.path()).is_err());
    assert_eq!(fs::read(fixture.path()).unwrap(), original);
}
#[test]
fn providers_refuse_ambiguous_identity_and_nonlocal_or_unknown_control() {
    let base = serde_json::to_value(Config::default()).unwrap();
    for change in [
        serde_json::json!({"id":""}),
        serde_json::json!({"id":"lmstudio-main"}),
        serde_json::json!({"endpoint":"localhost:1234"}),
        serde_json::json!({"endpoint":"https://127.0.0.1:11434"}),
        serde_json::json!({"endpoint":"remote:11434"}),
        serde_json::json!({"typo":false}),
        serde_json::json!({"kind":"unsupported"}),
    ] {
        let mut raw = base.clone();
        for (key, value) in change.as_object().unwrap() {
            raw["providers"][1][key] = value.clone();
        }
        assert!(
            serde_json::from_value::<Config>(raw)
                .and_then(|c| c.validate().map_err(serde::de::Error::custom))
                .is_err()
        );
    }
    let mut duplicate_kind = Config::default();
    duplicate_kind.providers[1] = duplicate_kind.providers[0].clone();
    if let Provider::LMStudio { id, connection, .. } = &mut duplicate_kind.providers[1] {
        *id = "another".into();
        connection.endpoint = "127.0.0.1:5678".into();
    }
    assert!(duplicate_kind.validate().is_err());
    for endpoint in [
        "127.0.0.1:0",
        "localhost:65536",
        "localhost:+12",
        "localhost:12/path",
        "[::1]:1234",
    ] {
        assert!(normalized_endpoint(endpoint).is_err());
    }
    assert_eq!(
        normalized_endpoint("localhost:01234").unwrap(),
        "127.0.0.1:1234"
    );
}
#[test]
fn config_validation() {
    assert!(Config::parse(include_str!("../../config.example.json")).is_ok());
    let mut c = Config::default();
    assert!(c.validate().is_ok());
    c.lm_mut().unwrap().endpoint = "example.com:1234".into();
    assert!(c.validate().is_err());
    c = Config::default();
    c.poll_seconds = f64::NAN;
    assert!(c.validate().is_err());
}
#[test]
fn unknown_settings_refused() {
    assert!(serde_json::from_str::<Config>(r#"{"poll_secnds":2}"#).is_err());
}
#[test]
fn legacy_observation_migrates_once_and_user_disable_survives_restart() {
    let path = std::env::temp_dir()
        .join(format!("gamepause-migration-{}", std::process::id()))
        .join("config.json");
    write_json(&path, &serde_json::json!({"mode":"observe","restore_delay_seconds":42,"excluded_paths":["D:\\Games\\Tool"]})).unwrap();
    let mut config = Config::load(&path).unwrap();
    assert_eq!(config.mode, "active");
    assert!(config.automation_enabled);
    assert_eq!(config.restore_delay_seconds, 42.);
    assert_eq!(config.excluded_paths.len(), 1);
    config.automation_enabled = false;
    write_json(&path, &config).unwrap();
    assert!(!Config::load(&path).unwrap().automation_enabled);
    fs::remove_file(path).unwrap();
}
#[test]
fn atomic_replace() {
    let p = std::env::temp_dir()
        .join(format!("gamepause-test-{}", std::process::id()))
        .join("state.json");
    write_json(&p, &serde_json::json!({"first":1})).unwrap();
    write_json(&p, &serde_json::json!({"second":2})).unwrap();
    assert!(fs::read_to_string(&p).unwrap().contains("second"));
    fs::remove_file(p).unwrap();
}

#[test]
fn hotkey_text_needs_a_real_modifier_and_exactly_one_key() {
    assert_eq!(parse_hotkey("").unwrap(), None);
    assert_eq!(parse_hotkey("  ").unwrap(), None);
    assert_eq!(parse_hotkey("Ctrl+Alt+P").unwrap(), Some((3, 0x50)));
    assert_eq!(parse_hotkey("ctrl + shift + f9").unwrap(), Some((6, 0x78)));
    assert_eq!(parse_hotkey("Win+Pause").unwrap(), Some((8, 0x13)));
    assert_eq!(parse_hotkey("Alt+7").unwrap(), Some((1, 0x37)));
    for invalid in [
        "P", "Shift+P", "Ctrl", "Ctrl+Alt", "Ctrl+P+Q", "Ctrl+F25", "Ctrl+é", "Ctrl++P",
    ] {
        assert!(parse_hotkey(invalid).is_err(), "{invalid}");
    }
    let config = Config {
        pause_hotkey: "Shift+P".into(),
        ..Default::default()
    };
    assert!(config.validate().is_err());
    assert!(
        Config::parse(r#"{"settings_version":4}"#)
            .unwrap()
            .pause_hotkey
            .is_empty()
    );
}

fn sample_custom_profile(
    name: &str,
    exe: &str,
    port: Option<u16>,
) -> crate::custom_engine::CustomProfile {
    crate::custom_engine::CustomProfile {
        name: name.into(),
        preset: crate::custom_engine::Preset::Generic,
        target_exe: exe.into(),
        launcher: crate::custom_engine::Launcher {
            path: r"C:\AI\custom\start.bat".into(),
            working_dir: None,
        },
        stop: Some(crate::custom_engine::StopMethod::Terminate),
        stop_descendants: false,
        allow_unmonitored_interrupt: true,
        accept_launcher_model_state: true,
        endpoint: port.map(|p| crate::custom_engine::Endpoint {
            address: format!("127.0.0.1:{p}"),
            sealed_bearer: None,
        }),
        busy: None,
        ready: None,
        startup_timeout_secs: 180,
        stop_timeout_secs: 15,
        managed_start: Default::default(),
    }
}

#[test]
fn custom_providers_round_trip_and_enforce_caps_and_uniqueness() {
    let mut config = Config::default();
    config.providers.push(Provider::Custom {
        id: "basalt-main".into(),
        enabled: true,
        profile: Box::new(sample_custom_profile(
            "Basalt",
            r"C:\AI\basalt\basalt.exe",
            Some(8080),
        )),
    });
    config.providers.push(Provider::Custom {
        id: "strata-main".into(),
        enabled: true,
        profile: Box::new(sample_custom_profile(
            "Strata",
            r"C:\AI\strata\strata.exe",
            Some(8081),
        )),
    });
    config.validate().unwrap();
    let json = serde_json::to_string(&config).unwrap();
    let decoded = Config::parse(&json).unwrap();
    assert_eq!(decoded, config);

    // Duplicate executable across enabled Custom profiles is rejected even on different ports.
    let mut dup_exe = config.clone();
    if let Provider::Custom { profile, .. } = &mut dup_exe.providers[5] {
        profile.target_exe = r"c:\ai\basalt\BASALT.EXE".into();
    }
    assert!(dup_exe.validate().is_err());

    // Duplicate executable across enabled Custom and enabled Process is rejected.
    let mut dup_proc = config.clone();
    if let Provider::Process { apps, .. } = &mut dup_proc.providers[2] {
        apps.push(ProcessApp {
            name: "Basalt".into(),
            path: r"C:\AI\basalt\basalt.exe".into(),
            relaunch: true,
        });
    }
    assert!(dup_proc.validate().is_err());

    // Endpoint collision with a built-in provider (LM Studio 1234) is rejected.
    let mut dup_builtin = config.clone();
    if let Provider::Custom { profile, .. } = &mut dup_builtin.providers[4] {
        profile.endpoint = Some(crate::custom_engine::Endpoint {
            address: "localhost:1234".into(),
            sealed_bearer: None,
        });
    }
    assert!(dup_builtin.validate().is_err());

    // Endpoint collision between two enabled Custom profiles is rejected.
    let mut dup_custom_ep = config.clone();
    if let Provider::Custom { profile, .. } = &mut dup_custom_ep.providers[5] {
        profile.endpoint = Some(crate::custom_engine::Endpoint {
            address: "localhost:8080".into(),
            sealed_bearer: None,
        });
    }
    assert!(dup_custom_ep.validate().is_err());

    // More than 8 custom profiles is rejected.
    let mut nine = Config::default();
    for i in 0..9 {
        nine.providers.push(Provider::Custom {
            id: format!("custom-{i}"),
            enabled: false,
            profile: Box::new(sample_custom_profile(
                &format!("Engine {i}"),
                &format!(r"C:\AI\e{i}\engine{i}.exe"),
                None,
            )),
        });
    }
    assert!(nine.validate().is_err());
}

fn managed_server(edit: impl FnOnce(&mut crate::custom_engine::ManagedStart)) -> Config {
    let mut profile = crate::custom_engine::PresetTemplate::basalt_api().draft_profile();
    profile.endpoint = Some(crate::custom_engine::Endpoint {
        address: "127.0.0.1:8080".into(),
        sealed_bearer: Some("00".into()),
    });
    edit(&mut profile.managed_start);
    let mut config = Config::default();
    config.providers.push(Provider::Custom {
        id: "basalt-1".into(),
        enabled: true,
        profile: Box::new(profile),
    });
    config
}
fn to_close(path: &str) -> crate::custom_engine::ProgramToClose {
    crate::custom_engine::ProgramToClose {
        path: path.into(),
        by_name: false,
        force: false,
    }
}

#[test]
fn managed_start_is_absent_from_settings_until_it_is_used() {
    let unused = managed_server(|_| {});
    unused.validate().unwrap();
    let text = serde_json::to_string(&unused).unwrap();
    // The same file an older GamePause writes and reads.
    assert!(!text.contains("managed_start"));
    assert_eq!(unused.managed_servers().count(), 0);

    let used = managed_server(|managed| {
        managed.enabled = true;
        managed.launcher.path = r"D:\Server\start.cmd".into();
        managed.min_available_ram_mib = Some(8_192);
        managed.max_gpu_used_mib = Some(0);
        managed.close_programs = true;
        managed.programs = vec![to_close(r"D:\Apps\app.exe")];
    });
    used.validate().unwrap();
    let text = serde_json::to_string(&used).unwrap();
    assert_eq!(Config::parse(&text).unwrap(), used);
    assert_eq!(used.managed_servers().count(), 1);
    // A field nobody knows is refused, not dropped: this is also how an
    // older GamePause treats the whole block.
    let odd = text.replace("max_gpu_used_mib", "max_gpu_used_gib");
    assert!(Config::parse(&odd).is_err());
}

#[test]
fn managed_start_settings_are_checked() {
    let start = r"D:\Server\start.cmd";
    let refused = |why: &str, config: Config| {
        let error = config.validate().unwrap_err().to_string();
        assert!(error.contains(why), "{error}");
    };
    refused("Choose the script", managed_server(|m| m.enabled = true));
    for path in ["start.cmd", r"D:\Server\start.sh", r"D:\a%PATH%\x.cmd"] {
        assert!(
            managed_server(|m| m.launcher.path = path.into())
                .validate()
                .is_err(),
            "{path}"
        );
    }
    refused(
        "WSL or GamePause",
        managed_server(|m| m.launcher.path = r"D:\Apps\GamePause.exe".into()),
    );
    refused(
        "Set a minimum available memory",
        managed_server(|m| m.close_programs = true),
    );
    refused(
        "above 0 MiB",
        managed_server(|m| m.min_available_ram_mib = Some(0)),
    );
    refused(
        "too large",
        managed_server(|m| m.max_gpu_used_mib = Some(u32::MAX)),
    );
    let closing = |path: &str, by_name: bool| {
        managed_server(|m| {
            m.launcher.path = start.into();
            let mut program = to_close(path);
            program.by_name = by_name;
            m.programs = vec![program];
        })
    };
    closing(r"D:\Apps\app.exe", false).validate().unwrap();
    refused("GamePause", closing(r"D:\Apps\gamepause.exe", false));
    refused("AI engine", closing(r"D:\Apps\Ollama.exe", false));
    refused("Windows", closing(r"C:\Windows\explorer.exe", false));
    let mut twice = closing(r"D:\Apps\app.exe", false);
    if let Some(Provider::Custom { profile, .. }) = twice.providers.last_mut() {
        let again = to_close(r"d:\apps\APP.exe");
        profile.managed_start.programs.push(again);
    }
    refused("listed twice", twice);

    // A configured engine, by path and by the name of its file.
    let with_engine = |mut config: Config| {
        for provider in &mut config.providers {
            if let Provider::Process { apps, .. } = provider {
                apps.push(ProcessApp {
                    name: "Engine".into(),
                    path: r"D:\Engine\server.exe".into(),
                    relaunch: true,
                });
            }
        }
        config
    };
    refused(
        "AI engine",
        with_engine(closing(r"D:\Engine\server.exe", false)),
    );
    refused(
        "AI engine",
        with_engine(closing(r"D:\Other\server.exe", true)),
    );
    with_engine(closing(r"D:\Other\server.exe", false))
        .validate()
        .unwrap();
    // A game the user added.
    let mut game = closing(r"D:\Games\play.exe", false);
    game.extra_games.push(ExtraGame {
        name: "Play".into(),
        path: r"D:\Games\play.exe".into(),
    });
    refused("one of your games", game);
}

#[test]
fn only_an_api_hold_can_be_managed() {
    let mut profile = sample_custom_profile("Engine", r"C:\AI\engine.exe", None);
    profile.validate().unwrap();
    profile.managed_start.enabled = true;
    profile.managed_start.launcher.path = r"C:\AI\start.cmd".into();
    assert!(profile.validate().is_err());
}
