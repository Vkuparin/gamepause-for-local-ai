# Usage and recovery

## Everyday use

Use your enabled providers as usual and load whichever models you want available after gaming. Keep LM Studio open if you use it. For Hermes, enable **Advanced > Hermes** and keep its local backend open; LM Studio can be disabled or uninstalled. Automatic pausing is enabled by default; there is no model-name list to maintain.

GamePause discovers Steam, Epic, GOG, EA, Ubisoft Connect, Battle.net, and Xbox installations automatically. Small launcher inventories refresh every 30 seconds. A new unfamiliar process in a known Steam library requests an early metadata refresh. It does not classify arbitrary executables as games just because they are in that library. Xbox game folders and packages are looked for every five minutes while idle, on fixed local disks only; expensive refreshes defer during gaming.

When a recognized game starts, GamePause captures all loaded models and their settings before unloading. It uses the existing local server's port, or temporarily starts the server to capture settings and closes it again. The original server state is remembered. Known launchers, background utilities, installers, crash reporters, and anti-cheat helpers do not start gaming sessions.

Additional games share the original snapshot. Alt-tabbing keeps the session active. After the last game that pauses AI exits, the default 30-second delay starts. A new game cancels the countdown. Restoration checks the saved model identities and settings and returns the server to its original running/stopped state. If nothing was loaded, nothing is loaded afterward.

## Dashboard

Left-click the tray icon or open GamePause from Start. Closing the window leaves monitoring running in the tray. Right-click the tray icon for the current state and the quick controls: the automatic-pausing toggle, **Pause AI**, **Resume AI**, **Open GamePause** and **Quit**. Everything else is in the dashboard. **Quit** stops the watcher and keeps pending recovery.

The status card at the top always shows one of four states, each with its own color:

| State | Color | Meaning |
|---|---|---|
| **AI RUNNING** | Blue | GamePause is not holding AI paused. It is watching for games, or automatic pausing is off. |
| **AI PAUSED** | Orange | AI is paused for a game, by you, or until the resume delay ends. |
| **LOADING** | Yellow | GamePause is checking games, pausing, resuming or testing. The main button shows **Loading...** until it can be used again. |
| **AI NEEDS ATTENTION** | Red | Game detection failed, a pause or resume did not finish, or saved AI is still waiting to be restored. The line below says what to do. |

The window icon and title bar accompany the state; title-bar tinting needs Windows 11. Below the state, the card names the running game and gives one short line for each enabled provider, such as **LM Studio: Models unloaded successfully**. **AI RUNNING** and **Ready** mean GamePause is not holding AI paused. GamePause does not ask LM Studio which models are loaded while idle, so they are not a statement about loaded models. **Models restored** describes the last completed resume. Activity holds detailed status, command results, failures and a bounded history that lists only what changed while the window is open; clicking **Activity** again closes it. Worker logs are in the data folder's `logs` subfolder (normally `%LOCALAPPDATA%\GamePause\logs`). Activity shows the running build version, process ID and data folder, and reports worker-log write failures. New log lines include the build version and process ID, so old log entries can be distinguished from the current run.

**Games**, **Running apps** and **Ignored** use searchable tables. Each game has a platform and an automatic-pause checkbox; click a column heading to sort by it, and again to reverse the order. A running game is named in the status card and listed under **Running apps**. Selecting a row shows its path and contextual actions; **More...** contains custom Rename/Remove and Copy path.

Each game shows the icon of its own executable. Icons are read from disk only while the dashboard is open, for the rows on screen. For a game folder, GamePause looks for the executable in that folder and at most two folder levels below it; a game whose executable cannot be found or read shows a generic icon until it is seen running. No artwork is downloaded. Launcher marks in the Platform column are GamePause's own drawings, not vendor logos. PID is shown only when the existing recognized-game evidence supplies it; the general application inventory does not collect PIDs.

The window supports resizing, maximization and Windows DPI scaling. Compact widths hide the secondary platform column and move the primary action beneath the status. Long titles and paths have tooltips. Scrollbars keep content reachable in small windows. Tab/Shift+Tab moves focus, Enter/Space activates controls, arrows move table selection and keep the selected row in view, Escape dismisses dialogs and F1 opens keyboard help. In Advanced, Escape and **Back to games** return to the games; with unsaved edits they first ask whether to discard them. Gameplay Resume, removal and live verification require explicit confirmation; Cancel receives initial focus.

Choose **Appearance** in **Advanced > General** for **Follow Windows**, **Light**, or **Dark**. The saved preference also applies to the native tray menu. High contrast uses Windows colors. Successful command feedback disappears after five seconds; actionable failures remain visible and are recorded in Activity. Closing the window releases its renderer and leaves monitoring running in the tray. Reopening recreates the dashboard on its existing UI thread. Quit uses the existing watcher shutdown path and retains pending recovery.

