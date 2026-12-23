# GamePause for Local AI

[![CI](https://github.com/Vkuparin/gamepause-for-local-ai/actions/workflows/ci.yml/badge.svg)](https://github.com/Vkuparin/gamepause-for-local-ai/actions/workflows/ci.yml)
[![MIT](https://img.shields.io/badge/license-MIT-155e75.svg)](LICENSE)
[![Windows x64](https://img.shields.io/badge/platform-Windows_x64-155e75.svg)](docs/INSTALLATION.md)

**Give your games the VRAM. Get your local AI back afterward.**

GamePause is a small Windows tray app for people who run local AI on their gaming PC. When a game starts, it unloads your models. When you stop playing, it brings them back.

![A real session: AI running, paused when a game starts, restored after it closes](docs/images/pause-cycle.gif)

**[Download the latest release](https://github.com/Vkuparin/gamepause-for-local-ai/releases/latest)** · [Installation guide](docs/INSTALLATION.md) · [Changelog](CHANGELOG.md)

## Works with

- **LM Studio**, **Ollama** and **Hermes**. These are on from the start.
- **Basalt** 0.10 or later. GamePause asks the running server to unload and hold new requests, then releases it after the game. The server process keeps running, unless you choose [Stop AI for updates](docs/USAGE.md#stopping-ai-for-updates). If you want, GamePause can also start the server for you and [keep it running](docs/USAGE.md#starting-the-server). Enter its address and API key under **Advanced > Basalt**.
- **Other local servers**, such as llama.cpp or KoboldCpp. GamePause can stop the program and start it again afterward.

Basalt support is new and has had only limited testing with a real server. See [what has been tested](docs/VALIDATION.md#tested-versions) and [what each app gets back](docs/USAGE.md).

## Other apps can use it too

Games aren't the only programs that want the GPU. An image generator, a video renderer or your own script can ask GamePause to pause AI, wait until the memory is free, and let go when it's done:

```powershell
$gamepause = "$env:LOCALAPPDATA\Programs\GamePause\GamePause.exe"
$hold = & $gamepause --hold-acquire "My renderer" --wait 180 | Out-String | ConvertFrom-Json
if (-not $hold.ok) { throw $hold.message }
# use the GPU
& $gamepause --hold-release $hold.token | Out-Null
```

Apps can also check whether AI is running or paused. They can only end their own pause, never yours or a game's, and **Resume AI** always overrides them. The [shared hold interface](docs/HOLD-INTERFACE.md) guide covers the commands and the named pipe for apps.

## Get started

1. Install **Setup.exe** from the [latest release](https://github.com/Vkuparin/gamepause-for-local-ai/releases/latest), or use [Scoop](https://scoop.sh):

   ```powershell
   scoop bucket add gamepause https://github.com/Vkuparin/gamepause-for-local-ai
   scoop install gamepause
   ```

2. Use your AI apps as usual.
3. Play something.

Games from the major launchers are found automatically. If one is missed, open **Running apps** while it runs and choose **Add as game**.

The files are unsigned, so Windows may show a warning. Each release includes SHA-256 checksums.

![GamePause dashboard: LM Studio and Ollama paused while a game runs](docs/images/dashboard-dark.png)

## Good to know

- If a model is generating when a game starts, GamePause waits for it to finish. Stop long-running agents first if you need the memory right away.
- Conversations and caches held in memory are not preserved.
- What was paused is saved to disk first. After a crash, start GamePause again and it finishes the restore.
- It all stays on your PC, with no telemetry.

## Read more

These go into full detail, for the curious and for coding agents.

- [Usage and recovery](docs/USAGE.md): how each AI app is paused and restored
- [Shared hold interface](docs/HOLD-INTERFACE.md): control GamePause from another program
- [Configuration](docs/CONFIGURATION.md): every setting
- [Troubleshooting](docs/TROUBLESHOOTING.md): diagnostics and common problems
- [Validation](docs/VALIDATION.md): what was tested, and what wasn't
- [Development](docs/DEVELOPMENT.md): build, architecture and releases. Agents should start with [AGENTS.md](AGENTS.md).

Bug reports and fixes are welcome; see [Contributing](CONTRIBUTING.md) and [Security](SECURITY.md). GamePause is [MIT licensed](LICENSE) and not affiliated with any of the apps it works with.
