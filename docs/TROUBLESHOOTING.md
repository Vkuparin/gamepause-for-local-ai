# Troubleshooting

## Gather diagnostics

Open **Advanced > Diagnostics** and choose **Check enabled providers** for read-only evidence about LM Studio, Ollama, Hermes, Basalt and other AI apps. **Activity** shows recent state changes and can load the recent worker log. **Advanced > Recovery > Test round-trip...** runs a live pause and restore on request.

## Basalt

Open **Advanced > Basalt** and choose **Check configuration**.

- **Not running** while the server is up means nothing listens on the saved address. Compare it with the address Basalt was started with.
- A refused key means the saved key is not the server's. Enter it again and save.
- A missing hold API or a version message means the server is older than 0.10, or the address belongs to a proxy. Use Basalt's own address.
- **Held by another controller** means something else paused the server before GamePause did. Release it there; GamePause will not.

- **Basalt did not report its version** means that the server has not loaded a model yet and its API description does not match 0.10. If the server is new enough, send it one request.
- After a pause, Basalt may load its model as part of the release. If something else has taken the GPU memory by then, the release fails, and GamePause tries again. When the server says how much is missing, **Activity** shows it, for example **773 MiB short of GPU memory**. Close other programs that use the GPU, or lower the server's maximum context if it happens often. If GamePause started the server, its output is in `managed-<server>.log` in the data folder: choose **Open server log folder** on the Activity page. Otherwise look in the server's own log.

If GamePause [starts the server](USAGE.md#starting-the-server) and it does not come up, the Basalt page shows what it waits for.

- **Start failed** means the script or server ended within 5 minutes. Look at the end of `managed-<id>.log` in the data folder, and run the script by hand to compare.
- If the server runs but the page says **Starting**, the address differs from the one the server uses, or it is still loading.
- If the script ends at once while the server keeps running, it uses `start` or opens another window. Run the server directly in the script.
- If `managed-servers.json` cannot be read, GamePause starts nothing, because it may already have started the server. Check that the server is not running, quit GamePause, delete that file and start GamePause again.

## Hermes local models

Enable **Advanced > Hermes** and keep Hermes open. If discovery fails, set its data directory explicitly and repeat diagnostics. GamePause verifies the control token, process birth identity, local endpoint owner and managed engine; a custom OpenAI endpoint alone is insufficient. Named profiles, remote backends and ambiguous owners are refused.

Generating, loading or queued requests defer pausing. Stop long-running agents if you need memory promptly. The native runtime off switch also saves Hermes's enabled setting; GamePause records that obligation before stopping it. If Hermes closes during a pause, reopen it and choose **Resume AI** to finish recovery. Changed model content, engine or preferences retain the journal. Do not delete it to hide an error.

If pause reports no verified control owner, keep Hermes Desktop open. Version 2.6.1 recognizes a gateway-owned router and uses a checkpointed gateway close/reopen fallback; it does not mistake the model worker for a second provider. Existing version-5 settings keep their saved Hermes enabled/disabled choice.

The live context may differ from the context override shown in Hermes settings. GamePause captures the live value and verifies supported fields after replay. A live native pause/start and Qwen3.8-27B-UD-Q4_K_M replay passed on CUDA llama.cpp b11370. Model loading waits for inventory readiness before final verification; timeout or conflicting state retains recovery. Explicitly restarting Hermes's runtime can override a completed gaming pause.

Reports, `status.json`, `inventory.json`, and rotated `gamepause.log` files are in `%LOCALAPPDATA%\GamePause`. Use `--data-dir DIRECTORY` consistently for a custom installation. Doctor reports independent probe outcomes without changing LM Studio model/server state; unavailable CLI, busy inference, protocol errors, or unwritable storage do not discard all results. WS compatibility is unknown when the server is stopped or no model is loaded. **Test round-trip** is disruptive: it persists recovery, unloads, confirms an empty inventory, restores and compares settings. Close games and finish inference first. Existing/corrupt recovery blocks a new verify. Failed or deferred restoration remains in `state.json`; use **Resume AI** after games exit. The report uses `capture`, `unload`, `verify-unloaded`, `restore`, and `verify-fields`. Actual WS operation logs include the instance and `lm=cli:...`; this identifies the CLI version, not an independently measured server version. Review and redact reports before posting them.

## A game is missed

Check `inventory.json` after an inventory refresh. Newly installed launcher games normally appear within 30 seconds; Xbox package metadata can take five minutes when idle. Use **Advanced > Detection > Refresh game list** in the dashboard for a manual update. A game started before its installation metadata appears may be detected after the next refresh.

Open **Running apps**, select the actual game, and choose **Add selected as game**, or use **Add game…** to browse for its executable. No restart is needed. Protected processes cannot always be inspected without elevation; GamePause deliberately runs without administrator rights. The inaccessible-process count includes Windows services and does not mean all those processes are games.

## A helper is treated as a game

Select its game entry and click **Ignore**. If it had already paused AI, AI returns after the restore delay. Advanced exclusions also support executable names/globs and directories. Keep custom roots narrow. Built-in exclusions cover common launcher, installer, crash reporting, and anti-cheat helpers; unusual helpers need explicit exclusions.

## AI does not pause

Verify **Automatically pause AI while gaming** is checked and the game is enabled. Keep LM Studio open; its server is handled automatically. Diagnostics should show the LM Studio CLI version and server state. Busy inference/queued requests defer capture; retry occurs after the backoff interval. A capture failure leaves models loaded and reports the error.

If the CLI is missing, install/bootstrap it in LM Studio or choose the file under **Advanced > LM Studio > LM Studio command-line tool (lms.exe)**. GamePause stays running and looks again every 30 seconds. Native API or WebSocket failures can indicate a port, token, server, or LM Studio protocol compatibility problem. Upgrading LM Studio may require an updated GamePause version.

## An AI app cannot be updated while AI is paused

A pause unloads models but leaves some programs running, and Windows locks the files of a running program. Choose **Stop AI for updates** in the tray menu, update the app, then choose **Resume AI**. See [Stopping AI for updates](USAGE.md#stopping-ai-for-updates).

If GamePause says that its record of stopped programs is unreadable, start the programs yourself and choose **Resume AI**. The record is `state.update.json` in the data folder.

## AI does not restore

Wait until every game that pauses AI has exited, or set it to Off, then allow the configured 30-second delay and model load time. Manual pause can hold a session open. Check `last_error` in `status.json` and the log. Reopen LM Studio if you closed it.

Recovery checks exact model selection, identifiers, TTL policy, raw load fields, and native configuration. A mismatch preserves `state.json`; it does not silently accept different settings. Missing model files, changed settings, or a conflicting instance with the same identifier need resolution. Restore manually in LM Studio if necessary, comparing the saved journal. Do not delete the journal just to dismiss an error.

Normally **Resume AI** retries recovery. If GamePause will not stay open, quit it, close games and retry once from a terminal; a message box reports the result:

```powershell
& "$env:LOCALAPPDATA\Programs\GamePause\GamePause.exe" --restore
```

## Startup or multiple-instance problems

Enable **Start when I sign in to Windows** and check Windows Startup apps. The executable must still exist at the registered path. Opening GamePause again shows its existing dashboard; a second watcher using the same data directory is prevented. Quit the first instance before diagnostics/recovery or use a separate data directory for read-only experiments.

## Models reload during gaming

Keep LM's `providers[].connection.stop_server_during_gaming` enabled. Pause clients that independently restart the server, control models through other interfaces, or load models from LM Studio's UI. GamePause unloads captured instances; it does not prevent every later model load. Ollama leaves the user-owned service running and does not fight later client reloads.
