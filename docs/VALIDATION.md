# Validation

## Tested versions

| AI app | Version | Notes |
|---|---|---|
| LM Studio | 0.4.25 | Full restore uses LM Studio's internal protocol, so a newer version can need a GamePause update. |
| Ollama | 0.35.1, 0.40.0, 0.40.3 | One local GGUF model per run. Desktop shutdown/restart tested with 0.40.3 only. Embedding, vision and multi-model sessions have automated coverage only. |
| llama.cpp, KoboldCpp | none yet | Stop and restart was tested with stand-in programs. |
| Basalt 0.10 or later | 0.10.0 and 0.11.0, partly | 0.10.0: start, pause and hold [without a loaded model](#2100-servers-gamepause-starts---2026-12-22), and [an update to 0.11.0](#stop-ai-for-updates---2026-12-23-unreleased) with one. 0.11.0: start, pause and release with a loaded model. The rest has automated coverage with a stand-in server. |
| Hermes managed runtime | llama.cpp b11370, CUDA | Native pause/start and Qwen3.8-27B-UD-Q4_K_M replay passed; live context and saved preferences matched. No broader Hermes release range claimed. |

Using another version? **Advanced > Diagnostics** shows what GamePause can see, and a [report](https://github.com/Vkuparin/gamepause-for-local-ai/issues) with that output helps extend this table.

## Stop AI for updates - 2026-12-23 (unreleased)

Unit tests cover the order of pausing and stopping, a failed pause, a restart of GamePause, programs reopened in the meantime, unreadable start commands and records, both kinds of Basalt server and the relaxed checks after an update. One test stops and starts a real, harmless Windows program and confirms that its file can be written in between. The dashboard button was checked in rendered fixtures.

Live test on 2026-12-23 with a test build and a Basalt 0.10.0 server that GamePause 2.10.0 had started, with a 30B model loaded:

- The test build recognised the running server. **Stop AI for updates**, pressed in the dashboard, paused it and ended the start script, the server and the model process within about 2 seconds. Nothing listened on the port, and `basalt.exe` could be opened for writing.
- The 0.11.0 files were installed. GamePause was quit and started again in between, and AI stayed stopped.
- **Resume AI** started the server after the 30-second restore delay. 0.11.0 loaded the model and answered a text and an image request.
- A normal **Pause AI** on 0.11.0 released the model and kept the server running. The model was loaded again after **Resume AI**.

This found that the log called the requested stop a protection gap. Fixed.

Not tested live: LM Studio, Ollama, custom engines, Hermes, a Basalt server that GamePause did not start, the tray menu item, and a restart of Windows while AI is stopped.

## 2.10.0 servers GamePause starts - 2026-12-22

**Live**, on Windows 11 with an RTX 5090 and an installed Basalt 0.10.0. A development build ran with a private data folder, its own pipe name and a second Basalt on a separate port. That Basalt had no model loaded, because the regular one used the GPU. `waitfor.exe` was the game.

- **Start**: waiting with the measured and required memory, a start from a `.cmd` file, the first answer, and the process tree of `cmd`, `basalt` and two `python` processes.
- **Hold during a start**: the script and its child were gone about a second after another program's hold, and `paused` turned true only then. The next start waited for the 30-second minimum.
- **Failed starts**: a wrong Basalt setting made two starts fail; the waits were 60 and 120 seconds.
- **GamePause restart**: a killed and restarted GamePause recognized the running server, twice, without a second copy.
- **Pause through the API**: a hold and a game each paused the server, and the process stayed the same. `if_unheld`, `min_idle_seconds`, `renew` and `activity` answered as documented.
- **GPU memory reading**: 22,050 MiB against 22,026 MiB from `nvidia-smi` at about the same time.

This found that Basalt names no version before its first model load, so 2.8.0 to 2.9.0 refused to pause such a server. Fixed in 2.10.0.

**Not completed live**: releasing the server after a pause. Basalt loads its model on release, and the second copy did not fit beside the regular one. GamePause kept its recovery data and retried, as intended.

**Still to verify live**: starting a server that loads its model at once, memory freed from a loaded model, a full release, draining of a real generation, adopting a server that someone else started, closing real programs for memory (tested with a small window of the test program), log rotation with a real server, a GPU of another vendor, several managed servers, sleep, and the new settings on a physical display.

## 2.9.0 shared hold interface additions - 2026-12-22

**Not exercised live.** No real pause, Basalt server, GPU or game was used. Automated tests use the in-process stand-in server and private named pipes:

- **Interface**: moving a hold between two real child processes, public ids, `if_unheld` with eight parallel programs, `min_idle_seconds` with missing, failed, old, short and sufficient readings, and the command-line options over a real pipe.
- **Engine**: two servers of which one refuses to pause, a server held by another controller, `fast_restore` alone and after a game or a restart, and no contact with a server that no program asked about.
- **Idle time**: running, queued and loading servers, missing or malformed fields, no request yet, and servers with several models.

The `activity` fields were read from the source of an installed Basalt build, not from a running server. **Still to verify live**: those fields and the time from `fast_restore` until a real server answers again.

## 2.8.2 dashboard and hold fixes - 2026-12-22

**Not exercised live.** No real pause, AI server, GPU or game was used. New automated tests cover the waiting hold client over a real named pipe, tracked round-trip results, kept drafts and API keys, refused saves, leaving Advanced with edits, keyboard movement through a long table, and dismissed messages. The dashboard pages were rendered in an isolated window with fictional state at 1114 and 620 pixels wide. The still-to-verify list below is unchanged.

## Basalt API holds and the shared hold interface - 2026-12-19

**Not exercised live.** No real Basalt server, GPU, game or model was used. The API contract was read from Basalt 0.10.0's documentation and source and reproduced by an in-process HTTP server (`custom_engine/fake_basalt.rs`).

- **Adapter** (`custom_engine::hold::tests`): busy replies until unloaded, the 60-second drain limit, malformed and contradictory replies, refused versions, missing identity, HTTP 401/403/404, a server already paused by others, an absent server, wake replies 409 and 503, dropped pause and wake connections, restarts and foreign releases during a hold, a silent server, several models, key rotation, and journal strictness.
- **Engine** (`engine::tests::basalt_hold`): a full game cycle, draining status, re-pause in the same tick, recovery after a GamePause restart, release retries, the scoped live test, and the interplay of game, manual and external holds.
- **Interface** (`shared_hold::tests`): token ownership, request limits, expiry, process-bound holds, persistence, and the real named pipe with parallel and stalled clients.
- **Whole program**: a headless development build with a private data folder and a stand-in server paused it for a command-line hold, reported `paused`, and released it.

**Still to verify live**: memory actually freed by a real server, reload time, draining of a real generation, a real restart during a game, several loaded models, the Basalt page, which has only been rendered off-screen, on a physical display, and programs other than the bundled client. Sleep and wake with a hold in place is also untested.

## Custom engines & Basalt v0.7.0 live acceptance - 2026-12-07

An authorized live acceptance run validated the custom-engine provider (`Kind::Custom`, `Payload::Custom`) against native Windows Basalt `v0.7.0` using a private data directory (`%TEMP%\gamepause-basalt-live\data`), with LM Studio, Ollama, Hermes, and Process disabled and Microsoft-signed `C:\Windows\System32\waitfor.exe` registered as the sole test game. The local supervisor (`guardian.py`) was frozen for the test and left untouched; `%LOCALAPPDATA%\GamePause` was never touched.

- **Environment**: Windows `10.0.26320.0`, NVIDIA GeForce RTX 5090 (32,607 MiB VRAM), driver `621.47`, Basalt `v0.7.0`, single-model config (`Qwen4-35B-A3B-NVFP4.basalt`, `max-context: 131072`, `kv: int8`, `vision: dynamic`, `idle-unload: 900`, `lazy: true`), local `.bat` launcher, `StopMethod::Terminate` with `stop_descendants: true`, DPAPI-sealed Bearer token, busy probe `GET /v1/status` (`concurrency.running`, `concurrency.queued`), readiness probe `GET /health` (HTTP 200).
- **Verified topology**: One loaded Basalt instance forms a 4-process tree (`basalt.exe serve ...` root -> `.venv\Scripts\python.exe` -> `Python313\python.exe` owning TCP listener `127.0.0.1:28436` -> `basalt.exe --serve --model ...` GPU worker holding VRAM). Same-tree root collapse resolved the two `basalt.exe` processes to the single root; `pid_in_tree` verified the descendant-owned listener; leaf-to-root `TerminateProcess` cleared all four processes and released the port.
- **Measured VRAM & live cycles**:
  - **Baseline / loaded**: RTX 5090 VRAM `3,236 MiB` idle before launch -> `25,397 MiB` after 4-token warm-up (`23.09s` cold model load).
  - **Cycle 1 (busy-defer + 4-process pause + VRAM release + `.bat` restore + inference)**: Two concurrent 1,200-token chat completions ran while `waitfor.exe` launched. GamePause deferred pausing (`deferred: AI is busy; pause deferred until idle`) until both requests finished cleanly (`3.98s` and `3.90s`, 1,200 tokens each, zero interruption), then stopped all four processes and freed `22,249 MiB` VRAM (`3,148 MiB` used after 3s WDDM settle; `basalt=[]`, port released). After `waitfor.exe` exited, GamePause launched `start_basalt_28436.bat` once, verified `/health` HTTP 200 and cleared recovery in `9.5s` (`recovery_pending: false`, `state.json: null`). Post-restore inference reloaded the 35B model cleanly in `22.72s` (`25,230 MiB` VRAM).
  - **Cycle 2 (`.bat`-launched loaded pause + mid-game GamePause restart reconciliation)**: Paused the `.bat`-launched 4-process loaded Basalt in `8.1s` (`3,166 MiB` VRAM, `22,064 MiB` freed). Killing and restarting `GamePauseCLI` mid-game reconciled `state.json` cleanly (`recovery_pending: true`, `pending_providers: [{id: "basalt-live", kind: "custom", pause_complete: true, restore_complete: false}]`) without relaunching Basalt while `waitfor.exe` remained active; stopping `waitfor.exe` restored Basalt cleanly.
  - **Cycle 3 (tampered launcher refusal + recovery after restoring original file)**: Mutating `start_basalt_28436.bat` during pending recovery caused GamePause to refuse launch (`The launcher changed since capture; resolve the change before restoring`), leaving `state.json` at `stage: "StoppedVerified"` with no process started. Restoring the original script bytes allowed recovery to launch Basalt once, reach `/health` HTTP 200, and clear `state.json` to `null`.
  - **Edge cases**: Read-only `--doctor` and `--observe` ran without mutating Basalt or leaking paths/tokens. Absent-before-game stayed absent (`state.json: null`, never launched). A decoy `127.0.0.1:28436` listener refused capture (`Another process is listening on the configured endpoint port 28436`) without touching the listener.
- **Defects caught and fixed during live testing** (all covered by new unit regressions):
  1. `VerifyStop` saw our own captured GPU worker `basalt.exe` while it finished async 22 GiB WDDM teardown milliseconds after the root `basalt.exe` exited, misclassifying it as an external restart; fixed via `is_captured_or_descendant` deferral within `stop_timeout_secs`.
  2. `execute_verify_ready` rejected a GamePause-launched restore (`launch_receipt.is_some()`) when the `.bat` launcher's working directory differed from the user's earlier shell launch; fixed so GamePause-dispatched launches verify target identity, listener ownership, and readiness while manual/external reconciliations keep strict `same_launch`.
  3. `plan()` wrote `StartIntent` before verifying launcher SHA-256 evidence, and `FileFingerprint` rejected restored identical script bytes when the editor updated `mtime`; fixed by checking script evidence in `plan()` before checkpointing `StartIntent` and matching scripts within the 1 MiB SHA-256 cap by `(size, identity, content)` (keeping `modified` for binaries and oversized files).

| Command | Result |
|---|---|
| `cargo fmt --check` | Passed |
| `cargo clippy --locked --all-targets -- -D warnings` | Passed |
| `cargo test --locked` | 459 library and 10 CLI tests passed; 20 interactive/child fixtures ignored |

**Limitations**: Verified only on Windows 11 with Basalt `v0.7.0`, single-model lazy deployment, synchronous `.bat` launcher, and force tree termination (`TerminateProcess` + `stop_descendants: true`). Basalt v0.7.0 has no verified graceful Windows shutdown route (`POST /sleep` is 501 on Windows), so the preset remains labeled `Experimental` and leaves stop method, `stop_descendants`, acknowledgments, and `enabled` off by default. Force termination does not flush in-memory KV cache or conversation state; `lazy: true` restores the server ready on `/health` with the model reloaded on next request. Multi-model swaps, active vision sidecars (`basalt-vision.exe`), PowerShell/stop-script deployments, Windows 10, sleep/reboot, and physical dashboard UI inspection were not exercised live.

## v2.6.2 LM Studio CLI output tolerance - 2026-12-05

Issue #4 reported pausing failing with `expected value at line 2 column 1` on LM Studio 0.4.29 (build 2): the `lms` CLI wrote non-JSON text around its payload and the strict parse hard-failed detection. The original report could not be reproduced on LM Studio 0.4.30, where upgrading is the first recommendation. The tolerant parser keeps the strict path for clean output and otherwise recovers the first complete JSON value, so a warning line, update notice, ANSI colour code or blank line before the payload no longer breaks detection and pausing. Decoy braces inside warning text cannot mask the real payload, and output holding no JSON at all yields a capped, control-free excerpt instead of a bare parse position.

| Command | Result |
|---|---|
| `cargo test --locked` | 355 library and 10 CLI tests passed; 6 interactive/child fixtures ignored |
| `cargo fmt --check` | Passed |
| `cargo clippy --locked --all-targets -- -D warnings` | Passed |
| `git diff --check` | Passed |

The new parser is covered by unit tests for noisy, decoy-brace, trailing-text and empty `lms` output. The LM Studio 0.4.29 build from the report was not available for a live retest, so the noisy-output scenario is fixture-verified only. Settings (version 5) and the recovery envelope (version 3) are unchanged.

## v2.6.1 Hermes gateway and settings fixes - 2026-10-18

The installed log confirmed manual pause failed because the managed router's owner was the messaging gateway rather than the Desktop HTTP backend. The patched read-only Doctor, using a private Hermes-only configuration, verified the current default-profile gateway identity, supported readable restart details and native Desktop control. It reported `gateway_restart_required=true` and `native_control=true`. Those diagnostics did not mutate providers. The owner then authorized the live cycle described below.

| Command | Result |
|---|---|
| `cargo test --locked hermes --lib` | 11 passed before live fixes; the final full suite includes the additional startup-environment regression |
| `cargo test --locked compact_provider_settings --lib` | 1 passed |
| `cargo test --locked` | 352 library and 10 CLI tests passed; 6 interactive/child fixtures ignored |
| `cargo fmt --check` | Passed |
| `cargo clippy --locked --all-targets -- -D warnings` | Passed |
| `git diff --check` | Passed |

Regressions cover separate gateway stop/start checkpoints, restart after a failed gateway start with original evidence intact, version-1 recovery refusal of gateway evidence, encrypted command/environment round-trip, fresh-install enablement, guarded pre-v5 migration and preservation of later opt-outs. Offscreen Hermes/Ollama settings at the reported window size fit with detailed notes collapsed.

The authorized live test captured a gateway-owned runtime with one `Qwen3.8-27B-UD-Q4_K_M` model at context `221184`. Initial pause/restore attempts retained recovery after delayed model-process exit, an exited-process inventory error and live-environment equality rejection. The fixes wait up to 15 seconds for recorded workers to exit, skip only confirmed exited inventory entries, and verify the gateway's home/image/command/working directory while allowing startup changes to its process environment. The captured environment remains encrypted and is replayed unchanged.

The retained immutable gateway-fallback session was re-paused through the normal headless watcher using a harmless `ping.exe` registered only in its private configuration. Independent reads confirmed enabled=false and no gateway/engine processes during the verified pause. After that fixture exited, automatic recovery completed, the watcher exited 0, and an independent comparison matched the baseline model, live context and saved model/runtime preferences. The gateway was running under a new PID and `state.json` was cleared. No original journal was discarded or manually rewritten. This was a replay of the originally captured gateway-fallback obligation, rather than a new capture after ownership had moved to Desktop.

Physical rendering, screen-reader behavior, installer upgrade, multi-model replay and sleep/reboot remain untested. Keep Hermes Desktop open for native runtime control; unsupported profiles, changed launch details, inaccessible processes and conflicting content retain recovery.

## v2.6.0 Hermes - 2026-10-15

A private Hermes-only configuration passed the native CLI round-trip: stop, verified process absence, start, replay and original supported-field verification. LM Studio and Ollama were disabled. The resident model was `Qwen3.8-27B-UD-Q4_K_M` on CUDA llama.cpp `b11370`, with actual live context `147456` (saved UI override `131072`). An independent authenticated read-back matched the baseline model, enabled runtime and saved model/runtime preferences; `state.json` was cleared. No independently verified Hermes application release range is claimed.

The initial live attempts found two defects: Windows retained exited process objects whose executable paths were unreadable, and model-load acknowledgements preceded inventory readiness. The fixes check process exit before path/owner checks and wait for bounded inventory readiness after loading. Regression tests cover both. A pending recovery was completed before the final fresh passing cycle; no journal was discarded.

| Command | Result |
|---|---|
| `cargo test --locked hermes --lib` | 9 passed |
| `cargo test --locked` | 347 library + 9 CLI tests passed; 6 interactive/child fixtures ignored |
| `cargo fmt --check` | Passed |
| `cargo clippy --locked --all-targets -- -D warnings` | Passed |
| `cargo run --locked --release --features resilience-test --example resilience_probe` | Passed; injected panic contained, last-good inventory and next refresh retained |
| `git diff --check` | Passed |

Earlier focused checks also passed configuration (14), dashboard (13; 2 ignored), recovery (10), provider runtime (6) and coordinator (10) selections. Offscreen UI checks cover compact/normal/large sizes and 100/125/150/175/200% scaling; the four-provider regression checks measured card expansion and viewport bounds. They do not establish physical appearance, screen-reader or multi-monitor acceptance.

No game or installer was launched, and startup registration was unchanged. GPU memory was not independently sampled. Multi-model replay, mixed live providers, sleep/reboot, installed-app upgrade and Windows 10 remain untested. See the [Hermes review](hermes-local-runtime-review.md) for the contract and limits. Older release results below remain evidence for their own versions.

## 2.5.3 Ollama Desktop - 2026-10-12

The owner authorized live lifecycle tests, accepted possible concurrent-request cancellation for the opt-in setting, and requested release 2.5.3. Native Desktop shutdown/restart is verified only with Windows Ollama 0.40.3. Unsupported installations fall back to ordinary unloading. Startup evidence is sealed for the current Windows user; original executable hashes and process identities are retained through checkpointed recovery.

Live private-profile checks verified Desktop/server exit, endpoint unavailability, hidden restart, recovery through a fresh adapter, external restart without a duplicate launch, and one local GGUF completion model restored with context 4096 and indefinite keep-alive. An active request completed before shutdown; pause waited 33.3 seconds for it. A harmless executable supplied to the native scanner triggered the production engine/router/journal pause and automatic restore. LM Studio was disabled; the original Ollama instance returned to empty residency. No model/runtime was downloaded and no real pending journal was overwritten.

The published 2.5.2 binary and release candidate used two private observation samples each: no extra idle CPU was measured, private memory increased about 0.1–0.3 MiB, and the executable grew 128 KiB (1.69%). In release-mode model cycles, unchanged v2.5.2 source paused/restored in 152/1,567 ms; native Desktop protection took 2,391/6,897 ms. Startup/cache variation and short samples limit the comparison. No permanent thread, listener or completed-pause poll was added.

Final gates cover 337 library tests, nine CLI integration tests, formatting and Clippy; six standalone interactive/child tests remain ignored. Live multiple/embedding/vision models, mixed LM Studio recovery, Windows reboot/sleep, foreign-account ownership, installed-app upgrade and arbitrary third-party launch races remain untested. The initial full-watcher harness held recovery for an unrelated real game as designed; the isolated scanner/engine harness supplied only the harmless fixture. Another harness check misread the cleared null journal and was corrected, with original Desktop recovery completed from sealed test evidence.

## Owner acceptance - 2026-10-05

The owner reported "Human tests passed" and explicitly authorized pushing and publishing v1.0.0. This approval applies to the final appearance review build below. The installer and ZIP are published unchanged. Later versions will focus on further UI and UX improvements.

- Installer SHA-256: `2fe1061702516eec3227d408ea988ca57e934cd04176ee0c705122e0fcd0f1b6`.
- ZIP SHA-256: `8fc85ed1e29e5ccf2851f8903760cf5416d784cb1f265bec0b67ff36f35eae0f`.
- Source fingerprint: `59cf957fde1eae66594731c5ff02dfff7100bc1f2ce094e213a4a08ba036c3a9`.

The owner did not provide a scenario-by-scenario report or environment details. Do not infer specific provider versions, model identities, accessibility, power, startup or installer-upgrade coverage from this approval. Ollama remains experimental and off by default, with no live compatibility range claimed. Earlier pending-review entries below record the state before this approval and do not override it. Bundled candidate documentation and BUILD-INFO describe the build-time review status; this record and the release acceptance asset record the subsequent approval.


## State accents and appearance feedback - 2026-10-05

The dashboard now uses a blue accent for watching/coexistence, orange for confirmed pause/manual hold/countdown, and mellow yellow for transitions or uncertain evidence. State text remains authoritative; watching does not assert that idle models are loaded. Only the metadata words on/off receive blue/orange in list and selection details. Light mode uses darker text shades. Feedback is below help; the version is in the footer.

Advanced Appearance offers Follow Windows (default), Light and Dark. Existing settings default to Windows. Its dedicated atomic save updates only appearance after persistence; failed saves and hidden Advanced requests retain the prior choice. Provider configuration, transports, scanner state, manual hold and recovery are left intact. High contrast takes precedence. Native tray menus retain labels, IDs, checks, disabled flags and keyboard handling while using the saved palette and state accent.

Push buttons in both palettes use owner drawing rather than mixed theme-animation drawing. Group boxes fill their uncovered background in both palettes. Child movement is deferred, with a complete fallback after failed batches, and one final redraw; the composited parent clips children. Scroll-only movement does not toggle text scrollbars. Selection details use the built-in Windows Rich Edit control with selection/scroll preservation and metadata-only colors. The gameplay warning and optional Ignore help use plain English and fit measured 96/144/192 DPI fonts.

Validation: 82 focused tests passed (dashboard 23, theme three, tray 12, application 27, config ten, native menu one, Rich Edit two, restore dialog four). Three individually selected interactive fixtures passed: rendered dashboard/scrolling, DPI/GDI relayout and real popup/timer reentry alternating appearance. The rendered fixture exercises 30 Advanced down/up cycles, hover/pressed states, appearance dispatch awaiting persistence, mode switching, list/selection and bounds. Final measured GDI counts were 101/101 after 98 warmups and 49 relayouts. Light/dark captures were inspected; the stale dark group backgrounds are corrected. Formatting, Clippy/all targets and diff checks passed. The full suite was not repeated for this feedback ticket.

Human appearance/accessibility and live recovery acceptance remain pending. No installed application, real journal, provider/model/server, startup registration or game was changed. This build remains unpublished and requires further human feedback before release.

## UI feedback correction — 2026-10-05

The human screenshot exposed group boxes above overlapping sibling controls. The corrected dashboard moves group boxes to the bottom of the sibling order, keeps native controls and dark painting, removes frames from read-only summaries and shows scrollbars only for actual overflow. Both axes account for the space required by the other bar. Long text retains wrapping, keyboard scrolling and selection.

Pause AI always creates a hold. The single Resume AI action releases the hold and immediately retries saved recovery; with no saved recovery, it only releases the hold. Gameplay still requires the existing Cancel-default confirmation and process-instance approval. Retry resume preserves the same approval. Internal restore actions, CLI and journal formats remain unchanged.

Focused checks: dashboard 23 passed (three interactive cases excluded), tray 12 passed (one excluded), restore dialog three passed, presentation five passed, application 26 passed and command tracking four passed. The individually selected rendered-dashboard and DPI/GDI tests passed. The rendered fixture checks sibling hit testing, composited button pixels, overflow/refit, selection preservation and guarded Resume dispatch with a private mock state and no provider worker. Dark/light captures were inspected. GDI plateau remained 102/102. The full suite was not repeated for this ticket; the earlier full-suite result below predates these fixes. Formatting, Clippy/all targets and diff checks passed. Human appearance and live recovery acceptance remain pending.

## v1.0.0 candidate — 2026-10-05

This candidate is prepared for human review and remains unpublished. Use its final `SHA256SUMS.txt` and `BUILD-INFO.json` to identify installer/ZIP hashes and the compiled-source fingerprint. Appearance, comprehension, live LM recovery, actual power, installer/startup and complete performance checks were pending for that candidate. No live Ollama version range is claimed.

- Rust 1.99.0, committed lockfile: final integrated `cargo test --locked` passed 267 unit tests and ten CLI integration tests, with six ignored. The full suite ran once at candidate validation; the later tooltip-only adjustment used focused tests. Formatting, Clippy/all targets, diff checks, normal release build and release panic probe passed. The panic probe contained its expected injected discovery panic and retained subsequent refresh/logging.
- Dashboard/theme/tray focused checks passed: 23/two/11 tests respectively, with interactive tests excluded from those counts. Individually selected native dashboard resource/DPI, popup timer reentry, Ollama opt-in dialog and headless power-registration tests passed. The expanded light/dark drawing fixture warmed both themes at all DPI fonts for 98 relayouts, then measured another 49 at GDI count 102 before/after. Initial 49-warmup attempts had not reached that cache plateau. The measured growth tolerance was unchanged.
- Selection fixtures now draw actual text with leading whitespace to detect opaque backgrounds inside selected text extents. Both palettes restore DC state; native check/text/tab state, disabled colors and edit selection survive theme/resize changes. These checks do not establish physical monitor or screen-reader behavior. OS scrollbars, control borders, menus and Windows-owned dialogs retain OS rendering.
- Installer and portable ZIP compiled with signature-verified official Inno Setup 6.7.3 in private portable-tool mode. Package verification passes hashes, executable/CLI version 1.0.0, version-3 defaults, off-by-default experimental Ollama/Advanced, dependency declarations/license texts and absence of internal plans/reviews/runtime files. The initial all-platform license check found an irrelevant `r-efi` dependency; packaging now uses the resolved Windows target graph. The installer was compiled, not installed or executed.

### Private observation samples of the earlier candidate

Three startup-inclusive headless samples per variant requested 12 seconds and lasted 12.39–12.47 seconds. Parent CPU, working set and private memory were read every 250 ms on a 16-logical-CPU Windows PC. CPU share is parent CPU seconds / measured wall seconds / 16 × 100. All samples explicitly used observation, automatic control/notifications off, new private data directories, an absent fixture CLI and uncontacted loopback endpoints. No model/server request, game launch or recovery journal occurred. Real launcher metadata/process enumeration still contributed local discovery work.

Baseline is source `dc29db8`/0.3.5 rebuilt with the same Rust 1.99.0 compiler to compare source changes, not the historical distributed binary. Candidate CLI SHA-256 is `a1ae3e056d07774c6097f2021bcd0eac48395530c634d347a881357388e327a5`; baseline is `102c6f54df5a305aa2aeef2b1bd0a27800155a7d1a51184f870e1a84836ac376`. The measurement script retains raw private samples under ignored build output; only aggregate evidence is bundled.

| Variant (three samples each) | Total CPU share range | Peak working set range | Peak private memory range |
| --- | --- | --- | --- |
| Baseline, one unavailable LM route | 0.0865–0.0866% | 9.66–10.55 MiB | 2.32–2.52 MiB |
| Candidate, no enabled providers | 0.0865–0.1497% | 10.29–10.51 MiB | 2.66–3.32 MiB |
| Candidate, one unavailable LM route | 0.1102–0.1332% | 10.20–12.61 MiB | 2.75–3.19 MiB |
| Candidate, two configured uncontacted routes | 0.1102–0.1260% | 10.27–10.50 MiB | 2.91–3.25 MiB |

Both candidate executables are 3,597,824 bytes; baseline CLI is 2,835,456 bytes. Short parent-only samples are not steady-state budgets, healthy-provider control measurements or FPS evidence. Dashboard-open costs, native scan-gap/wakeup instrumentation, child-process CPU, simulated/actual gaming/restoration and the full paired performance matrix remain unmeasured here. Earlier provider/scanner fixtures establish bounded decisions and cooperative scheduling, not a hard native scan latency guarantee.

Human state comprehension, theme/accessibility, notifications under games/Windows suppression, live LM settings/server fidelity, actual sleep/wake, installer upgrade/uninstall and reboot/sign-in remain pending. Ollama is experimental with source/fixture evidence only. No release, tag, push, live provider/game, startup registration or application installation was performed.

## v0.3.5 stabilisation checks — 2026-10-04

- Windows x64, pinned Rust 1.98.1: 108 unit tests and 5 CLI process integration tests passed (four tests are ignored by default: two interactive tests and two subprocess fixtures exercised by ordinary regressions). The two interactive tests also passed explicitly. Checks include locked tests, formatting, Clippy (all targets/features), release build and feature-gated release panic probe. The probe catches an injected discovery panic, retains inventory, services a later refresh and confirms panic logging under the actual release profile.
- Automated cases cover journal writes before unload, partial unload/inventory/restore/read-back failures, failed stage/final persistence, restart from each destructive stage, observation/pending/game guards, nondefault port and server start/stop failure, and closing a temporary control server after an interrupted restore.
- CLI child-process tests cover busy instance locks, observation/corrupt-journal refusals, conflicting modes, live versus stale status, and structured doctor output with missing CLI/unwritable storage. Local WS fixtures check protocol logging and deadlines despite ping traffic; subprocess fixtures check inherited pipes and oversized output. These fixtures never connect to LM Studio.
- Interactive popup/timer reentry passes. Interactive dashboard font and fixed-row scaling passes across 100/150/200% synthetic relayouts; after native caches warm up, another 49 relayouts show stable GDI usage. This checks native controls/resources, not physical multi-monitor visual appearance.
- Full dark client controls and an embedded doctor view are deferred. Captions use the app-theme preference, track setting changes and preserve high contrast; classic client controls remain system-coloured.

A read-only smoke test against the installed CLI (commit 69d945a) reported the HTTP server stopped, writable private report storage, and WS compatibility correctly unknown; it did not start the server or unload models. No live v0.3.5 unload/restore/gameplay or installer upgrade/uninstall tests were performed. GitHub Windows CI and release build passed for implementation commit `8b649f4` ([build 37209621271](https://github.com/Vkuparin/gamepause-for-local-ai/actions/runs/37209621271)). The build compiled the portable ZIP and Inno Setup installer with pinned Rust 1.98.1. Downloaded artifacts matched both SHA-256 checksums; both packaged executables reported product version 0.3.5, dependency notices/licenses were present, and internal review/plan documents were absent. Live lifecycle, physical desktop appearance and installer upgrade/uninstall checks remain publication gates. Historical v0.2.0 lifecycle and performance results below retain their original versions and dates.

Results below describe v0.2.0 tested on Windows with LM Studio 0.4.25 on 2026-10-03, with earlier release evidence identified separately. Automated tests, metadata compatibility, live behavior, and benchmarks are separate evidence.

## Automated checks

42 tests pass (plus one interactive desktop test excluded from the default suite). Cargo formatting and Clippy checks pass with warnings treated as errors. Coverage includes validated configuration, atomic replacement, KeyValues/protobuf parser boundaries, executable path boundaries, nested installations, helper exclusions, startup command quoting, equivalent model identity representations, exact settings comparisons, and recovery behavior.

New v0.2.0 cases cover migration to automatic defaults, remembering an explicitly disabled setting, live settings persistence/rejection, searchable dashboard rows and recognition details, exact executable registration, newly installed Steam metadata without restarting, one-shot unfamiliar-process refresh, background utility and REDprelauncher exclusions, temporary-server cleanup on capture success/failure, recovery while automatic pausing is off, remembered game paths across restart, initial discovery gating, and clearing abandoned capture errors.

Recovery tests cover multiple models, empty snapshots, observation, grace periods, switching games, disabled detection, manual holds, journal-before-unload ordering, partial unload, partial restore after restart, failed server shutdown, game restart before/between restoration, and unknown/corrupt journal stages.

These tests do not prove compatibility with every launcher version or future LM Studio protocol.

## Tray crash regression (0.1.1)

The original 0.1.0 tray callback was reproduced in a private diagnostic build: leaving the popup open until the next timer tick caused a RefCell borrow panic and Windows exit code 0xc0000409, matching the reported crash. The fixed callback releases the UI-state borrow before entering Windows menu tracking and other native calls.

The regular unit suite holds a menu session open while invoking the actual timer callback, verifies error-state updates, rejects nested menu openings, and verifies reopening after dismissal. A separate interactive Windows test opens three distinct native popup menus and leaves each open across at least two timer callbacks before dismissal. It uses observation-only test state and does not contact LM Studio. The earlier Steam acceptance test below covers the original model lifecycle; this patch targets tray reentrancy.

## Local discovery compatibility

The v0.2.0 inventory found 37 game locations across Steam, Epic, Xbox, EA, Ubisoft Connect, and Battle.net using this PC's launcher metadata. Known background utilities are now filtered out (the earlier inventory contained 41 locations). No adapter errors were reported. This checks discovery, not every game's process behavior or a full live lifecycle on every launcher.

## Installed v0.2.0 Steam acceptance tests

The per-user installed app was upgraded and started through its normal background startup command. Automatic pausing was on through normal configuration migration/defaults. No active-mode argument, edited game list, or test-only detection bypass was used. The dashboard was closed during gaming.

The Witcher 3 was launched using Steam's Play button and REDlauncher's Play button, reached its main menu, and exited using its normal Exit menu action. Two complete cycles passed:

- With the HTTP server initially running, the currently loaded chat model was captured, unloaded, and the server stopped. After game exit and the normal 30-second delay, the model and running server returned and recovery cleared.
- With the HTTP server initially stopped and the model still loaded, capture temporarily started the server. During gaming the model inventory was empty and the server stopped. Automatic restoration returned the model and left the server stopped; recovery cleared. The server was then returned to the user's pre-test running state.
- An independent read-only verifier compared the restored variant, identifier, TTL policy, 98,304-token context, four parallel slots, all 11 current raw load fields, and all exposed native configuration fields against the baseline after each cycle. Both comparisons passed. This test used the user's one currently loaded model; it did not reintroduce the earlier embedding model.
- The real launch flow exposed a REDprelauncher helper being treated as a game. It is now excluded, covered by a regression test, and the corrected launcher-only state was checked before starting the actual game. Earlier busy-capture errors were also corrected to clear after an abandoned session with no journal.

The optimized interactive tray regression passed again: three native popup openings, each spanning at least two timer callbacks. The installed dashboard's search, recognition details, ignore/re-enable and automatic-pausing controls were checked. Running-app rows populated on demand. The optional restore delay was saved as 31 seconds without restarting and then returned to 30 seconds. The standard executable picker opened and cancelled without changing registration. Full executable registration is covered by unit tests. Optional controls remain hidden until Settings is opened. Opening the already-running installed app showed the dashboard without a second watcher.

These were game-menu sessions. No FPS/frame-time gain is claimed. Custom identifiers and non-null TTL restoration are implemented but have not been exercised in the live game tests. Complete live lifecycle coverage remains Steam only. New-installation behavior is tested with metadata fixtures, not by downloading a new game during this test.

## Earlier v0.1.0 Steam acceptance test

The Witcher 3 was launched through Steam and REDlauncher, reached the main menu, and exited normally. REDlauncher alone did not trigger pausing; the actual game process did.

- Captured a chat model with Q4_K_M quantization, 98,304-token context, four parallel slots, and 25 raw load fields, plus an embedding model with 2,048-token context.
- Unloaded both instances and stopped LM Studio's HTTP server.
- The first Rust restore exposed a CLI identity representation difference and a native-inventory association issue when loading by variant. The journal retained both originals. The loader was corrected to require the saved variant and load through the catalog key, with exact identity/configuration verification afterward. Recovery succeeded.
- The complete Steam launch/exit test was repeated with the corrected native watcher. Both models restored automatically after the 30-second delay. Every captured raw key/value setting and exposed native configuration field was verified, the original identifiers/TTL policies were retained, the server returned to running, and recovery cleared.
- A live background inference request caused pause to defer until idle. This is intentional: GamePause does not interrupt inference to force a pause. Continuous AI activity can therefore delay VRAM release; pause background agents before gaming.

Only a game-menu session was exercised. No FPS/frame-time gain is claimed. Custom identifiers and non-null TTL restoration are implemented but have not been exercised in the live game test. Launcher installations were inspected from all six launchers; complete live lifecycle coverage is Steam only.

## Watcher overhead

CPU share = process CPU seconds / wall seconds / logical CPU count × 100. Working set is recorded separately. Samples included a 30-second local metadata refresh. Child process CPU, initial Xbox package discovery, and model loading are outside these process-only samples. Heavy Xbox package refreshes defer while gaming.

| Implementation | Sample | CPU seconds | Logical CPUs | Total CPU share | Maximum working set |
|---|---:|---:|---:|---:|---:|
| Installed v0.2.0, dashboard closed | 46.31 s | 0.4062 s | 16 | 0.0548% | 14.07 MiB |
| Native Rust preview | 45.21 s | 0.5469 s | 16 | 0.0756% | 15.72 MiB |
| Earlier private Python prototype | 45.28 s | 1.6094 s | 16 | 0.2221% | 47.42 MiB |

These samples came from the same Windows 11 / RTX 5090 PC in the Witcher 3 menu. They are short observations, not a controlled cross-machine benchmark. The v0.2.0 sample used a freshly started background watcher, with its dashboard closed, and included a local inventory refresh. The older native/Python samples describe earlier builds. A paired gameplay frame-time benchmark remains separate work.

## Distribution validation

The per-user installer, Start menu entry, executable version/icon metadata, sign-in Run entry, and uninstall cleanup are checked locally. Config/recovery retention is verified separately from removal of installed files. Startup registration is checked; this is not a reboot/sign-in acceptance test.

The final portable executable was inspected to import only Windows system DLLs, without a separate Visual C++ runtime dependency. Binary releases are unsigned previews. They include documentation, third-party licenses, and SHA-256 checksums. CI checks the tracked Rust source on Windows; the release workflow builds tagged distributions.