- **Games:** search discovered installations, see the recognition source, and ignore or enable an entry. **Ignore** and turning **Auto pause** Off are the same. New recognized games are enabled automatically.
- **Running apps:** select a missed game and click **Add as game**. Accessible running applications are listed only while this page is open. Select the actual game executable, not a launcher. **More... > Ignore executable** stops that program file from pausing AI or keeping it paused, including one inside a launcher game's folder. An entry ignored this way with 2.0.0 had no effect on launcher games; remove it under **Ignored** and ignore the executable again.
- **Add game…:** browse for a standalone game's executable. Its full path is saved; the installation directory is not broadly classified.
- **More... > Remove:** removes only the selected game you added yourself. The confirmation names the game and defaults to Cancel. Launcher entries use Ignore instead. Failed saves leave the entry unchanged; removing a running game does not erase its pending recovery guard.
- **Ignored:** the games that are Off and the programs you ignored. None of them pauses AI or keeps it paused. Re-enable them here. Built-in launcher/helper exclusions remain automatic.
- **Advanced > Detection > Refresh game list**: request discovery immediately. Feedback reports queued work, completion, no changes or errors after the discovery result arrives. Repeated requests share the pending refresh. Routine use does not require it.
- **Automatically pause AI while gaming:** takes effect without restarting and is remembered. Turning it off does not discard captured models: an existing session waits for the games that pause AI to exit, then restores normally.
- **Advanced:** a saved page-visibility preference, initially off. Categories cover General, Detection, LM Studio, Ollama, Hermes, Basalt, Other apps, Custom engines, Recovery and Diagnostics. Settings include connection/delay fields, launcher roots and exclusions, read-only diagnostics, Test round-trip, logs/status folder and Windows startup. These tools are dashboard-only; the tray menu is the same whether Advanced is shown or not. Back to games leaves automation, providers and recovery unchanged.
- **Quit:** stops the watcher and retains pending recovery. Closing the dashboard alone keeps monitoring running.

Selected rows show their path and why they are recognized. Discovery and save errors appear in the window. A missing LM Studio connection retains models/recovery and is retried automatically.

Action feedback stays visible until another action replaces it. Timer updates and older command results do not replace it with a generic hint or an old test report. Settings appear as saved only after persistence succeeds. Cancelled pickers leave settings unchanged and report cancellation. Folder-opening and Windows startup failures also appear in feedback.

## Manual actions

Under Advanced settings, **Windows notifications** controls visual completion/failure messages and **Sound for notifications** controls their sound. With visuals enabled, Windows provides the only sound. With visuals off and sound on, GamePause uses one standalone system sound. Turn both off for silence. Windows may suppress visual notifications or sounds; the dashboard and tray remain the persistent state record.

Verified success messages use an initial two-second delay on the existing tray timer; this does not delay pausing or restoration. Rapid restore replaces a queued pause message. New work, partial failure or an old message after a stalled UI discards stale success. A failed pause or restore, and saved AI found waiting after a restart, are announced at once and coalesced through retries until a healthy state returns. Game detection that is unavailable is announced only after it has stayed down for about 20 seconds, so waking the PC from sleep or starting GamePause raises no error notification. These timing values are initial acceptance choices and may be adjusted after desktop testing. Delivery is not guaranteed over fullscreen games or with notification suppression enabled.

