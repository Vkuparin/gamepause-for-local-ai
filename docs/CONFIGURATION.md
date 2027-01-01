# Configuration

Normal use requires no file edits. Use the dashboard for automatic pausing, game registration/exclusions, startup, restore delay, and connection settings; those changes apply immediately. Advanced configuration lives in `%LOCALAPPDATA%\GamePause\config.json`; direct file edits require restarting the watcher.
The complete starting configuration is [config.example.json](../config.example.json).

| Setting | Default | Meaning |
|---|---|---|
| `mode` | `active` | Advanced diagnostic mode; ordinary users use the automatic-pausing switch |
| `automation_enabled` | `true` | Automatically pause for games; existing recovery still completes when off |
| `settings_version` | `5` | Configuration format/migration marker; do not edit |
| `ignored_games` | `[]` | Games set to Off or ignored in the dashboard (installation/executable paths); they never pause AI or keep it paused |
| `poll_seconds` | `2` | Process check interval, minimum 0.5 seconds |
| `discovery_seconds` | `30` | Local inventory refresh, minimum 10 seconds |
| `restore_delay_seconds` | `30` | Grace period after the last game that pauses AI exits or is set to Off; 0 disables delay |
| `retry_seconds` | `30` | Independent provider retry backoff, minimum 5 seconds |
| `ask_games` | `[]` | Game paths that do not pause AI on their own; GamePause asks instead |
| `pause_hotkey` | `""` | System-wide Pause AI / Resume AI shortcut such as `Ctrl+Alt+P`; needs Ctrl, Alt or Win plus one letter, digit, F1-F24 or a named key (Pause, Space, Home, End, Insert, Delete, PageUp, PageDown). Empty registers nothing |
| `suggest_unknown_games` | `true` | Point out fullscreen programs that no launcher inventory knows. A suggestion only; AI is never paused for them |
| `dismissed_suggestions` | `[]` | Executable paths answered with **Not a game**; never suggested again |
| `providers` | LM Studio, Ollama and Hermes enabled; no other apps chosen | Typed provider entries; see below |
| `advanced_settings_visible` | `false` | Show noncore settings/tools in dashboard and tray |
| `notifications_enabled` | `true` | Windows completion/failure notifications |
| `sound_enabled` | `true` | One sound source per event; independent of visuals |
| `steam_roots` | `[]` | Extra Steam client/library roots containing `steamapps` |
| `epic_manifest_dirs` | `[]` | Extra directories containing Epic `.item` manifests |
| `game_roots` | `[]` | Parent folders whose immediate subfolders are individual games |
| `extra_games` | `[]` | Explicit `{ "name": "...", "path": "..." }` game installation directories or exact executable paths |
| `excluded_executables` | `[]` | Additional executable names/globs (`*`, `?`), case-insensitive |
| `excluded_paths` | `[]` | Directories to exclude from gaming detection |

