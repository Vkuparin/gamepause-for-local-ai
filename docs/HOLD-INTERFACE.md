# Shared hold interface

Other programs on the same PC can ask GamePause whether it manages the local inference engines, whether they are paused, and can keep them paused while they need the GPU. An image or video renderer is a typical user.

A program's pause is called a hold. Holds, running games (except those set to Off or ignored) and your own **Pause AI** are handled together: AI returns only when none of them is left, after the usual restore delay. A program can ask to [skip that delay](#restoring-without-the-delay).

- A program can release only its own hold. It cannot end a pause caused by a game, by you or by another program, and it cannot force AI to resume.
- **Resume AI** in GamePause ends every program's hold. You stay in charge.
- Every hold expires, after one hour unless the program asks for another time or renews it. A hold can also be tied to a process and ends when that process exits.
- Holds work when automatic pausing is off. They are refused in observation mode, while detection is disabled and when no provider is enabled.
- Holds survive a GamePause restart.

The interface offers nothing else: no commands, paths, settings or model control. It is on whenever GamePause runs.

## From a script

`GamePause.exe` talks to the running GamePause with these switches and prints one JSON answer. It is a windowed program, so a script must capture its output, which also makes the script wait for it. On failure the answer has `"ok": false` and the exit code is 1. If GamePause refused the request, `error` holds the [code](#answers).

| Switch | Effect |
|---|---|
| `--hold-status` | Report whether AI is managed and paused |
| `--hold-acquire NAME` | Ask for a pause. Options: `--ttl SECONDS` (10 to 86400), `--reason TEXT`, `--pid PID`, `--wait SECONDS`, `--if-unheld`, `--min-idle SECONDS` |
| `--hold-renew TOKEN` | Extend the hold. Options: `--ttl SECONDS` from now, `--pid PID`, `--reason TEXT` |
| `--hold-release TOKEN` | End the hold. Option: `--fast-restore` |

With `--wait`, acquire returns only after the pause is verified and the hold is confirmed to be still yours. The `--ttl` time starts again at that point. If the pause is not verified in time, the hold is released again and the command fails. It also fails if the hold expired or the user resumed AI while it waited. The message says whether the hold was released, had already ended or may still be active.

```powershell
$gamepause = "$env:LOCALAPPDATA\Programs\GamePause\GamePause.exe"
$hold = & $gamepause --hold-acquire "My renderer" --pid $PID --wait 180 | Out-String | ConvertFrom-Json
if (-not $hold.ok) { throw $hold.message }
try {
    # Use the GPU here.
} finally {
    & $gamepause --hold-release $hold.token | Out-Null
}
```

## From a program

Connect to the named pipe `\\.\pipe\GamePause.Hold.v1.<SID>`, where `<SID>` is the security identifier of the current Windows user. `status.json` also gives the full name under `hold_interface.pipe` while the interface is open. Send one JSON object on one line, at most 4096 bytes, read one line back, and close the connection. Each connection carries one request. If the pipe is busy, try again shortly.

```json
{"op": "status"}
{"op": "acquire", "name": "My renderer", "reason": "Rendering", "ttl_seconds": 1800, "pid": 1234}
{"op": "renew", "token": "...", "ttl_seconds": 1800}
{"op": "release", "token": "..."}
```

`name` is required, up to 64 characters. `reason`, `ttl_seconds` and `pid` are optional. Unknown fields are refused. Acquire returns `token` once; keep it, because it is the only way to renew or release the hold. It also returns `hold_id`, which is public: `status` lists the same value, so a program can recognize its own hold.

GamePause 2.9 added these optional fields. An older version refuses a request that contains one, so check `gamepause_version` in `status` first.

| Request | Field | Effect |
|---|---|---|
| `acquire` | `"if_unheld": true` | Refuse with `already_held` while a game runs, or while the user or another program keeps AI paused. The check and the new hold are one step, so of several programs that use this option only one gets the GPU. A program that acquires without it can still join later |
| `acquire` | `"min_idle_seconds": 300` | Refuse with `not_idle` unless every engine that reports its use has been idle this long (1 to 86400) |
| `renew` | `"pid": 5678` | Tie the hold to another running process instead, for example from a launcher to its worker. Without the field the process stays the same |
| `renew` | `"reason": "..."` | Replace the reason |
| `release` | `"fast_restore": true` | [Skip the restore delay](#restoring-without-the-delay) |

`renew` always sets the time again: to `ttl_seconds`, or to one hour without it.

```python
import json

def ask(pipe_name, request):
    with open(pipe_name, "r+b", buffering=0) as pipe:
        pipe.write(json.dumps(request).encode() + b"\n")
        answer = b""
        while not answer.endswith(b"\n"):
            chunk = pipe.read(4096)
            if not chunk:
                raise OSError("GamePause closed the connection")
            answer += chunk
    return json.loads(answer)
```

## Answers

Every successful answer has `"ok": true` and a `status` object:

| Field | Meaning |
|---|---|
| `managing` | GamePause is in control of at least one enabled engine |
| `paused` | Every managed engine is verified unloaded, stopped or not running. Wait for this before using the GPU |
| `state` | `running`, `pausing`, `draining`, `paused`, `resuming`, `recovering`, `attention`, `testing`, `unavailable`, `starting` or `not_managing` |
| `holds` | `game`, `games` with the names of the running games that pause AI, `manual`, and `external` with each hold's `id`, `name`, `reason`, `pid` and `expires_in_seconds` |
| `engines` | Enabled providers with `id`, `kind`, `name`, `endpoint` if they have one, `state`, [`paused_verified`](#one-engine), [`activity`](#how-busy-an-engine-is) and, for a server that GamePause starts, [`server`](#a-server-that-gamepause-starts) |
| `mode`, `interface_version`, `gamepause_version` | As named; the interface version is 1 |

An accepted acquire means the request is recorded, not that the GPU is free. Poll `status` until `paused` is true. It can be false for a moment after any program acquires a hold, until GamePause has checked again. `paused` covers only the engines GamePause manages. If another controller already holds an engine, `paused` stays false because GamePause did not free it.

A refused request has `"ok": false`, a `message` and one of these `error` codes: `bad_request`, `not_managing`, `too_many_holds` (16 at most), `unknown_token`, `already_held`, `not_idle`, `unknown_state`, `not_saved` or `internal`. `unknown_token` on renew means the hold is over: it expired, or the user resumed AI. Stop using the GPU or acquire again. `unknown_state` means GamePause cannot answer `if_unheld` or `min_idle_seconds` yet; ask again after a few seconds. `--hold-acquire` does that by itself for up to 15 seconds.

While GamePause manages a Basalt server, do not send `/pause` or `/wake` to that server yourself. Basalt keeps one pause flag without an owner, so two controllers would undo each other. Use a hold instead.

### One engine

`paused` waits for every managed engine, so a problem with one keeps it false. While the user has stopped AI for updates, GamePause pauses nothing, so `paused` turns false if an AI program is opened in the meantime. If you need only one engine out of the way, read its `paused_verified`. It is true when GamePause has verified that this engine is unloaded, stopped or not running, in a check that had already seen the newest hold. It is false while AI is being restored and when another controller holds the engine. `state` alone promises neither.

### How busy an engine is

`activity` is known only for a Basalt server that GamePause [controls through its API](USAGE.md#basalt). For other engines it is always `null`.

| Field | Meaning |
|---|---|
| `listening` | Whether anything listens on the server's address. If not, the other values are `null` |
| `running`, `queued` | Requests in progress and waiting |
| `idle_seconds` | Time since a request last started or finished, 0 while one is in progress. Loading a model also counts as use, so the time starts again after a restore |
| `requests` | Requests served so far. A different number than before means that somebody used the model |
| `age_seconds` | Age of this reading |

GamePause asks the server only while programs use this interface, about once per check. The first answer after a quiet minute therefore has `"activity": null`; ask again after a few seconds. It is also `null` when the server did not answer. `idle_seconds` alone is `null` when the server's answer does not cover all of its models, which can happen if it serves several.

Limits to know about:

- A request can arrive just after the reading. It is not cut off: Basalt finishes the requests it has accepted before it unloads.
- While Basalt is paused it refuses new requests and does not count them, so GamePause cannot tell that somebody tried to use it. A long batch that should give way to other users has to release its hold between items.

### A server that GamePause starts

GamePause can [start a Basalt server](USAGE.md#starting-the-server) and keep it running. Such an engine has a `server` object. Other engines do not have the field.

| Field | Meaning |
|---|---|
| `state` | `not_running`, `waiting`, `starting`, `backing_off` or `running` |
| `reason` | Why it waits or why the last start failed, as text for people. Absent if there is nothing to say |
| `retry_in_seconds` | Time until the next try. Only while `backing_off` |
| `failed_starts` | Short runs in a row |

A server that is still starting uses the GPU without being paused, so `paused` and `paused_verified` stay false during a start. If you acquire a hold then, GamePause stops the start and reports `paused` once its processes are gone. A hold also keeps the server from starting. `fast_restore` skips the delay before a start too.

### Restoring without the delay

The restore delay is there because a game often starts again right after it closes. A program that has freed the GPU can release its hold with `"fast_restore": true`, and AI returns at once. The full delay still applies if a game or the user's own pause was part of the same pause, if another hold is left, or if GamePause was restarted meanwhile.

A hold tied to a process ends with that process and then keeps the delay. If your worker exits before you release, move the hold back to your own process with `renew` and `pid` first.

## Security

The pipe admits only the current Windows user and SYSTEM, and refuses remote connections. Any program running as you can acquire a hold, see the names, reasons and process ids of the holds and the names of running games, and read the local addresses and use of the managed engines. It cannot read another program's token. GamePause keeps only a SHA-256 digest of each token, in `holds.json` in its data folder. Every read and write on the pipe has a two-second limit, so a stalled program cannot block the others for long.

One GamePause per Windows user serves the interface. A second one with another data folder runs without it and says so in its log.
