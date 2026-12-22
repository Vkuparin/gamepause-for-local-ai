# Shared hold interface

Other programs on the same PC can ask GamePause whether it manages the local inference engines, whether they are paused, and can keep them paused while they need the GPU. An image or video renderer is a typical user.

A program's pause is called a hold. Holds, running games and your own **Pause AI** are handled together: AI returns only when none of them is left, after the usual restore delay.

- A program can release only its own hold. It cannot end a pause caused by a game, by you or by another program, and it cannot force AI to resume.
- **Resume AI** in GamePause ends every program's hold. You stay in charge.
- Every hold expires, after one hour unless the program asks for another time or renews it. A hold can also be tied to a process and ends when that process exits.
- Holds work when automatic pausing is off. They are refused in observation mode, while detection is disabled and when no provider is enabled.
- Holds survive a GamePause restart.

The interface offers nothing else: no commands, paths, settings or model control. It is on whenever GamePause runs.

## From a script

`GamePause.exe` talks to the running GamePause with these switches and prints one JSON answer. It is a windowed program, so a script must capture its output, which also makes the script wait for it. On failure the answer has `"ok": false` and the exit code is 1.

| Switch | Effect |
|---|---|
| `--hold-status` | Report whether AI is managed and paused |
| `--hold-acquire NAME` | Ask for a pause. Options: `--ttl SECONDS` (10 to 86400), `--reason TEXT`, `--pid PID`, `--wait SECONDS` |
| `--hold-renew TOKEN` | Extend the hold. Option: `--ttl SECONDS` from now |
| `--hold-release TOKEN` | End the hold |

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

`name` is required, up to 64 characters. `reason`, `ttl_seconds` and `pid` are optional. Unknown fields are refused. Acquire returns `token` once; keep it, because it is the only way to renew or release the hold.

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
| `holds` | `game`, `manual`, and `external` with each hold's `name`, `reason` and `expires_in_seconds` |
| `engines` | Enabled providers with `id`, `kind`, `name`, `endpoint` if they have one, and `state` |
| `mode`, `interface_version`, `gamepause_version` | As named; the interface version is 1 |

An accepted acquire means the request is recorded, not that the GPU is free. Poll `status` until `paused` is true. It can be false for a moment after any program acquires a hold, until GamePause has checked again. `paused` covers only the engines GamePause manages. If another controller already holds an engine, `paused` stays false because GamePause did not free it.

A refused request has `"ok": false`, a `message` and one of these `error` codes: `bad_request`, `not_managing`, `too_many_holds` (16 at most), `unknown_token`, `not_saved` or `internal`. `unknown_token` on renew means the hold is over: it expired, or the user resumed AI. Stop using the GPU or acquire again.

While GamePause manages a Basalt server, do not send `/pause` or `/wake` to that server yourself. Basalt keeps one pause flag without an owner, so two controllers would undo each other. Use a hold instead.

## Security

The pipe admits only the current Windows user and SYSTEM, and refuses remote connections. Any program running as you can acquire a hold, see the names of the holds, and read the local addresses of the managed engines. It cannot read another program's token. GamePause keeps only a SHA-256 digest of each token, in `holds.json` in its data folder. Every read and write on the pipe has a two-second limit, so a stalled program cannot block the others for long.

One GamePause per Windows user serves the interface. A second one with another data folder runs without it and says so in its log.
