# Changelog

## 2.11.2 - 2027-01-01

- **Off** and **Ignored** games no longer keep AI paused. They never started a pause, but one that was already there, for example for another program, a manual pause or the same game before you turned it Off, lasted until the game closed. Now AI returns after the usual restore delay while such a game runs, and the model then shares GPU memory with it. An **Ask** game without an answer is treated the same way.
- **Resume AI** asks for confirmation only when a game that pauses AI is running. Test round-trip still needs every recognized game closed.
- The dashboard says what On, Off and Ask do, and shows a running game that is set to Off as **auto pause off**.

Covered by automated tests, not yet tried with a real game.

## 2.11.1 - 2026-12-23

- When a Basalt server cannot load its model after a pause, GamePause now says why if the server tells it, for example how much GPU memory is missing, and where the server's log is. It used to say only that the server reported an error.
- The Activity page shows a failure once. **Recent events** lists only what changed, without repeating the whole status each time.
- **Open server log folder** on the Activity page, when GamePause starts a server.

The new message was tested with a simulated server, not with a real failed load.

## 2.11.0 - 2026-12-23

**Stop AI for updates** in the tray menu and on the dashboard. A normal pause only unloads the models of LM Studio, Ollama and a Basalt server held through its API; the programs keep running and lock their files. The new command pauses AI as usual and then [closes those programs too](https://github.com/Vkuparin/gamepause-for-local-ai/blob/main/docs/USAGE.md#stopping-ai-for-updates), so that you can update them. They stay closed until you choose **Resume AI**, also after a restart of GamePause or Windows.

- LM Studio, Ollama and a Basalt server that GamePause starts come back on **Resume AI**. A Basalt server that you started yourself is stopped, but you start it again yourself.
- After such a stop, GamePause accepts a new version of a custom engine's program or of the Hermes engine when it restores AI. Changed model files are still refused.
- `status.json` has the new field `stopped_for_update`.

Tested with a real Basalt 0.10.0 to 0.11.0 update. LM Studio, Ollama, custom engines and Hermes were tested only as simulations. See [what has been tested](https://github.com/Vkuparin/gamepause-for-local-ai/blob/main/docs/VALIDATION.md).

## 2.10.0 - 2026-12-22

GamePause can now [start a Basalt server and keep it running](https://github.com/Vkuparin/gamepause-for-local-ai/blob/main/docs/USAGE.md#starting-the-server). This is off by default. Without it, GamePause works as before.

- **Start and restart:** choose your start script under **Advanced > Basalt > Start the server automatically**. GamePause starts the server when no game runs and nothing keeps AI paused, and starts it again if it ends. After failed starts it waits longer each time, up to 10 minutes. A server that already runs is used as it is.
- **Games come first:** if a game starts while the server is still loading, GamePause stops that start and tries again after the game. Once the server has answered, it is only paused through its API.
- **Conditions:** you can require a minimum of available memory and set a maximum for GPU memory already in use. They are checked only before a start.
- **Closing programs for memory:** you can list programs that GamePause may close, one at a time, when a start lacks only memory. Forcing a program to end is a separate choice for each one, because it can lose unsaved work.
- **Status:** the dashboard and `--hold-status` show whether the server is running, starting, waiting and for what, or backing off after a failure. The hold interface version is still 1.

**Fixes**

- A Basalt server that had not loaded a model since it started could not be paused. GamePause reported that Basalt did not name its version.

**Before you go back to an older version:** once you have used the new settings, GamePause 2.9 and older refuse the settings file. Clear and turn off that section first. If you never use it, nothing changes in the file.

Starting, stopping a start, retrying and pausing were tested with a real Basalt 0.10.0 without a loaded model. Not tested with a real server: freeing the memory of a loaded model, releasing the server after a pause, and closing real programs for memory. See [what has been tested](https://github.com/Vkuparin/gamepause-for-local-ai/blob/main/docs/VALIDATION.md).

## 2.9.0 - 2026-12-22

The [shared hold interface](https://github.com/Vkuparin/gamepause-for-local-ai/blob/main/docs/HOLD-INTERFACE.md) can do more for programs that share the GPU with local AI. Everything is optional, the interface version is still 1, and existing programs keep working unchanged.

- **One engine at a time:** each engine in `status` has `paused_verified`, so a program that needs only one engine out of the way no longer waits for an unrelated one that failed.
- **How busy Basalt is:** `status` shows running and queued requests, idle time and a request counter for a Basalt server controlled through its API. `acquire` accepts `min_idle_seconds` and refuses while the server was used more recently. GamePause asks the server only while a program uses the interface. Requests that Basalt refuses during a pause are not counted, because Basalt does not report them.
- **Only if free:** `acquire` accepts `if_unheld` and refuses while a game runs, or while you or another program keeps AI paused.
- **Moving a hold:** `renew` can change the hold's process and reason, so a launcher can hand it to its worker without a second hold.
- **Recognizing holds:** `acquire` returns a public `hold_id`, and `status` lists each hold's `id` and `pid`.
- **Game names:** `status` lists the running games.
- **Faster return:** `release` accepts `fast_restore`, which skips the restore delay if no game or manual pause was involved.
- The `--hold-*` switches have matching options: `--if-unheld`, `--min-idle`, `--pid` and `--reason` on renew, and `--fast-restore`. A refused command also prints the error code.

Tested with automated tests and stand-in servers, not with a real pause or a real Basalt server. Settings, recovery and saved hold formats are unchanged.

## 2.8.2 - 2026-12-22

**Fixes**

- `--hold-acquire --wait` could report success after its own hold had expired or been ended, if AI was paused for another reason. It now confirms that the hold is still active before it returns, and the hold's time starts again at that point. The error messages say whether the hold was released, had already ended or may still be active.
- **Test round-trip** for a custom engine or Basalt could stay on "Processing request..." or show an older result.
- Waiting for a server to finish its work was reported as a failed command.
- An invalid value in **Advanced** could make a background refresh throw away your unsaved edits, and a Basalt API key that was typed but not saved was lost when you switched pages. Both are now kept.
- **Back to games** discarded unsaved edits without asking. It now asks first, as Escape does.
- If a save was refused, the edits were no longer marked as unsaved. They now stay marked until a save succeeds.
- Moving through a long game list with the arrow keys lost the selection at the edge of the visible rows. The list now scrolls with it.
- Escape in an open menu also closed the page behind it.

**Dashboard**

- A pause held by another program names that program in the status card.
- All pages in **Advanced** fit on one row at the default window size. Fields are larger and have clearer labels, and time settings show their unit.
- Failure messages have a **Dismiss** button.
- The empty space above the status title is gone, and several messages are in plainer language.

Tested with automated tests, stand-in servers and off-screen rendering. No real pause, AI server or game was used, and the dashboard was not checked on a physical display. Settings and recovery formats are unchanged.

## 2.8.1 - 2026-12-20

- Basalt has its own page under **Advanced > Basalt**, beside LM Studio, Ollama and Hermes. Turn it on, enter the server's address and API key, and save; the key is encrypted when you save. Servers set up in 2.8.0 appear there unchanged. **Custom engines** now lists only engines that GamePause stops and restarts.
- The status card shows Basalt after Hermes, with **Ready** or **Not running** while idle. GamePause reads that from Windows' list of listening ports and does not contact the server.
- **Test round-trip** and **Check enabled providers** now include Basalt.
- A new API key can be saved while a pause is in effect.

Tested with a stand-in Basalt server and off-screen rendering, not with a real Basalt server or on a physical display.

## 2.8.0 - 2026-12-19

- Control Basalt 0.10.0 or later through its own HTTP API. GamePause asks the running server to unload and refuse new requests, confirms that nothing is loaded, and releases it after the game. The process is never stopped or started, and a failed request never falls back to stopping it. Add it under **Advanced > Custom engines** with the server's address and API key. Stopping and restarting the Basalt process remains available as a separate choice for older versions.
- While a game runs, GamePause checks the hold on every tick. If the server restarted or something released the hold, it logs the gap and pauses again at once. A server that another controller already paused is neither paused nor woken.
- Add a [shared hold interface](https://github.com/Vkuparin/gamepause-for-local-ai/blob/main/docs/HOLD-INTERFACE.md). Other programs of the same Windows user can see whether GamePause manages the inference engines and whether they are paused, and can hold them paused while they need the GPU. **Resume AI** ends those holds.
- Fix a pause being reported as incomplete for one check when a game started just as a restore was about to begin.
- `status.json` adds `external_holds` and `hold_interface`.

Tested with a stand-in Basalt server that follows the 0.10.0 API, not with a real Basalt server, a real game session or the dashboard on a physical display. Settings remain version 5 and the recovery envelope version 3. Older builds refuse settings that contain a Basalt API profile, so finish pending recovery and remove that profile before downgrading.

## 2.7.1 - 2026-12-09

- Fix GamePause getting stuck on Xbox game discovery when Windows AppX (`AppXSvc`) stalls or times out. Package discovery now reads installed AppX manifests directly from the registry instead of spawning PowerShell.

## 2.7.0 - 2026-12-07

- Add custom local inference engine support under **Advanced > Custom engines**. Configure up to eight local servers launched by your own `.bat`, `.cmd`, `.ps1` or `.exe` launcher, identified by exact executable file identity and guarded by shared cross-process executable and endpoint claims.
- Support optional loopback busy (`json_all_zero`) and readiness (`http_status`, `json_equals`) HTTP probes with per-user DPAPI-encrypted Bearer tokens, plus verified multi-process tree handling (same-tree root collapse, descendant-owned listener verification, and opt-in **Also stop verified child processes** leaf-to-root termination under `TerminateProcess`).
- Add read-only **Check configuration** (with an allowlisted **Copy diagnostic summary** containing no paths, tokens, commands, HTTP bodies, PIDs or ports) and confirmed live **Test pause & restore…** scoped to a single enabled custom engine.
- Include an **Experimental** Basalt preset pre-populated with live-verified Basalt `v0.7.0` read-only probes (`GET /v1/status` concurrency counts and `GET /health` HTTP 200), leaving stop method, descendant termination, acknowledgments and enablement off until explicitly chosen.
- Publish `pending_providers` (`[{id, kind, pause_complete, restore_complete}]`) in `status.json` alongside the stable top-level status keys so external supervisors and diagnostics can see per-provider recovery immediately on startup and in observation mode without leaking secrets or paths.

Validated with 459 library tests, 10 CLI integration tests, formatting, Clippy, and an authorized live Windows 11 / RTX 5090 acceptance run against Basalt `v0.7.0` (`Qwen4-35B-A3B-NVFP4.basalt`) covering concurrent busy-defer, 4-process tree pause freeing ~22 GiB VRAM, synchronous `.bat` restore and post-restore inference, mid-game restart reconciliation, tampered launcher refusal and recovery, absent-before-game isolation, and foreign port-conflict refusal. Basalt `v0.7.0` support is force-only (`TerminateProcess` + `stop_descendants: true`) because it has no verified graceful Windows shutdown route; force termination does not flush in-memory conversations or KV cache. Multi-model swaps, active vision sidecars (`basalt-vision.exe`), PowerShell/stop-script deployments, Windows 10, sleep/reboot, installer upgrade and physical dashboard UI inspection were not exercised live. Settings remain version 5 and recovery remains envelope version 3 (up to 12 provider obligations); complete pending custom-engine recovery before downgrading to older builds.

## 2.6.2 - 2026-12-05

- LM Studio detection now tolerates non-JSON text around the `lms` CLI JSON output. A warning line, update notice, ANSI colour code or blank line before the payload used to fail the strict parse and hard-fail detection and pausing with a bare error like `expected value at line 2 column 1` (issue #4). The first complete JSON value is now recovered from noisy output; clean output parses exactly as before, and output holding no JSON at all now reports a short self-describing excerpt instead of a cryptic parse position. The original report could not be reproduced on LM Studio 0.4.30, so upgrading LM Studio remains the first step when detection fails.

Validated with unit tests covering noisy, decoy-brace, trailing-text and empty `lms` output plus the full quality gates. The LM Studio 0.4.29 build from the report was not available for a live retest. Settings and recovery formats are unchanged.

## 2.6.1 - 2026-10-18

- Fix manual pause when Hermes's messaging gateway owns its managed router. Keep native runtime-only control when available; otherwise securely capture the verified gateway's restart details, close it for the pause, and reopen it after restoring the runtime and models. Each stop/start has a separate recovery checkpoint. Keep Hermes Desktop open for native runtime control. Closing the gateway suspends messaging and background tasks until it returns.
- Enable Hermes on fresh installs and when migrating pre-Hermes settings. Keep existing version-5 provider choices, including saved opt-outs.
- Shorten the Ollama and Hermes settings pages, move detailed restoration notes into expandable help, widen the Hermes path field and give settings pages separate scroll positions.

A live gateway-fallback replay passed: the runtime was disabled and gateway/engine absence verified during a harmless registered process, then the gateway and captured model returned automatically, original preferences/context matched and recovery cleared. Initial attempts exposed delayed worker exit, exited-process enumeration and mutable startup environment handling; these were fixed before the passing replay. Physical UI acceptance and installer upgrade remain untested. Native-only pause/restore evidence from 2.6.0 remains limited to that tested topology. Restore pending AI before downgrading; older versions cannot read gateway-fallback recovery.

## 2.6.0 - 2026-10-15

- Hermes is a main provider beside LM Studio and Ollama. Enable it under **Advanced > Hermes** to pause its verified managed local runtime while gaming, leaving Hermes open. GamePause records recovery before using Hermes's native off switch, then restores the runtime and captured local model content, live context and supported load fields. A Hermes-only setup needs no LM Studio installation.
- The dashboard fits three main providers and Other AI apps, with stable provider order, a Hermes settings page, read-only diagnostics and provider-scoped round-trip verification.
- Settings migrate to version 5 with a byte-identical version-4 backup and Hermes disabled. Recovery stays at envelope version 3 and accepts four provider kinds. Original Hermes evidence remains unchanged through retries and partial failures.

A live native pause/start/model replay passed with Qwen3.8-27B-UD-Q4_K_M on CUDA llama.cpp b11370. The runtime returned enabled, the model returned with its original 147456-token live context and supported fields, saved preferences matched, and recovery cleared. The check also exposed and fixed retained exited-process handles and asynchronous model readiness. Multi-model replay, mixed live providers, sleep/reboot, installer upgrade and physical/accessibility UI checks remain untested. Hermes support currently targets a local default-profile backend; cloud, remote and independently managed servers are excluded. Conversations, KV cache and idle timing are not restored. Restore pending AI before downgrading; older builds cannot read version-5 settings or Hermes recovery.

## 2.5.3 - 2026-10-12

- Advanced > Ollama has an opt-in **Prevent Ollama from reloading models while gaming** setting. For verified Windows Ollama Desktop 0.40.3, GamePause unloads models, closes Desktop and its managed server, then restarts it in hidden mode and restores supported models after gaming. Requests arriving during shutdown may be canceled. Unknown versions and unsupported installations keep ordinary model unloading; external restarts are left alone.
- Desktop recovery keeps encrypted startup evidence, original executable hashes and process identities in the existing journal. Separate checkpoints cover shutdown, restart and verification. Replaced executables, changed server configuration, unrelated servers and partial failures retain recovery. Desktop is rechecked after a failed model restoration before retrying loads.

Validated with 337 library tests and nine CLI integration tests, formatting and Clippy. Live Ollama 0.40.3 checks covered native shutdown/restart, persisted model recovery, active inference, external restart reconciliation and a harmless custom-game scanner/engine cycle. Original residency was restored. The model check used one small local GGUF completion model with context 4096 and indefinite keep-alive. LM Studio and generic process behavior were checked with fixtures; live mixed-provider recovery, Windows reboot/sleep and installed-app upgrade were not exercised. Settings remain version 4 and recovery envelope version 3; opt-in Ollama captures use guarded snapshot version 2, and ordinary captures retain version 1. Restore pending AI and turn the new setting off before downgrading.

## 2.5.2 - 2026-10-07

- LM Studio accepts an already-loaded copy of the same model and quantization, even under another instance name or with different settings. Duplicate saved instances do not force another copy. If the loadout differs, a Cancel-default prompt offers to unload current models and restore saved models, with a fresh check before every confirmed unload.
- Logs now use a `logs` subfolder, dated filenames, daily and 1024 KiB size rotation, and retention of the 10 newest managed files. Activity opens that folder and reads the latest log. Repeated countdown messages are omitted.

Validated with 320 unit tests and 9 integration tests using isolated fixtures. Live provider operations and the installed app upgrade have not been exercised. Settings and recovery formats are unchanged.

## 2.5.1 - 2026-10-07

- LM Studio recovery refuses to load a second copy when the saved instance is missing but the same model is already resident under another identifier. Conflicting copies and idle TTL mismatches retain recovery and stop automatic retries until **Resume AI**. Independent healthy models and providers can still finish recovery.
- Other apps are stopped one process at a time behind saved checkpoints. GamePause checks creation time, executable path and start details before stopping; new or changed instances without a matching saved relaunch command are left running. Inaccessible or incomplete process inventories hold recovery. Drive-root working folders are preserved, including older saved captures.
- An **Ask** answer applies only to the game instances shown in the prompt. Another Ask game or a relaunched instance needs a new answer.
- Executable-icon work uses bounded queues and uploads, and evicts one old cache entry at a time. Gameplay suggestions, Ask prompts and provider visibility changes now request dashboard updates.
- Worker logs identify the build version and process ID. Activity shows the running build, process ID, data folder and log-write failures.

Validated with automated mock-provider, process, recovery and UI-state tests. The reported restart/Hermes scenario was investigated through existing logs, without controlling live models. The new behavior has not been live-tested with LM Studio, Ollama, real llama.cpp or KoboldCpp; sleep/wake and Windows 10 remain untested. Settings and recovery formats are unchanged.

## 2.5.0 — 2026-10-07

- No change in behavior. The source was reorganized into smaller files, and a test that failed by chance about once in thirty runs was fixed.
- README screenshots and the recording were retaken with this version.

Checked on one Windows 11 PC with a real game: LM Studio (one 27B model) and Ollama 0.40.0 (one small model) paused and restored, the Ollama model with the keep-alive time it had left. Not yet tested: sleep and wake, uninstalling, a real Ollama reload slower than ten seconds, real llama.cpp or KoboldCpp, the Scoop manifest, and Windows 10.

## 2.3.0 — 2026-10-07

- GOG games are found automatically, whether they were installed through GOG Galaxy or with a GOG offline installer. DLC is not listed as a game of its own.

Checked on one Windows 11 PC with two games installed through GOG Galaxy, one of them with DLC. Not yet tested: a game installed with a GOG offline installer.

## 2.2.1 — 2026-10-07

- Task Manager and the program file's properties now show **GamePause for Local AI**. They still showed the old name, GamePause for LM Studio.

Nothing else changed since 2.2.0, and what was not yet tested there is still untested.

## 2.2.0 — 2026-10-07

- A closed LM Studio is no longer started when a game launches. GamePause used to ask LM Studio's command-line tool what was loaded, and that tool starts LM Studio in the background when it is not running. LM Studio is now left alone while it is closed and owes no restore.
- Opening GamePause from the tray, the shortcut or the resume prompt now brings back a minimized window. A fullscreen game minimizes the dashboard, and a minimized dashboard used to ignore the request, so nothing appeared.
- **Ask** games: the prompt has **Always pause** and **Never pause**, which remember the answer by setting the game's rule to On or Off.
- Xbox game folders are looked for every five minutes on fixed local disks, instead of every 30 seconds on every drive letter, so network and sleeping drives are no longer touched.
- A command that starts another program no longer makes GamePause wait for that program: the first LM Studio command after LM Studio was closed used to time out after 25 seconds.
- The memory-freed line in the status card lines up with the text below it.
- The worker log records a game-list refresh only when the list changed.
- Scoop bucket in this repository: `scoop bucket add gamepause https://github.com/Vkuparin/gamepause-for-local-ai`, then `scoop install gamepause`.
- README: how GamePause fits always-on assistants such as Hermes Agent and OpenClaw.
- Diagnostics no longer probe AI apps with default settings when the data folder path is not a folder.
- The memory-freed line is shown only while AI is held paused, not during the restore.

Checked on one Windows 11 PC with a real game: LM Studio (one 27B model) and Ollama 0.40.0 (one small model) paused and restored, and the dashboard opening over the fullscreen game. Not yet tested: sleep and wake, uninstalling, a real Ollama reload slower than ten seconds, real llama.cpp or KoboldCpp, the Scoop manifest, and Windows 10.

## 2.1.0 — 2026-10-07

- The app is now called **GamePause for Local AI**, in the window title, installer and Start menu, and the repository moved to `gamepause-for-local-ai`. The program file, install folder and data folder keep the name GamePause, so settings and pending recovery carry over.
- The status card lists only the AI apps this PC has: LM Studio when it is installed, Ollama when it is installed or running. An app you do not use no longer gets a line.
- A listed app that is closed reads **Not running**. **Ready** used to appear for LM Studio and Ollama even when neither was running; it now means the program is running and will be paused when a game starts. This is read from the running-process list; the apps are still not contacted while idle.
- `GamePauseCLI.exe` is no longer part of the download, and its `--status` and `--games` scripting commands are removed. Diagnostics and the round-trip test are in **Advanced**. `GamePause.exe --restore` retries a pending restore when GamePause is not running and reports the result in a message box.
- Ollama 0.40.0 is tested alongside 0.35.1: a live pause and restore of one small model passed on both with this build. The longer reload limit from 2.0.1 is now also covered by an automated slow-server test; a real reload slower than ten seconds has still not been observed live.
- README: a table of the LM Studio and Ollama versions GamePause was tested with.
- Old planning and review documents moved to `docs/history` and are no longer packaged.
- Releases are built and published by the tag workflow, with this changelog section as the release notes.
- Upgrading from 2.0 keeps settings and the sign-in startup entry, replaces the Start menu shortcuts with ones under the new name, and removes files that are no longer shipped.

Checked on one Windows 11 PC: a silent upgrade from 2.0.1, and a full pause and restore of LM Studio (one 27B model) and Ollama 0.40.0 (one small model) around a real game. Not yet tested: uninstalling, the installer's interactive pages, sleep and wake, a real Ollama reload slower than ten seconds, real llama.cpp or KoboldCpp, and Windows 10.

## 2.0.1 — 2026-10-06

Fixes

- Ollama: a model reload is allowed up to five minutes instead of ten seconds. Larger models could fail to come back after gaming, because the load request timed out and Ollama abandons a load whose client disconnects. Covered by fixtures; not yet confirmed against a live Ollama.
- The tray icon is red when GamePause needs attention. It was blue, almost the same as the idle icon.
- **Running apps > More... > Ignore executable** now stops that program from triggering a pause for launcher games too. Entries ignored this way with 2.0.0 are not converted: remove them under **Ignored** and ignore the executable again.
- **Pause AI for this game** can no longer be lost when it is clicked while GamePause is busy, and it reports its result like other commands.
- Waking the PC from sleep and starting GamePause no longer raise an error notification. A failed pause or restore, saved AI found waiting after a restart, and game detection that stays unavailable for about 20 seconds still do.
- Unsaved Advanced edits are kept when another setting is saved or the game list refreshes; before, a typed shortcut or endpoint could vanish within 30 seconds. Escape in Advanced asks before discarding unsaved edits. Ollama settings use the same **Save settings** bar as the other pages.
- Resuming from the tray during a game opens the dashboard with the data folder in use instead of the default one.
- A restart with saved AI waiting says so, instead of "pause was incomplete".

Changes

- `--status` also reports other AI apps as `provider.process.*` lines, after the existing lines.
- Worker log lines start with the local date and time instead of Unix seconds.
- Other AI apps: a console program that has no window to close is ended at once instead of after a three-second wait.
- The window title and help text say **GamePause**; wording that still described the round-trip test or a pending restore as LM Studio only is corrected, and references to the removed **Locate lms** control now point to **Advanced > LM Studio**.
- Less background work: process matching no longer allocates for every process and game on each scan, settings are compared without serializing them, the tray icon is updated only when it changes, Steam manifests reuse one compiled parser, and a missing LM Studio CLI is searched for every 30 seconds instead of every two.

## 2.0.0 — 2026-10-06

- Make Ollama a regular provider, enabled by default and tested against a live Ollama 0.35.1 installation; other versions are unverified. If Ollama is not running, GamePause reports **Not running** and does nothing. The opt-in dialog and experimental labels are gone.
- Settings move to version 4. Version-3 files migrate on startup with a `config.v3.backup.json` copy; their Ollama entry is switched on once, and turning it off afterwards is kept. Older builds cannot read version-4 settings.
- Accept local GGUF models that advertise `completion` together with other capabilities such as tools, thinking or vision. The earlier completion-only rule refused common models and unloaded nothing.
- Freeze the keep-alive timer while paused: models come back with the time they had left when the game started, and indefinitely loaded models come back indefinite. Earlier journals keep the previous rule.
- Unload every local Ollama model for gaming. Models outside the restore subset, such as embedding models, are unloaded without reload and named in the provider status.
- Status messages name the enabled provider instead of always saying LM Studio.
- A missing AI app is no longer an error: LM Studio that is not installed reads **Not installed** and is skipped, and a closed LM Studio no longer raises the attention state while idle.
- When a game starts and no models were loaded, the status says nothing was paused, and no success notification is sent.
- Point out fullscreen programs that look like games GamePause does not know, with **Add as game** and **Not a game**. A suggestion only: AI is never paused for them until you add them.
- Other AI apps: choose a program file (for example `llama-server.exe` or `koboldcpp.exe`) to stop for gaming and start again afterwards, with a per-app relaunch switch and the start command encrypted for the Windows account. Not yet tested with those tools themselves.
- Optional system-wide shortcut that toggles Pause AI / Resume AI; none is set by default.
- Per-game rules: besides On and Off, a game can be set to **Ask**, which keeps AI running and offers **Pause AI for this game** in a notification and the dashboard.
- Show roughly how much model memory a pause freed, in the status, the dashboard and the pause notification.
- **Test round-trip** and `--verify` now test Ollama after LM Studio and report its steps.
- Clicking **Activity** a second time closes the Activity log.
- The owner requested publication. No owner test report for this build was supplied. LM Studio and Ollama 0.35.1 were exercised live on one PC with a stand-in game; the dashboard was checked only through rendered fixtures, the process provider only with stand-in programs, and game suggestions and the ask prompt were not exercised against real games. See [Acceptance](docs/ACCEPTANCE.md).

## 1.7.0 — 2026-10-06

- Slim the tray menu to quick controls: a two-row state header using the dashboard's short wording, the automatic-pausing toggle, **Pause AI**, **Resume AI**, **Open GamePause** and **Quit**. The menu no longer grows when Advanced is shown.
- Remove from the tray the version row, provider/next-step/reason lines, last command feedback, **Refresh games**, provider details, diagnostics, **Test round-trip**, the logs folder and the startup toggle. All remain in the dashboard.
- The owner requested publication. No owner test report for this build was supplied; the new menu was not viewed on a desktop before release, and no new live provider, installer or physical accessibility coverage is claimed. See [Acceptance](docs/ACCEPTANCE.md).

## 1.6.0 — 2026-10-06

- Restyle the dashboard after the three state mockups: blue **AI RUNNING**, orange **AI PAUSED**, yellow **LOADING** and red **AI NEEDS ATTENTION**, with a glowing state ring, a state-colored main button, attached tabs, a tinted title bar (Windows 11) and a state-colored window icon. Light and high-contrast modes are kept.
- Shorten status text. Every worker state folds into one of the four looks; provider lines read **Ready**, **Pausing AI**, **Models unloaded successfully**, **Resuming AI** or **Models restored**. Idle model residency is still not polled.
- Show each game's own executable icon, loaded only while the dashboard is open through a bounded lookup, and GamePause's own launcher marks. No artwork is downloaded and no vendor logos are bundled.
- Remove the Status column, make table columns sortable, and move Refresh to Advanced > Detection (it stays in the tray menu).
- The installer now starts GamePause in the system tray instead of opening the dashboard, and its texts say so.
- The owner requested publication. No owner test report for this build was supplied, and no new live provider, installer or physical accessibility coverage is claimed. See [Acceptance](docs/ACCEPTANCE.md).

## 1.5.0 — 2026-10-05

- Replace the dashboard with Rust-native eframe/egui, matching the charcoal/orange mockup with a concise status hero, searchable game/application tables and selected-entry cards.
- Group Advanced settings and use themed Add, Rename, Remove, gameplay Resume, live verification and experimental Ollama dialogs. Preserve worker commands, saved settings and recovery safety checks.
- Add bounded Activity history, detailed status/diagnostics and five-second success feedback. Retain actionable failures. Use shared vector icons, Windows/bundled fonts, responsive layouts and DPI scaling.
- Keep the native tray and CLI. Closing the dashboard releases its renderer; Quit retains pending recovery. The owner confirmed the app works and approved publication; no new live provider compatibility or physical accessibility coverage is claimed.

## 1.0.0 — 2026-10-05

- Add state accents, colored game pausing words, feedback below help and a version footer. Add a saved Appearance choice for the dashboard and tray menu. Fix dark button hover, Advanced scrolling and stale group backgrounds after switching to Light; clarify the gameplay Resume warning.
- Fix dashboard group boxes covering buttons, checks and tabs. Hide window/text scrollbars when content fits and remove frames around read-only summaries. Consolidate the tray/dashboard action as Resume AI, which releases the manual hold and resumes saved AI immediately; gameplay still requires confirmation.
- Show detected games, enabled-provider outcomes, reasons and next steps in the core dashboard and tray. Share guarded Pause/Resume availability and persistent command feedback.
- Confirm immediate restoration during gaming for the listed live process instances, with separate optional Ignore choices. New games, relaunches, unknown detection and app restart revoke that approval.
- Persist default-off Advanced visibility, independent notification/sound choices and selected custom-game removal. Use one sound source and coalesce delayed success notifications.
- Add resizable native layouts, measured DPI captions, keyboard help, tooltips and dark dashboard drawing with system-color high-contrast fallback. Preserve native control classes and input handling.
- Migrate settings and recovery to guarded version-3 formats with byte-preserving older-file backups. Retain original LM settings/server state, independent provider recovery and atomic intent before mutations.
- Add off-by-default experimental Ollama control for supported local GGUF completion models, verified identity/context and remaining finite observed residency deadlines. No live compatibility is claimed; unsupported capabilities/options remain refused.
- Keep periodic detection independent of blocked control, refuse competing provider ownership, add read-only Advanced diagnostics and preserve existing CLI fields with provider-qualified evidence.
- Reconcile power events with fresh discovery/process evidence and a new full recovery delay. Preserve manual holds and original recovery data.

The owner reported human tests passed and approved publication on 2026-10-05. The reviewed installer and ZIP are published unchanged. [Acceptance](docs/ACCEPTANCE.md) records their hashes and evidence limits. Further UI and UX improvements are planned for later versions.

## 0.3.5 — 2026-10-04 (stabilisation preview)

- Make release discovery panics recoverable with unwinding; bound launcher metadata/nesting and contain native callback panics. Add a production-profile panic regression.
- Journal round-trip verification before unloading, recover other models after partial failures, retain unresolved recovery, and preserve initially stopped/nondefault-port server state. Validate snapshots before mutation.
- Guard verification against games, observation/manual pause, discovery errors, and pending recovery; confirm disruptive GUI tests and reject duplicate requests. CLI restore uses remembered games even after removal/exclusion.
- Refuse CLI verify while the GUI owns the lock, reject conflicting commands, distinguish live status from stale files, and escape line delimiters/backslashes. Games remain a cached inventory.
- Return independent doctor probes even when CLI/configuration/data-directory checks fail; doctor never changes model/server state. WS compatibility is unknown if it cannot be checked safely.
- Log actual configuration/load/restore checks from normal and diagnostic paths, with instance identifiers and an accurately labelled cached CLI version. Bound WS operations and subprocess pipe completion; drain and report oversized output.
- Notify pause/restore only on completion, keep pending recovery visible during countdown, scale fonts/list rows/drawing offsets across DPI, and cache fonts until child windows are destroyed.
- Use the Windows app-theme preference for caption colour, follow theme changes, and respect high contrast. Full dark client controls and an embedded doctor view are explicitly deferred. System notification sounds are currently always enabled.
- Refresh preview/docs/installer version and omit internal review/plan files from release documentation bundles. Schema-2 recovery and existing settings remain compatible.

### Validation limits
- Local automated, CLI process, release panic, and interactive popup/DPI checks are recorded in `docs/VALIDATION.md`. Live v0.3.5 LM Studio/gameplay and installer upgrade validation are still required before publication. Historical v0.2.0 performance measurements have not been relabelled.

## 0.3.0 — 2026-10-04 (preview)

### Resilience
- Degrade instead of dying when the data directory is temporarily unavailable; recovery state is preserved and control resumes when the path is writable again.
- Contain a panicking game-discovery adapter behind the last-good inventory, so a single bad launcher can no longer take down detection.
- Log uncaught panics to the local `gamepause.log` (best-effort, local-only) and surface an explicit "Restore failed — AI not restored, click Restore" status while keeping the recovery journal intact and resumable.

### UX and native polish
- Per-Monitor v2 DPI with `WM_DPICHANGED` relayout, so the dashboard stays crisp and unstretched across mixed-DPI multi-monitor setups.
- Follow the Windows theme: DWM dark caption for the window and tray-anchored panel, and control colors taken from classic system brushes; full dark client rendering remained incomplete.
- **Status dots in the games list** — a colored dot per row: green = running, amber = automatic pausing off, gray = idle — so the per-game state reads at a glance as well as in the row text.
- Group-box sectioning (Games / Settings / Actions) and a tighter, single-source-of-truth layout grid.
- State toasts plus a system sound on pause, restore, and failure.
- Tray icon now reflects state — idle, paused, and attention.
- Usage-path fixes and expanded acceptance tests.

### Development and scripting
- **Test round-trip (verify AI):** run the full capture → unload → confirm-server-emptied → restore → field-compare cycle on demand from the dashboard, the tray, or `GamePauseCLI.exe --verify`, and see which step failed.
- **Diagnostics core:** a structured doctor report (LM Studio version, server state, loaded models, data-dir writability) backing CLI output; an embedded dashboard diagnostics view remained incomplete.
- **Stable CLI output for scripting:** `--status` (key=value state) and `--games` (name / launcher / path), plus `--doctor` and `--verify`; the read-only commands work while a GUI instance is running.
- **Per-capture/restore WS logging:** CLI verification stage logs record the CLI version (actual WS instrumentation was completed in 0.3.5) and a `success` or `failed:<field>` line (naming the diverged field) to the local log.

### Documentation
- README "Recovery" section: what to do if GamePause disappears mid-pause — relaunch it and the restore resumes.

### Deferred to a follow-up
- CI for the interactive popup-reentrancy test (Windows runner only); kept as an ignored local test for now.

## 0.2.0 — 2026-10-03 (preview)

- Enable automatic pausing by default and migrate the old observation/active setup.
- Add an on-demand native dashboard with searchable games, running-app registration, executable browsing, ignore/enable controls, and live settings.
- Open the existing dashboard when launched again; keep sign-in startup quiet in the tray.
- Discover new games automatically, request early Steam metadata refresh for unfamiliar processes, and remove broad library-folder classification.
- Exclude known background utilities from the game inventory.
- Stay running when the LM Studio CLI is unavailable and retry control automatically.
- Handle an initially stopped HTTP server during capture and preserve its original state through recovery.
- Preserve pending recovery when automatic pausing is switched off.
- Remember session game paths through exclusions/removal and wait for initial discovery before recovering after a restart.
- Exclude REDlauncher prelaunch helpers and clear abandoned capture errors when a session ends without unloading.
- Expand regression tests and document the normal installed workflow.

## 0.1.1 — 2026-10-03 (preview)

- Fix a crash when the tray menu remains open through a status timer tick. Windows dispatches timer messages inside the popup menu; the UI now releases state borrows before native calls.
- Prevent nested tray clicks from opening a second menu.
- Add an automatic timer/menu regression test and a separate interactive Windows test for three popup openings, each spanning two timer callbacks.
- Upgrading preserves configuration, recovery state, and startup registration.

## 0.1.0 — 2026-10-03 (preview)

- First public release, implemented in native Rust for Windows x64.
- Steam, Epic, EA, Ubisoft Connect, Battle.net, Xbox, and custom installation discovery.
- Native process polling, executable path caching, and configurable exclusions.
- Dynamic capture and verified restoration of LLM and embedding instances with complete load settings.
- Server shutdown during gaming, exit grace period, multi-game sessions, retry backoff, durable recovery, and instance locking.
- Native tray controls, console diagnostics, startup at Windows sign-in, per-user installer, portable ZIP, checksums, and dependency licenses.
- Live Steam / Witcher 3 validation and documented resource measurements.

This preview uses LM Studio's internal control protocol. See the validation and troubleshooting guides for compatibility and recovery limits.