`GamePause.exe` accepts `--background` (start in the tray), `--data-dir DIRECTORY` and `--restore` (retry a pending restore once and report the result). Scripts can use the [`--hold-*` switches](HOLD-INTERFACE.md#from-a-script). `--active` and `--observe` override `mode` for that run without modifying config.

## Provider entries

Each entry has a stable `id`, a `kind` (`lmstudio`, `ollama`, `hermes` or `process`) and an `enabled` boolean. At most four entries are allowed, one per kind. IDs, kinds and normalized endpoints must be unique. Endpoints accept only `localhost` or `127.0.0.1` with a valid port. Remote control is refused.

Hermes stores `home`, its data directory, and defaults enabled on fresh installs and migrations from settings before version 5. Existing version-5 choices are preserved, including the disabled default saved by 2.6.0. Empty `home` uses `HERMES_HOME` when set, otherwise `%LOCALAPPDATA%\hermes`. Change it under **Advanced > Hermes**. Control and model-server ports are discovered from verified native owner records rather than fixed ports. The initial adapter supports local default-profile backends; independently managed servers and remote/SSH sessions are excluded. Do not also select Hermes's runtime under Other AI apps. Pending recovery blocks changes to the Hermes entry. See [Hermes behavior and limits](USAGE.md#hermes-local-models).

LM Studio stores `endpoint` (default `127.0.0.1:1234`), `lms_path` (empty for autodetection) and `stop_server_during_gaming` (default `true`) inside `connection`. Ollama stores `endpoint` (default `127.0.0.1:11434`) directly on its entry and is enabled by default. When nothing answers at that address, GamePause treats Ollama as not running and does nothing with it. Set `enabled` to `false` to turn it off; read the [restore subset and limits](USAGE.md#background-ai-applications). Version-3 settings, where Ollama was off by default, get the Ollama entry enabled once when they migrate to version 4; a `false` saved afterwards is kept. Ordinary unloading does not start Ollama or download models.

The `process` entry lists other AI apps to stop for gaming in `apps`. Each app has a `name`, the full `path` of its `.exe` file and `relaunch` (`true` to start it again after gaming). Paths must be absolute and distinct, at most 32. With an empty list the entry does nothing. Only a process running from exactly that file is stopped, so a copy bundled inside another program is left alone.

A `custom` entry holds one engine in `profile`; up to eight are allowed beside the four entries above. Set them up under **Advanced > Basalt** or **Advanced > Custom engines**, because the API key or bearer token must be encrypted for your Windows account. For Basalt 0.10 or later, `profile` has `name`, `preset` (`basalt`), `"stop": {"kind": "basalt_api"}`, `endpoint` with `address` and `sealed_bearer`, and `startup_timeout_secs`, which also limits how long a release may take (at least 120 seconds). Program, launcher and probe fields are refused in such a profile. While a hold is pending, its name, key and timeouts may change; its address may not.

The same profile may have `managed_start`, which lets GamePause [start the server](USAGE.md#starting-the-server). It is absent until you use it, and then settings are the same as in 2.9. GamePause 2.9 and older refuse a settings file that has it, so clear every field in that section and turn it off, or remove `managed_start` by hand, before you go back to an older version.

| Field | Default | Meaning |
|---|---|---|
| `enabled` | `false` | Start this server and keep it running |
| `launcher` | empty | `path` of the `.bat`, `.cmd`, `.ps1` or `.exe` file, and an optional `working_dir` |
| `min_available_ram_mib` | none | Least available physical memory for a start |
| `max_gpu_used_mib` | none | Most dedicated GPU memory in use for a start |
| `close_programs` | `false` | Close the listed programs when only memory is missing. Needs `min_available_ram_mib` |
| `programs` | empty | In closing order, each with `path`, `by_name` and `force`; the last two are `false` by default |

Ollama's optional `prevent_reload` field defaults to `false`. It enables native Desktop shutdown/restart for verified Windows Ollama Desktop 0.40.3 installations. It closes the UI as well as the managed server; requests arriving during shutdown may be canceled. Unsupported or ambiguous installations retain ordinary model unloading. It restarts only a Desktop captured running before the pause. See [the lifecycle limits](USAGE.md#background-ai-applications).

Unfinished recovery blocks disabling/removing its provider or changing its ID/endpoint, and blocks changing Ollama's `prevent_reload` choice. Complete that provider's recovery first. A completed provider can be edited while another remains pending. Legacy flat LM fields are accepted only through guarded migration; new version-3 files must use provider entries. See [migration and downgrade](USAGE.md#settings-migration).

## Standalone or missed installations

Example additions (merge into your existing configuration):

```json
{
  "game_roots": ["D:\\StandaloneGames"],
  "extra_games": [{"name": "My Game", "path": "E:\\SpecialLocation\\My Game"}],
  "excluded_executables": ["MyGameUpdater.exe", "*CrashReporter*.exe"],
  "excluded_paths": ["D:\\StandaloneGames\\Utilities"]
}
```

`path` accepts a game directory or an exact executable. The dashboard saves an exact executable for manually added games. Avoid broad roots such as `C:\\`,
`Program Files`, or a folder containing unrelated applications. `game_roots` treats each
child directory as a game; installed folder contents are not recursively scanned.

Launcher clients, common installers, crash reporters, Lossless Scaling, Wallpaper Engine,
and known anti-cheat services are excluded by default. Unusual helpers need explicit exclusions.
Unknown configuration keys are errors so a misspelling doesn't silently change behaviour.

All timing values must be finite, respect their documented minimums, and be at most 86400 seconds (one day). Observation mode refuses manual restore and round-trip verification. Existing recovery is protected against game removal/exclusions for GUI, automatic and CLI restore. Visual notifications and sounds have separate saved preferences. With visuals enabled, Windows owns the sound; sound-only mode uses one system sound. Windows may suppress delivery.


`appearance` accepts `"system"` (default), `"light"` or `"dark"`. Existing version-3 settings without this field follow Windows. Advanced settings saves the preference for the dashboard and tray menu; high contrast takes precedence. The setting does not change provider control or recovery.