Advanced pages share one draft: edit any fields, then **Save settings**, or **Discard edits**. Switches that apply at once (startup, notifications, sound, appearance, a game's rule) leave unsaved edits in place, as does a game-list refresh. Under **Advanced > Recovery**, set how long to wait before AI resumes and before a retry, then use **Save settings**. **Advanced > LM Studio** contains the server address, CLI path with **Browse...**, control enrollment and captured-server preference. LM Studio enrollment and connection cannot change while its recovery is unfinished; restore that saved AI first. A completed provider can be disabled while another provider retains recovery. **Advanced > General** contains Windows sign-in startup, appearance and notification preferences. Diagnostics and Activity provide the logs folder; Activity opens the logs subfolder and can load up to 64 KiB of the latest worker log on request; its lines start with the local date and time (lines written before 2.0.1 start with Unix seconds). The tray retains its corresponding advanced tools. Failed saves retain previous settings; stale advanced actions are rejected when Advanced is hidden.

**Pause AI** creates a manual hold. **Resume AI** releases that hold and immediately resumes captured AI when recovery is pending. If nothing was captured, it simply releases the hold. A completed automatic pause disables redundant Pause; clicking Pause again cannot create or release a hidden hold. Capture, unload, restore and test operations disable incompatible requests in both the dashboard and tray. The worker checks requests again before acting.

**Resume AI** removes the delay when recovery is pending, detection has succeeded and no game that pauses AI is running. While one runs, **Resume AI...** opens a warning: restoring models can compete with the game for VRAM. Cancel is the default. Confirming restores immediately and temporarily overrides automatic pausing for the listed running game instances. A new game that pauses AI, a game relaunch, any approved game exiting, unknown detection, **Pause AI**, or restarting GamePause ends that approval. Pause creates a manual hold. Failed loads retain recovery; **Retry resume** uses the same approval while it remains valid.

The warning also offers a separate, initially unchecked **Ignore this game from now on** choice for each game. Only selected executable paths are saved. Saving exclusions and restoring AI have separate results: a failed preference save does not cancel your explicit restore choice. Ignoring a running game also ends its pause: AI returns after the restore delay, unless another game, a hold or your own **Pause AI** keeps it paused. CLI Restore follows the same rule. Test round-trip needs every recognized game closed, also those that are Off.

**Test round-trip** runs the capture, unload and restore cycle on purpose for every enabled AI app, LM Studio first and then Ollama, and reports each step. It requires confirmation and no running game or pending recovery.

The hint line under the state distinguishes a gaming pause, your own pause, the resume delay, waiting for a response to finish, and each kind of failure. A recovery journal alone does not mean AI has been unloaded, so unfinished recovery shows **AI NEEDS ATTENTION**, not **AI PAUSED**. Watching without a provider probe does not establish LM Studio availability. Partial failures retain recovery and never report a completed pause or restore.

The basic dashboard shows enabled providers separately, including pending recovery and errors. Advanced settings is not required to see a failure. The tray menu shows only the overall state, such as **AI needs attention** with a one-line hint; open the dashboard for provider detail. **Models restored** describes completed work; current residency is not polled afterward. Retry backoff values describe the last update. Automatic retries leave completed healthy-provider work alone. CLI `status.json` includes the same evidence under `provider_outcomes`.

Game detection continues while AI capture or loading is busy. If a recognized game starts during restoration, GamePause defers remaining loads after the current operation returns. A failed or timed-out fresh scan holds recovery. The dashboard can update detected games before the ongoing model operation finishes.

After Windows resumes, GamePause refreshes discovery and process caches before controlling AI. Old scans and dialog approvals cannot authorize recovery. If a provider operation was already running when power changed, it can finish, but the next operation is held. Original captured settings and unfinished recovery remain saved. When a fresh, reliable scan confirms no games are running, the full configured recovery delay starts again; sleep time does not finish that delay. Manual holds remain in effect.

A previous gameplay coexistence choice is held while discovery refreshes and is used again only after the same live process instances are verified. A new/relaunched game or failed/unknown detection revokes it. Restarting GamePause always revokes it. Observation mode leaves pending recovery bytes unchanged after resume. These rules have fixture and injected native-event coverage; actual computer sleep/wake and live provider restarts remain untested.

### Stopping AI for updates

A pause frees the GPU, but LM Studio, Ollama and a Basalt server held through its API keep running without a model. A running program locks its files, so an update can fail or finish only in part. **Stop AI for updates**, in the tray menu and on the dashboard, pauses AI and then closes these programs as well. You can also use it while AI is already paused.

| Engine | Stop AI for updates | Resume AI |
|---|---|---|
| LM Studio, Ollama | Closes the app and everything it started | Starts it again with the same command, then restores the models |
| Basalt started by GamePause | Pauses it, then ends the server and its start script | Starts it again under your usual conditions |
| Basalt started by you | Pauses it, then ends the server process. A program that started it and stays open is named, not closed | Start the server yourself |
| Custom engines, other AI apps, the Hermes runtime | The pause already stops them | Starts them as after any pause |

Nothing is closed before the pause is verified. If a program is busy or a pause fails, GamePause keeps trying and shows the reason. A program whose start command cannot be read is left running, and GamePause says so. The same goes for a Basalt server whose process cannot be identified, for example inside WSL or Docker, and for one that another program had paused. The Hermes app itself stays open, because restoring needs it; close it yourself if you update it by hand.

Everything stays closed until you choose **Resume AI**, even if you restart GamePause or Windows. Until then GamePause leaves AI alone: it does not close a program that an updater reopened, and it does not pause such a program for a game. The dashboard names what is running.

On **Resume AI**, GamePause accepts a new version of a custom engine's program or of the Hermes engine at the same path. A changed start script or model file is still refused. If Ollama was closed by [its own reload protection](#background-ai-applications) for the current pause, resume AI first: that protection can only start the same version again.

## Command-line switches

GamePause is used through its window and tray menu. `GamePause.exe` accepts a few switches:

| Switch | Effect |
|---|---|
| `--background` | Start in the tray without opening the window. Used by the Windows sign-in entry. |
| `--data-dir DIRECTORY` | Keep settings, recovery and logs in another folder. |
| `--restore` | With GamePause not running and no game open, retry a pending restore once and show the result in a message box. |
| `--hold-status`, `--hold-acquire`, `--hold-renew`, `--hold-release` | For scripts: see or request a pause while GamePause runs. See [Shared hold interface](HOLD-INTERFACE.md). |

`status.json` in the data folder holds the last reported state, including `provider_outcomes`, for bug reports. There is no separate command-line program in the download; the `--status` and `--games` scripting commands of 2.0 were removed in 2.1.0. Developers can still build a console variant for tests and diagnostics, see [Development](DEVELOPMENT.md).

## Games GamePause does not know

A game from a launcher GamePause cannot read never triggers a pause on its own. To help you catch those, GamePause notices a program that stays fullscreen and in front for about ten seconds and is not a known game, a Windows component or a common fullscreen program such as a browser or video player. It then shows a notification and a prompt in the dashboard: **Add as game** registers it so AI pauses the next time it runs, and **Not a game** stops the suggestion for that program for good. AI is never paused on a suggestion alone. The check reads only the foreground window's size and owner. Turn it off under Advanced > Detection.

## Other AI apps

For local AI servers without their own integration, such as llama.cpp's `llama-server.exe` or KoboldCpp, GamePause can stop the program for gaming and start it again afterwards. This has not been tested with those tools themselves; the process handling was tested with stand-in programs. Under Advanced > Other apps, choose **Add app...** and pick the program file. Each app has a **Start again after gaming** switch.

- When a game starts, every running copy of that exact file is asked to close and, if it is still running after three seconds, ended. A console program such as `llama-server.exe` has no window to ask, so it is ended at once. Work in progress is interrupted; GamePause cannot wait for a generation to finish.
- After the game, each instance that was running is started again with the same command line and working folder, minimised. Environment variables set by a launcher or script are not kept, and a program started by a supervisor that restarts it on its own will fight the pause.
- If GamePause cannot read how a program was started (for example, it runs as administrator), it leaves that program running and reports the reason instead of stopping something it could not bring back.
- A new or changed instance with no matching saved start command is left running when relaunch is enabled. Each stop has its own saved checkpoint and checks the process identity again. Failed or inaccessible process inventories hold recovery instead of treating the app as absent.
- The start command is saved encrypted for your Windows account, because it can contain an API key. It is never shown or logged. If the journal is moved to another account or PC it cannot be read, and the app is reported as stopped and not restarted.
- With the switch off, the app is only stopped, and the status names it as stopped without relaunch.

**Test round-trip** does not cover these apps.

## Other programs that need the GPU

A program such as an image or video renderer can ask GamePause to keep AI paused while it works, and can check whether AI is paused. GamePause shows the program's name while it holds AI. **Resume AI** ends its hold. See [Shared hold interface](HOLD-INTERFACE.md).

## Basalt

Under **Advanced > Basalt**, turn on **Pause Basalt**, enter the server's local address and its API key, and save. Pausing needs no program path or script, because it never stops the process.

- When a game starts, the server unloads its model and refuses new requests. Requests it already accepted may finish first. Until they do, GamePause shows **Draining** with the number of running and queued requests, and does not report AI as paused. After 60 seconds it stops waiting and asks you to choose **Pause AI** again.
- After the game, GamePause releases the server. A server with one model loads it again before it answers, also if the model was not loaded when the game started. A server with several models loads each one with the next request for it.
- If the server restarts or its hold is released during the game, GamePause records a protection gap and pauses it again. It never wakes a server process that it did not pause.
- If something else had already paused the server, GamePause leaves it alone and says so.
- A server that is not running when the game starts is not held if you start it during that game, unless GamePause [starts this server](#starting-the-server) for you.
- The key is encrypted for your Windows account. If your server has no API key, enter any text; such a server ignores it.
- Use the address of Basalt itself, not of a proxy in front of it. The same address must answer both `/v1/status` and `/pause`, so a server that splits them with `--web-port` is not supported.
- While GamePause waits for a reload, up to 120 seconds or the longer configured limit, other AI actions wait too.

While idle, the status card shows **Ready** when something listens on the server's address and **Not running** otherwise; GamePause does not contact the server for this. **Check configuration** sends one read-only request and reports the version and whether the key was accepted. **Test pause & restore...** runs a real pause and release of that server, and **Test round-trip** includes it. Several servers can be set up under **More options > Add another server**.

If the server's key changes while AI is paused, enter the new key on the same page. GamePause needs it to release the server.

### Starting the server

GamePause can start a Basalt server and start it again when it ends. Open **Start the server automatically** on the Basalt page and turn on **Start this server and keep it running**. It is off by default, and works only while GamePause runs and you are signed in.

Choose the script or program that runs the server: a `.bat`, `.cmd`, `.ps1` or `.exe` file. It gets no arguments, so put the server's arguments in your script. The script must run the server directly and end when the server ends. Do not use `start` or open another window, because GamePause then loses track of the server. No window is shown. The output goes to `managed-<id>.log` in the data folder. At 64 MiB it is moved to `managed-<id>.old.log`, which replaces the one before. GamePause checks the size only while it runs. It writes no keys or command lines there itself, but it cannot filter what your script or server prints.

A start happens only when all of this is true:

- Nothing listens on the server's address. A server that already runs is used as it is, whoever started it.
- No game runs, you have not paused AI and no program holds it paused. After any of these, the restore delay passes first.
- GamePause has checked for games at least once, and detection works.
- Automatic pausing is on and observation mode is off.
- The conditions below are met.

If a game starts or AI is paused while the server is still loading, GamePause stops the processes it launched and tries again later. AI does not count as paused until they are gone. Once the server has answered, GamePause pauses it through its API only and never stops its process. A server you start by hand during a game is paused too.

A server that ends is started again, at most once in 30 seconds. After a run shorter than 5 minutes the wait is 1, 2, 4, 8 and then 10 minutes. After three such runs in a row you get one notification, and GamePause keeps trying. Quitting GamePause or turning this off leaves the server running. GamePause recognizes its own server after a restart.

**Conditions.** Both are blank by default and are checked just before a start. A running server is never stopped for them, and releasing a paused server does not check them.

- **Memory available:** the least physical memory that must be free, in MiB.
- **GPU memory in use:** the most that may be in use on the GPU with the most memory of its own, in MiB. Windows reports it for any vendor.

While a condition is not met, the page shows the measured and the required value, and GamePause measures again about every 5 seconds. A value that cannot be read also means no start. With several servers, leave room for the others: a server that has just started may not have taken its memory yet.

**Closing programs for memory.** With a minimum of available memory set, you can list programs that GamePause may close when a start is due and memory is all that is missing. It takes them from the top, one at a time, waits 5 seconds, measures, and stops as soon as there is enough. This never happens during a game or a pause, or while the server runs.

- A program is asked to close, as if you had closed its window. Programs in the notification area often ignore this. **Force end if it does not exit within 10 s** ends such a program, which can lose unsaved work.
- An entry matches the exact file. **Match by file name** also matches the same name in other folders, for programs that move with each update.
- Only programs you run in this Windows session count. Programs run as administrator, Windows itself, GamePause, configured AI engines and games are never closed.
- Each program gets one try until the server has started or you edit the list, also if it opens again by itself. GamePause does not open it again, and tells you what it closed.

## Custom engines

Under **Advanced > Custom engines**, you can configure up to eight local inference servers that you start with your own `.bat`, `.cmd`, `.ps1` or `.exe` launcher. Basalt 0.10 or later has [its own page](#basalt).

Use **Add older Basalt (process stop)** only for versions before 0.10. It follows the rules below.

### Engines that are stopped and restarted

- **Exact executable identity**: select the actual GPU engine `.exe` (never `cmd.exe`, `powershell.exe`, `python.exe`, `wsl.exe` or a shared host). Each enabled custom engine and Other AI app must use a distinct executable path and non-overlapping local endpoint.
- **Supported launchers**: direct, synchronous, non-elevated local scripts or `.exe` files that set any needed environment variables and arguments themselves. Restart loops, `start`/detached launchers, Windows services, elevated processes and WSL/Docker servers are not supported.
- **Stop methods**: choose either a user-provided stop script (which must stop only that engine instance) or explicit process termination (`TerminateProcess`, which may interrupt work). A failing stop script never falls back to forced termination. For multi-process engines whose root executable spawns a verified worker/server tree (such as Basalt on Windows), you can explicitly opt into **Also stop verified child processes** under termination; verified descendants are recorded in recovery before stop and terminated leaf-to-root, while a port owned outside that process tree is always refused rather than killed.
- **Busy & readiness probes (optional)**: configure a local `127.0.0.1:port` endpoint (with an optional per-user DPAPI-encrypted Bearer token), a `json_all_zero` busy probe to defer pausing while requests are active, and an `http_status` (HTTP 200) or `json_equals` readiness probe. Listener ownership accepts the engine root or a verified descendant in its process tree; an unrelated process holding the port is reported as a conflict. Without a busy probe, pausing requires explicitly enabling **Allow pausing without an idle check**.
- **Model-state caveat**: GamePause guarantees process stop and launcher replay (`ProcessRelaunch`), not preservation of in-memory conversations, KV cache, runtime model swaps, or an initially unloaded state. Enabling a profile requires accepting that restarting your launcher determines model residency.
- **External supervisors**: if another supervisor already manages and restarts your local inference engines, it does not need a Custom profile — leave the engine out of GamePause and let the supervisor read `%LOCALAPPDATA%\GamePause\status.json` (`mode`, `automation_enabled`, `detection_disabled`, `manual_pause`, `active_games`, `last_error`, `discovery_errors`, `recovery_pending`, `pending_providers`, and `provider_outcomes`).
- **Check configuration vs. Test pause & restore**: **Check configuration** is read-only (validates paths, process observation, listener ownership and optional GET probes without starting or stopping anything) and offers **Copy diagnostic summary** (an allowlisted JSON summary without paths, tokens, commands, HTTP bodies, PIDs or ports). **Test pause & restore…** is a confirmed live test scoped only to that saved, enabled custom engine using the same durable schema-3 recovery journal and game guards as real gaming. Complete any pending custom-engine recovery before downgrading to older builds.

A system-wide shortcut can pause and resume AI without opening GamePause, including from inside a game. None is set by default: enter one, for example `Ctrl+Alt+P`, under Advanced > General and save. The shortcut pauses AI when pausing is available and otherwise resumes through the same guarded path as **Resume AI**, so a running game still asks for confirmation. If another program already owns the combination, GamePause says so and registers nothing.

Each game has one of three rules. **On** pauses AI automatically. **Off** ignores the game: it never pauses AI and never keeps it paused, so your model can load and use GPU memory while the game runs. **Ask** leaves AI running and asks: when the game starts, a notification and a prompt in the dashboard offer **Pause AI for this game**. If you do not answer, nothing is paused, and a pause with another cause does not wait for that game. If you accept, the answer applies only to the running game instances shown in that prompt. Another Ask game or a relaunched instance needs a new answer. AI is paused as for any other game and restored when the game exits; the next launch asks again. **Always pause** and **Never pause** in the same prompt remember the answer by changing the game's rule to On or Off. Set the rule from a selected game's **More...** menu (**Ask before pausing** / **Pause automatically**); the row's checkbox shows On, Off or Ask.

An AI app that is not there is not an error, and the status card lists only the AI apps this PC has. LM Studio appears when it is installed and Ollama when it is installed or running; an app you do not use gets no line. A listed app that is closed reads **Not running** and is left alone: GamePause does not contact a closed LM Studio when a game starts, because LM Studio's command-line tool would start it in the background. If LM Studio was running when the pause began and is closed afterwards, GamePause does start it again to restore the saved models. A listed app that is closed reads **Not running**, and **Ready** means its program is running and GamePause will pause it when a game starts. Whether an app is running is read from the list of running processes GamePause already keeps; the app itself is not contacted while idle. An Ollama that runs outside Windows, for example in WSL or a container, is therefore listed only while a pause is holding its models. While AI is paused, the status, the dashboard and the pause notification say roughly how much memory was freed, for example **about 17.3 GB freed**. Ollama reports the memory its models occupy; LM Studio reports model file sizes, so the figure is approximate, and it is not shown after GamePause restarts mid-pause. When a game starts and no models were loaded anywhere, the status says nothing was paused, and no success notification is sent for the pause or the later restore.

**Test round-trip** unloads/reloads all current models through a durable schema-3 journal containing the original LM snapshot. Close games and finish inference first. It rejects observation mode, discovery errors and existing recovery. A temporary server is used if needed, then returned to its original state after successful recovery. A game appearing between steps defers remaining loads. Failure/cancellation exits nonzero; unresolved models stay recoverable. The GUI action asks for confirmation and is unavailable during pause/recovery. `verify-unloaded` means an empty model inventory, not a stopped server.

**Read-only diagnostics** in Advanced settings probes enabled providers on the control worker. The scrollable provider details show the saved endpoint, guarantee, recovery state/action and cached probe timestamp. Repeat diagnostics after provider changes. Changing the saved provider connection marks earlier evidence stale. Disabled providers are not probed. Test round-trip remains a separate, confirmed operation.

The probes are independent and report endpoints and observation timestamps. Ollama version and resident inventory are probed separately; their success does not establish recovery compatibility or live-tested support. A stopped LM server or no loaded model leaves its WS compatibility probe unknown. Doctor never starts/stops services or loads/unloads models. Reports/logs and a writability probe are local filesystem writes; settings and recovery journals are left intact.

`status.json` carries `provider_evidence`-style outcomes from the running app, which can differ from the current service state. A diagnostics probe describes the time of the probe, not a continuous availability check.

## Settings migration

Settings now use version 5. Version-4 settings migrate with their exact original bytes kept as `config.v4.backup.json`, adding Hermes disabled while preserving existing choices. Version-3 settings retain their `config.v3.backup.json` migration: Ollama is enabled once unless an earlier choice was recorded. Version-2 and unversioned settings retain `config.v2.backup.json` and their existing mode/automation rules. All older formats then pass through to version 5. Invalid settings, backup conflicts or save failures leave the source intact. Doctor parses older settings in memory without migrating files.

The [example settings](../config.example.json) show the format. LM Studio and Ollama are both enabled by default. IDs are stable names, and endpoints must be local host/port pairs. While a provider's recovery is unfinished, settings cannot disable/remove it or reassign its ID/endpoint. If a manual file edit disables pending Ollama, its recovery stays pending while healthy LM recovery can finish; re-enable the original entry before retrying. Unsupported or reassigned unfinished bindings are refused and retained.

Older builds cannot read version-5 settings. For a previous 2.x build, restore `config.v4.backup.json`; older migrations retain their v3/v2 backups. Before downgrading, restore pending AI with this build, quit GamePause, and keep a copy of current settings. Then restore the appropriate original backup as `config.json`. Backups reflect migration time, so carry later compatible preferences over deliberately. Never use a backup to bypass pending recovery.

Advanced visibility, visual notifications and sound preferences are persisted. Notification controls are under Advanced; turning them off does not hide errors or change AI control/recovery.

Recovery journals now use schema 3. Active startup validates a supported schema-2 LM journal, saves its exact original bytes as `state.v2.backup.json`, then atomically replaces it. Model identities, raw settings, stages, server lifecycle and remembered games survive migration. Observation mode and Doctor leave the journal unchanged. Invalid or unknown payloads, changed provider bindings, conflicting backups and failed writes retain the authoritative journal and refuse control.

The recovery envelope remains schema 3, with up to twelve typed obligations across LM Studio, Ollama, Hermes, Process and up to eight Custom engines. Earlier builds refuse Hermes and Custom payloads rather than discard them; builds before schema 3 cannot recover that envelope. Complete pending recovery before downgrading. Never overwrite a later journal with a migration backup. Completed entries survive restart and retire atomically before a new pause when their provider is disabled or reassigned. Unfinished original snapshots remain authoritative.

## Hermes local models

Hermes is enabled by default on new installs. Use **Advanced > Hermes > Pause Hermes** to change it; upgrades preserve existing version-5 choices. Empty data-directory settings discover `HERMES_HOME` or `%LOCALAPPDATA%\hermes`; enter a full path for another installation. The adapter targets Hermes's managed local runtime through a verified local default-profile backend. A separate llama.cpp server used by Hermes remains outside this provider.

GamePause saves the original runtime obligation, exact resident model variants and SHA-256 content identities before using Hermes's native off switch. That switch also saves the runtime as disabled, preventing normal demand reload while it is off. Hermes's Desktop/backend must remain open. If the messaging gateway owns the runtime and no runtime-only control exists, GamePause first saves that gateway's command, working directory and environment encrypted for your Windows account, then closes it behind its own recovery checkpoint. Messaging and background tasks stop until the gateway returns. After restoring the runtime and captured models, GamePause reopens the gateway without a console and verifies its owner record and restart details. After gaming, GamePause turns the originally running runtime back on and loads only models resident at capture. It verifies context, batch sizes, cache types, flash-attention and available speculative-decoding fields, together with model/projector/split/draft content and the original engine. The selected default, context override, reasoning preference and unrelated configuration are not changed.

Generating, loading, queued or unknown work defers pausing. An already-off or absent runtime is left alone. An empty running runtime comes back empty. File hashing is bounded and occurs during capture/recovery, with read-only file handles retained until verification; it does not run on idle ticks. Conversation/KV cache, active requests and the original idle timer are not preserved.

If Hermes closes after pause, reopen it and choose **Resume AI**. Changed engine/model content, conflicting live fields or changed model/runtime preferences retain recovery. Do not also select Hermes's backend or engine under Other AI apps. A user who explicitly turns the runtime back on can override a completed pause; GamePause does not repeatedly fight that choice.

The native API has no pause lease or conditional enabled-setting update. When Hermes remains off with the same preferences, GamePause treats that state as its recorded hold and automatically restores it. An indistinguishable manual off choice cannot be detected as a separate action. A live native pause/start and Qwen3.8-27B-UD-Q4_K_M replay passed on CUDA llama.cpp b11370, preserving live context and saved preferences. This establishes one installed-runtime check, not a Hermes application release range. If idle unloading has already removed all residents, GamePause disables the runtime while gaming and restores it empty afterward.

## Background AI applications

Ollama is a regular provider and is on by default: if Ollama is running when a game starts, GamePause pauses it, and if nothing answers at its address GamePause reports **Not running** and leaves it alone, with no error. It was tested with Ollama 0.35.1, 0.40.0 and 0.40.3 on one Windows PC with one local GGUF model per run; other versions are expected to work but are unverified. Under **Advanced > Ollama**, **Pause Ollama models while gaming** turns it off or on and the loopback endpoint can be changed; both take effect with **Save settings**. Settings saved by a 1.x build, where Ollama was off by default, are switched on once when they migrate; turning it off afterwards is kept. An Ollama that stops answering after its models were unloaded is a different case: the saved models stay pending and GamePause retries until Ollama is back.

When a game starts, GamePause unloads every local model Ollama has loaded. After gaming it reloads the local GGUF models that advertise `completion` (including tool, thinking and vision models) with the same identity/digest and observed context. The keep-alive timer is frozen during the pause: a model with four of its five minutes left gets four minutes again after the game, however long you played, and a model loaded with an indefinite keep-alive is reloaded as indefinite. A model whose keep-alive had already run out when the pause began is not reloaded. Other local models, such as embedding models or ones with unknown format, context or expiry, are unloaded and not reloaded; the provider status names them. Cloud or remote-backed models, and models whose catalog entry changed while loaded, stop the Ollama pause before anything is unloaded.

Unloading waits for running inference: Ollama acknowledges the request at once but keeps the model until the current generation finishes, and GamePause reports the pause as waiting until the model is gone. A reload may take up to five minutes per model before GamePause treats it as failed and retries. Restoration does not preserve all live load options, parallelism, conversations or KV cache. Ordinary unloading leaves the user-owned service running; GamePause never downloads models or fights later client reloads. Tag changes or final-set eviction retain recovery. Journals written by earlier builds keep their original rule, where time spent paused consumed the keep-alive.

Under **Advanced > Ollama**, **Prevent Ollama from reloading models while gaming** is off by default. Enabling it lets GamePause close and restart a verified Windows Ollama Desktop 0.40.3 installation, including its UI. Save the setting once; normal game detection and the restore delay control subsequent cycles. Existing AI clients keep their endpoint and receive connection errors while the original server is stopped.

GamePause waits for captured models to leave memory, then requests Desktop's native Quit action. A request arriving between that inventory check and Quit may be canceled. Continuous inference can delay shutdown. Protection is reported only after Desktop, its managed server and the endpoint have stopped. Completed pauses do not poll for or terminate external restarts; an external restart can allow clients to load models again.

Restoration verifies the original executable hashes, encrypted startup environment, effective server configuration and endpoint before restoring models. Replaced/moved executables, changed configuration, unrelated servers and incomplete startup retain recovery and report a failure. An already-running matching Desktop can satisfy recovery without another launch. Unknown versions, standalone servers, WSL, Docker and ambiguous ownership retain ordinary unloading. No model is downloaded. If protection is unavailable, pause clients or scheduled inference that could reload models.

Lifecycle captures use guarded Ollama snapshot version 2 inside the existing schema-3 journal; ordinary captures retain version 1. Startup evidence is encrypted for the current Windows user. Finish pending recovery and turn this setting off before downgrading to an earlier build. Earlier builds refuse the new snapshot and optional setting rather than discard them.

**Test round-trip** includes Ollama: after the LM Studio steps, `ollama-unload` unloads what is loaded and confirms it is gone, and `ollama-restore` reloads the restorable models and checks identity, context and residency. Ollama not running, or nothing loaded, is reported as nothing to test and does not fail the run. Each live model check covers one local GGUF model; embedding, vision and multi-model sessions have fixture coverage only. [Contributions](../CONTRIBUTING.md) with fixes and sanitized live evidence are welcome; the Advanced contribution button opens the same project guidance in a browser.

Clients using LM Studio's HTTP server are unavailable during gaming. Pause agents that independently restart the server or explicitly load models. With `stop_server_during_gaming: false`, a client using JIT loading can reload models immediately. GamePause does not prevent every later model load.

Busy inference defers capture and unloading until idle. Continuous background inference can therefore delay VRAM release.

If another client loads a new model during pausing, GamePause keeps the original recovery snapshot and reports incomplete protection. It does not replace that snapshot or unload the newly added model. Pause the client that is loading models, then retry or allow ordinary recovery after gaming. A completed pause does not continually query for later client reloads.

## Recovery

Only one cooperating GamePause instance may control a provider route, even when instances use different data directories. A conflict refuses capture/control and reports that another instance owns the route. Quit that instance or use its data directory, especially if it has pending recovery. LM Studio also has one service-wide claim because its CLI controls the service independently of the configured port. Opt-in Ollama Desktop control holds an additional Desktop service claim across ports. Observation and read-only diagnostics do not claim control. These claims cannot prevent other applications or older GamePause builds from changing models.

The durable journal is `%LOCALAPPDATA%\GamePause\state.json`. It records intention before model/server changes and retains the session's game paths even if an entry is removed or ignored. Relaunching waits for discovery before resuming an existing session, including when automatic pausing has been turned off; the models are restored after the games that pause AI exit. Observation (`--observe`) is an advanced diagnostic override and never controls models or executes recovery.

If LM Studio was closed, reopen it. GamePause retries without requiring a restart. Missing models, incompatible protocols, or changed load settings keep recovery pending and show an error. Never delete the journal just to clear an error.

If LM Studio already has the same model loadout available, GamePause accepts it and leaves its instance names, settings, TTL and server state alone. Matching uses exact model/quantization identity and model type; duplicate copies and instance suffixes do not require another copy. The provider note records that current settings were kept. **Test round-trip** still verifies the original captured settings and instances.

If another model loadout is present, recovery waits for your choice. Open GamePause to see: **Loaded LM Studio model doesn't match saved configuration; do you want to unload the current model(s) and load the saved model(s)?** The dialog lists both loadouts and defaults to Cancel. Cancelling leaves the current models and saved recovery alone; **Resume AI** reopens the choice. Confirming interrupts current generation, unloads the approved instances and restores saved models under the normal game guards. Each unload has its own saved checkpoint. A changed loadout or recovery snapshot requires a new confirmation; restarting GamePause or a power event discards replacement approval. Other providers can finish independent recovery. Inventory checks cannot prevent another client from changing models after a check.

Logs rotate on the local calendar date and before a file would exceed 1024 KiB. Names are `gamepause-YYYY-MM-DD.log`, then `gamepause-YYYY-MM-DD.001.log`, `.002.log`, and so on when the size limit is reached that day. GamePause retains the 10 newest managed log files in `logs`, including the current one. Old root-level `gamepause.log` files are left intact and remain readable as a fallback if no new log exists. Log lines include version and PID; repeating countdown messages do not produce a line every few seconds.

If GamePause will not stay open and a restore is still pending, retry it once from a terminal with GamePause quit and no game running. A message box reports the result:

```powershell
& "$env:LOCALAPPDATA\Programs\GamePause\GamePause.exe" --restore
```

For a custom `--data-dir`, pass the same directory. Restore before uninstalling or deleting model/configuration files.
