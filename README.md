<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/workdive-logo-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/workdive-logo-light.png">
  <img alt="WorkDive" src="assets/workdive-logo-light.png" width="300">
</picture>

# WorkDive

**Native Rust desktop control agent for Linux / macOS / Windows, plus an Android companion app.**
**Speak or type an instruction, let any model plan it, and keep the safety gate on your machine — physical takeover, local confirmation, zero Electron.**

<p>
  English |
  <a href="README.zh-CN.md">简体中文</a> |
  <a href="docs/i18n/README.ja.md">日本語</a> |
  <a href="docs/i18n/README.ko.md">한국어</a> |
  <a href="docs/i18n/README.es.md">Español</a> |
  <a href="docs/i18n/README.pt-BR.md">Português</a> |
  <a href="docs/i18n/README.ru.md">Русский</a>
</p>

<p>
  <a href="https://gitee.com/jimibot/workdive/releases/tag/v0.7.32"><img alt="Release v0.7.32" src="https://img.shields.io/badge/release-v0.7.32-D94E28?style=flat-square"></a>
  <a href="LICENSE-MIT"><img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-111214?style=flat-square"></a>
  <img alt="Platforms" src="https://img.shields.io/badge/platform-Linux%20|%20macOS%20|%20Windows%20|%20Android-555555?style=flat-square">
  <a href="skills/workdive/SKILL.md"><img alt="Works with WorkBuddy, DeepSeek Harness, OpenCode" src="https://img.shields.io/badge/works%20with-WorkBuddy%20|%20DeepSeek%20Harness%20|%20OpenCode-111214?style=flat-square"></a>
</p>

<img alt="WorkDive v0.7.32 overview: desktop agent and Android app sharing one engine" src="assets/workdive-overview.png" width="880">

<img alt="WorkDive v0.7.32 architecture: desktop runtime and Android agent paths" src="assets/workdive-architecture.png" width="880">

<sub>Top: the desktop agent and the Android app share one engine (v0.7.32). Bottom: the three lanes of trust — entry points, the local single-writer runtime with its Confirm gate, and the platform backends; on Android, accessibility screenshots replace the screen-share consent dialog.</sub>

</div>

WorkDive is a local desktop control agent: it turns a spoken or typed instruction into screen capture, pointer/keyboard control, and on-screen annotation driven by any model, behind a local safety gate that is independent of the model. No Electron shell, and the default path runs with zero CUDA. The repository also ships a standalone **Android app** (Kotlin, in-process speech recognition + accessibility injection).

---

## Contents

- [Capabilities](#capabilities)
- [Architecture](#architecture)
- [Feature guide](#feature-guide)
- [Android app](#android-app)
- [Quick start](#quick-start)
- [Configuration](#configuration)
- [Safety and data boundary](#safety-and-data-boundary)
- [Repository layout](#repository-layout)
- [Build and test](#build-and-test)
- [Screenshots](#screenshots)
- [Task execution time](#task-execution-time)
- [Measured platforms](#measured-platforms)
- [WorkDive vs OpenAI Skydive](#workdive-vs-openai-skydive)
- [Documentation and community](#documentation-and-community)

---

## Capabilities

| Capability | Details |
| --- | --- |
| **Any model, five swappable roles** | `Speech / Brain / Decide / Motor / Verify` are configured independently; only `Brain` is required, and the defaults (`decide=local`, `motor=direct`, `verify=os`) need zero CUDA. |
| **One binary, no Electron** | All UI is drawn in Rust (tiny-skia + cosmic-text) with native windows as shells only; the current macOS release binary is ~30 MB including the in-process SenseVoice runtime, with model weights downloaded separately. |
| **Local safety gate** | Execution modes (`standard` / `step_confirm` / `dry_run` / `guide`), action pacing (`calm` / `standard` / `fast`), a local `Confirm` card, repeat and no-progress guards, and a per-session spend limit. |
| **Voice interaction** | Local speech recognition: macOS / Windows builds run SenseVoice in-process via sherpa-onnx (no Python, committed at pauses); Linux or an absent model falls back to the `tools/stt` launcher scripts (whisper.cpp / SenseVoice), or any OpenAI-compatible transcription endpoint. Realtime voice models (Gemini Live / Qwen Omni) use `passthrough`. |
| **One control surface, many entry points** | `workdive ui` terminal console, 18 general CLI subcommands (all with `--json`), an MCP server (6 desktop tools), local ACP uplinks, and the native HUD/tray all drive the same `Host` / daemon IPC. |
| **Four desktop backends** | Linux X11, Linux Wayland (KWin / wlroots), macOS (ScreenCaptureKit + CGEvent + AppKit), Windows (GDI + SendInput + layered HUD). |
| **Android app** | Runs standalone on the phone: on-device SenseVoice recognises the instruction, a screenshot + tool-call loop plans, and an accessibility service injects touch/text. |

---

## Architecture

<img alt="WorkDive architecture: one instruction, three lanes of trust (desktop runtime and Android app)" src="assets/workdive-architecture.png" width="880">

<sub>One instruction, three lanes of trust — entry points never touch your keyboard, models never touch your desktop, and only the local runtime does, always stoppable by hand. Left: the desktop runtime (one Rust binary: daemon + HUD + CLI). Right: the Android app (Kotlin: foreground service + accessibility injection, no screen-share dialog).</sub>

---

## Feature guide

### 1. Entry points

| Surface | How to start | What you get |
| --- | --- | --- |
| **Terminal console** | `workdive ui` | Two-stage first-run wizard (system permissions, then model setup); four views `Live` / `Models` / `Activity` / `System`; 7 languages. |
| **Direct session** | `workdive run [--prompt TEXT] [--text-only] [--headless]` | Voice or text control of the desktop; local speech is warmed at startup; `quit` exits. |
| **Coding-agent MCP** | `workdive connect claude-code` (`codex` / `opencode` / `cursor` / `antigravity`) | Adds or removes only WorkDive's own MCP entry, leaving existing provider config untouched; exposes 6 tools. |
| **Local ACP uplinks** | `workdive uplink list / prompt / cancel / steer / progress` | Drives local CLI agents (`claude-agent-acp`, `codex-acp`, `qwen --acp`, `gemini --acp`, `qodercli --acp`) and routes permission requests to the native confirmation card. |
| **Resident daemon** | `workdive daemon run / start / stop / status / logs` | Single-writer background process owning the desktop session and IPC; other entries attach to the same control. |
| **Native HUD / tray** | open `WorkDive.app` or `daemon run` | Three HUD styles (Pill / Companion / Tray-only); the panel switches models and styles, pauses/resumes, records, and quits. |

**18 general CLI subcommands**: `config`, `provider`, `credential`, `ui`, `daemon`, `memory`, `session`, `record`, `uplink`, `connect`, `disconnect`, `usage`, `history`, `self-check`, `run`, `doctor`, `bench`, `mcp`; Linux builds with the `wayland` feature add `register` (19 total). Every command supports `--json`.

**Six MCP tools**:

| Tool | Purpose |
| --- | --- |
| `desktop_observe` | Capture a HUD-free JPEG plus monitor geometry; accepts `monitor_id`, `max_size`, `roi`, `since_observation_id`. |
| `desktop_act` | Submit one action, Update or guarded `workflow` (1–12 steps, each admitted on its own, optional `checkpoints`) with the observed envelope; `return_observation` attaches the post-action frame. `guide` blocks desktop input, `dry_run` returns a plan, `step_confirm` and destructive actions require local confirmation. |
| `overlay_annotate` | Append up to 64 shapes — `circle`, `ellipse`, `box`, `arrow`, `line`, `curve` (smooth spline through 2–64 points), `label` (multi-line notes), `formula` (LaTeX math typeset locally with RaTeX) — each accepting an optional `color` (`ink`, `red`, `orange`, `yellow`, `green`, `blue`, `purple`, `pink`, `brown`, `white`, `black`, `grey`, `cyan`) and `fill` wash; an empty list clears the canvas; only available in `guide` mode. |
| `session_status` | Read the current session state and revision counters. |
| `session_resume` | Read-only check of whether control resumed; cannot clear pause, stop, edit, or a pending review. |
| `session_stop` | Stop automation, release held input, and flush audio. |

### 2. Control core and safety gate

- **Single writer**: `DesktopClaim` takes an advisory lock on `~/.config/workdive/run/runtime.lock` so at most one process operates the desktop at a time; `Control Owner` is the only session-state writer, and other entries only send it messages.
- **Session state machine**: `Ready → Listening → Running → Paused / Editing / Reviewing / Terminated`. `Editing` is in-HUD text entry; `Reviewing` waits for local confirmation.
- **Execution modes** (`[control].execution_mode`):
  - `standard` (default): routine actions run directly, risky actions stop at the local `Confirm` card.
  - `step_confirm`: every action needs local confirmation first.
  - `dry_run`: produce an execution plan without injecting input.
  - `guide`: allow on-screen annotation only; block all desktop input.
- **Action pacing** (`[control].pacing`): `calm` (300 ms hover, cancels if the pointer drifts ≥ 3 px before pressing) / `standard` / `fast`.
- **Physical takeover** (`[control].takeover_pauses = true`, on by default): moving the pointer past the deadband or pressing any key pauses the session and releases held inputs, because the pointer belongs to the operator; a jitter inside `deadband_px` is ignored. Set it to `false` when incidental input should not interrupt a watched turn; `Esc` and the Stop button always work.
- **Instant stop**: single `Esc` pauses, double `Esc` terminates immediately (`Terminated`); the HUD trailing pause/play button or `Space` toggles pause/resume.
- **Local confirmation**: risky actions stop at the `Confirm` card, which only a physical click or an exclusive shortcut can approve; MCP, synthetic events, and the model itself cannot approve it. On Wayland, when the backend cannot verify input provenance the card returns `Unavailable` (fail-closed).
- **Guards**: `RepeatGuard` blocks repeated identical actions, `ProgressGuard` pauses after 3 consecutive captures with no screen/focus progress, and `SessionMeter` + `BudgetGuard` stop paid calls before exceeding the session limit.
- **HUD exclusion**: WorkDive omits its own overlay from captured frames.

### 3. Five-role inference router

| Role | Job | Built-in default (no model needed) |
| --- | --- | --- |
| `speech` | Speech-to-text, or pass raw audio through for realtime models | `disabled` (`passthrough` for realtime models) |
| `brain` | Read the goal and screenshot, plan the next step | **DeepSeek official API** (`deepseek-chat`, key from `DEEPSEEK_API_KEY`) when no config exists |
| `decide` | Fast yes/no/choice guardrails (addressability, risk escalation, watch conditions) | `local` (deterministic rules) |
| `motor` | Translate a target into pointer coordinates | `direct` (direct coordinates, zero CUDA) |
| `verify` | Check whether an action changed the expected screen/window state | `os` (instant OS predicates, zero CUDA) |

- **15 provider kinds**: `openai-compat`, `openai-responses`, `anthropic`, `deepseek-chat`, `gemini-live`, `gemini-http`, `qwen-omni-realtime`, `ollama`, `sglang-omni`, `systemone`, `openai-decisions`, `openai-transcribe`, `openai-grounding`, `vla-msgpack`, `aggregate`.
- **Explicit model IDs**: generic/local kinds without `model` fail configuration; only `deepseek-chat`, `gemini-live`, and `qwen-omni-realtime` keep aligned defaults.
- **Reusable providers**: one provider can serve several roles, each overriding `model`.
- **Credential isolation**: config stores only references (`api_key_env` / `credential_name`); literal keys are rejected. Secrets live in `~/.config/workdive/env` (0600), written only through stdin.
- **Billing and telemetry**: estimated micro-USD per provider, written to per-day `usage-*.jsonl` / `history-*.jsonl`.

### 4. Four desktop backends

| Platform | Capture | Input injection | Overlay |
| --- | --- | --- | --- |
| **Linux X11** | MIT-SHM (composited fallback) | XTest + XI2 monitoring | Native window, `overlay/x11.rs` |
| **Linux Wayland** | KWin `ScreenShot2` / portal ScreenCast / wlroots `grim` | portal RemoteDesktop virtual pointer; confirmation only when physical origin is verifiable | `wlr-layer-shell` (`overlay/wayland/`) |
| **macOS** | ScreenCaptureKit (Quartz fallback on older systems) | CGEvent injection with `CGPreflight*` permission checks | AppKit `NSPanel` three panels, safe-area aware |
| **Windows** | GDI BitBlt | SendInput + clipboard input for CJK | Layered window (DWM, 100% / 150% DPI), tray recovers on `TaskbarCreated` |

macOS needs three grants: **Screen Recording, Accessibility, Input Monitoring**; the first-run graphical wizard requests each. The HUD supports automatic scaling (0.5–3.0), six dock anchors, notch avoidance via `--hud-top-offset`, and can be dragged to any position and persisted in `ui.hud_position`.

---

## Android app

The `android/` project is a standalone installable app (Kotlin, package `com.workdive.overlay`, `minSdk 33` / `targetSdk 36`) that does not depend on the desktop daemon.

```
microphone (voice instruction) ──► Silero VAD gate (APK assets/vad) ──► on-device SenseVoice (sherpa-onnx, in-process)
text field / Execute pill ────────────────────────────────────────────────┤ recognised text instruction
                                                                          ▼
                                  AgentService (foreground service, microphone type)
                                                                          │
              ScreenCapture (AccessibilityService.takeScreenshot() → Bitmap, long edge ≤1056)
                                                                          │
              PhoneAgent (OpenAI-compatible Chat Completions function-call loop, 7 tools, ≤12 steps)
                                                                          │ tap / long_press / swipe / input_text / press_key / open_app / scroll
                                                                          ▼
              InputBackend (AccessibilityService injects touch and text)
```

- **Live transcript while speaking**: `VoiceInput` decodes a sliding 7 s tail window every 500 ms on a background thread (first tick 350 ms after speech is detected) and shows 「听到：…」 on the home screen; after 900 ms of trailing silence the final utterance replaces it as 「指令：…」 and starts the agent.
- **VAD**: a bundled Silero VAD model (1.8 MB, MIT, `assets/models/silero-vad/silero_vad.onnx` shipped in the APK via Gradle `vadAssets`) gates speech; the RMS threshold is only a fallback when the detector cannot open.
- **On-device speech recognition**: the SenseVoice-Small int8 model (~228 MB) is **not shipped in the APK**; it is downloaded automatically in the background on first launch from ModelScope (domestic CDN) with fallback mirrors, 4 parallel HTTP Range connections with resume and SHA-256 verification, then loaded by sherpa-onnx. Settings → 语音识别 shows progress and offers pause/retry/delete.
- **Screenshots without consent dialogs**: capture uses `AccessibilityService.takeScreenshot()` (API 31+, `canTakeScreenshot="true"`), so there is no MediaProjection prompt and no screen-share chip; retries once after 350 ms when throttled. `FLAG_SECURE` windows cannot be captured.
- **Models**: defaults point at the official DeepSeek API (`https://api.deepseek.com/chat/completions`, `deepseek-chat`) with an **empty API key** — enter your own key in「设置 → 模型配置」, which also edits the endpoint, model ID, and an optional HTTP proxy for API calls.
- **Diagnostics**:「设置 → 诊断与测试」runs on-device recognition on a bundled sample WAV and shows logs, separating “bad model” from “microphone never heard anything”.
- **Permissions**: microphone + accessibility service (gestures, text, screenshot capability) + notifications; no overlay permission and no screen-sharing consent.
- **Self-touch guard**: while the agent runs, taps on WorkDive's own UI are blocked (so the model cannot hit Stop) and status/navigation bars are skipped.

Build and unit tests (JDK 21 + Android SDK `platforms;android-36` + `build-tools;36.0.0`):

```sh
cd android
export JAVA_HOME=$(/usr/libexec/java_home -v 21)   # or your JDK 21 path
./gradlew --no-daemon testDebugUnitTest assembleDebug
# output: app/build/outputs/apk/debug/app-debug.apk (~17 MB; the 228 MB speech model downloads after install)
```

The built-in default in `BuildConfig` is the official DeepSeek API (`https://api.deepseek.com/chat/completions` · `deepseek-chat`) with **no key**; an optional, **gitignored** `android/secrets.properties` (`DEFAULT_MODEL_ENDPOINT` / `DEFAULT_MODEL_ID` / `DEFAULT_MODEL_API_KEY`, blank or absent for the default) can override it for a local build. See [android/README.md](android/README.md) for the fuller usage notes.

---

## Quick start

### Option 1: let your coding agent install it

Paste this into WorkBuddy, DeepSeek Harness, or OpenCode:

```text
Read https://gitee.com/jimibot/workdive/raw/main/skills/workdive/SKILL.md and set up WorkDive for me. Install the binary, run `workdive doctor --json`, and register it with `workdive connect <claude-code|codex|opencode|cursor|antigravity>` without changing existing providers or environment variables.
```

Other hosts (`workdive connect <claude-code|codex|opencode|cursor|antigravity>`) keep working too.

### Option 2: script or source install (desktop)

```sh
# Linux or macOS (Linux release archives include Wayland support)
curl -fsSL https://gitee.com/jimibot/workdive/raw/main/scripts/install.sh | sh

# From source (Rust 1.89+; add --features wayland on Linux)
cargo install --locked --git https://gitee.com/jimibot/workdive
```

```powershell
# Windows (PowerShell)
irm https://gitee.com/jimibot/workdive/raw/main/scripts/install.ps1 | iex
```

Official prebuilt binaries and `SHA256SUMS` are published only on [Gitee Releases](https://gitee.com/jimibot/workdive/releases); third-party downloads are unaffiliated, so verify hashes before running.

<details>
<summary>v0.7.32 prebuilt archives and first-run notes</summary>

| Platform | Archive | Target triple |
| --- | --- | --- |
| Windows x64 | `workdive-x86_64-pc-windows-msvc.zip` | `x86_64-pc-windows-msvc` |
| macOS Apple Silicon | `workdive-aarch64-apple-darwin.tar.gz` | `aarch64-apple-darwin` |
| macOS Intel | `workdive-x86_64-apple-darwin.tar.gz` | `x86_64-apple-darwin` |
| Linux x86_64 | `workdive-x86_64-unknown-linux-gnu.tar.gz` | `x86_64-unknown-linux-gnu` |
| Linux ARM64 | `workdive-aarch64-unknown-linux-gnu.tar.gz` | `aarch64-unknown-linux-gnu` |

- **Windows**: binaries are not Authenticode-signed; click **More info → Run anyway** if SmartScreen prompts.
- **macOS**: after verifying, run `xattr -d com.apple.quarantine "$(command -v workdive)"`, then grant Screen Recording, Accessibility, and Input Monitoring. See [docs/macos.md](docs/macos.md).
- **Linux**: releases target `GLIBC 2.39` (Ubuntu 24.04) with X11 and Wayland built in; KDE Plasma users run `workdive register` once. See [docs/wayland.md](docs/wayland.md).

</details>

### First launch

1. Run `workdive ui` (or open the desktop app): on a local macOS desktop a native setup window appears; otherwise the terminal wizard runs. Either way it asks for system permissions, then language, model provider (default: **DeepSeek official API** `https://api.deepseek.com` · `deepseek-chat` with an empty key, plus other official APIs, SiliconFlow, ModelScope, OpenRouter, Kimi, Zhipu GLM presets, or a custom protocol; the key can be left empty for DeepSeek and added later via `DEEPSEEK_API_KEY`), local speech recognition (Whisper / SenseVoice / skip), and execution mode and pacing.
2. To check the machine without any API key: `workdive doctor --json` or `workdive self-check`.
3. Once configured: `workdive run` to speak or type a command, or `workdive connect claude-code` to attach the desktop tools to your coding agent.

---

## Configuration

Configuration lives in `~/.config/workdive/workdive.toml` (`version = 1`); the annotated template is [`workdive.example.toml`](workdive.example.toml). A minimal working example:

```toml
version = 1

[providers.shared]
kind = "deepseek-chat"
endpoint = "https://api.deepseek.com"
api_key_env = "DEEPSEEK_API_KEY"
credential_name = "work"

[routing]
speech = "disabled"
brain = { provider = "shared", model = "deepseek-chat" }
decide = "local"
motor = "direct"
verify = { provider = "shared", model = "deepseek-reasoner" }

[control]
execution_mode = "standard"   # standard | step_confirm | dry_run | guide
pacing = "standard"           # calm | standard | fast
model_timeout_secs = 60

[ui]
locale = "en"
hud_style = "pill"            # pill | companion | tray-only
hud_anchor = "top-right"      # top-left | top-right | middle-left | middle-right | bottom-left | bottom-right
```

Typical local speech recognition (in-process SenseVoice) setup:

```toml
[providers.local-stt]
kind = "openai-transcribe"
endpoint = "http://127.0.0.1:18190/v1"
model = "sensevoice"

[routing]
speech = "local-stt"
```

On builds that link sherpa-onnx (macOS / Windows), when `speech` points at a loopback endpoint with the model name `sensevoice`, recognition runs in-process with no external server; if the weights under `~/.config/workdive/models/sense-voice/` are missing on first bind, the 228 MB ONNX checkpoint is downloaded automatically in the background (no manual step; the next utterance succeeds once it lands). Whisper (539 MB) is never fetched automatically: click Download in Settings → Speech (or run `WORKDIVE_STT_DOWNLOAD=1 tools/stt/whisper.sh`). Other control keys: `wake_enabled` / `wake_words`, `early_asr_ms` / `min_silence_ms` / `min_speech_ms`, `takeover_pauses` (default `true`), `action_block_enabled`, `max_session_micro_usd`, `speech_eot`; plus the `[recording]` and `[watch]` sections.

Data directory layout:

```
~/.config/workdive/            (0700)
├── workdive.toml              v1 configuration
├── env                        (0600) credentials
├── models/sense-voice/        in-process SenseVoice weights (228 MB, not shipped in the binary)
├── run/                       runtime.lock, workdive.sock, daemon.log
├── recordings/                local screen recordings
└── telemetry/                 usage-*.jsonl / history-*.jsonl
```

---

## Safety and data boundary

| Mode | Data leaving the machine | Destination |
| --- | --- | --- |
| `doctor` / `self-check` / `bench` | None (TCP probes to configured endpoints only) | Local machine |
| Local `Ollama` + local speech + `direct` / `os` | None | `127.0.0.1` or your LAN |
| Turn-based API (`DeepSeek`, OpenAI-compat, Anthropic) | HUD-excluded screenshots + prompt text | Configured API endpoint |
| Realtime voice + screen (`Gemini Live`, `Qwen Omni`) | Microphone audio + periodic frames | Configured realtime API |

- Config rejects literal secrets; credentials live only in the `0600` `env` file or environment variables, wrapped in `SecretValue` to avoid log leaks.
- Local speech paths (in-process SenseVoice / `tools/stt`) never send audio off the machine; microphone audio is uploaded only when a realtime voice model (Gemini Live / Qwen Omni) is selected. Model tools never read clipboard contents (`clipboard_paste` sends the system paste chord or types the given text) and never touch credentials.
- Local recording is off by default and writes only into `recordings/`.

---

## Repository layout

```
src/                    Rust desktop project
├── main.rs / lib.rs    entry and runtime dispatch
├── cli/                18 CLI subcommands + Linux register (clap)
├── tui/                ratatui four-view console and first-run wizard
├── control/            Control Owner, admission, authority, gate, motion
├── models/             five-role adapters: speech / brain / decider / motor / verify / exchange / wire
├── desktop/            four backends: x11 / wayland / macos / win32
├── overlay/            HUD rendering and platform windows (macos / wayland / native / companion / wizard)
├── daemon/             resident service, IPC v2, ACP uplink, watch
├── host/               Host trait and LocalHost / IpcHost
├── config/             workdive.toml v1, credentials, memory, migration
├── audio/              microphone capture and playback
├── recording/          local screen recording
├── telemetry/          usage and history ledgers
├── i18n/               7-language copy
├── connect/            host MCP configuration writers
└── tray/               per-platform tray
android/                Android app (Kotlin) and Gradle project
├── app/src/main/java/com/workdive/overlay/
│   ├── agent/          PhoneAgent tool-call loop, AgentSession
│   ├── service/        AgentService foreground service, ScreenCapture
│   ├── voice/          VoiceInput, LocalAsr (SenseVoice)
│   ├── input/          accessibility service injection backend
│   ├── model/          OpenAI-compatible ChatClient, model config
│   └── ui/             home, guide, settings, diagnostics
tools/stt/              local speech launchers (whisper.cpp / SenseVoice)
scripts/                install scripts, macOS DMG packaging and launcher
docs/                   architecture, configuration, CLI/TUI, platforms, system design
tests/                  integration test suites
assets/                 icons, diagrams, demo media
```

---

## Build and test

**Desktop** (Rust 1.89+):

```sh
cargo build --release --locked      # output: target/release/workdive
cargo test --locked                 # 305 library tests + integration suites (all passing)
cargo run --release -- doctor       # local environment check
```

- `cargo test --lib`: 305 passed; 7 `ignored` tests need real screen permissions, local GPU workers (CUDA), a grounder service, or a self-signed CA fixture, so they are skipped by default. Integration suites cover safety admission, control, daemon, config migration, HUD rendering, speech VAD, and more.
- macOS packaging uses `scripts/build-dmg.sh`; Linux builds may add `--features wayland`.

**Android**: see [Android app](#android-app) above (`./gradlew testDebugUnitTest assembleDebug`, 22 JVM unit tests).

---

## Screenshots

**macOS HUD (top pill + local Confirm card)**

<img alt="WorkDive macOS HUD: Ready, Listening, Running, Paused and the local Confirm card" src="assets/workdive-hud-macos.png" width="880">

<sub>Exported from the app's real HUD renderer (tiny-skia + bundled fonts, 2x): Ready, Listening (transcript live in the pill), Running, Paused (shows the reason after the operator touches/keys/returns to the app), and the local `Confirm` card only a physical click can approve.</sub>

**Android app (vivo V2548A, real device)**

<img alt="WorkDive Android UI: Ready, Listening, Running, Result" src="assets/workdive-ui-android.png" width="880">

<sub>Four steps on the phone: Ready (speak or type an instruction, tap Execute) → Listening (on-device Silero VAD + SenseVoice) → Running (screenshot, model plan, accessibility injection, stop any time) → Result. No screen-share consent dialog.</sub>

---

## Task execution time

Same deterministic task — enter `123+456=` on a calculator and press Enter (9 inputs) — run through the real control engine in three ways. Per-operation latencies come from `workdive bench` on this Mac (Apple M2, v0.7.4 measured): capture p50 `120 ms`, one model turn `800 ms`, cloud visual verification `2500 ms`, key injection `12 ms`. `tests/task_time_suite.rs` injects those latencies into the real control loop and times the run (repeatable within ±0.05 s).

| Mode | Model turns | Wall time | Captures | Verifies | Per step |
| --- | --- | --- | --- | --- | --- |
| **A. One action per turn** (pre-0.7.2 default) | 9 | **11.0 s** | 17 | 0 | ≈ 1.22 s |
| **B. Guarded block: 9 clicks** (per-step capture + verify) | 1 | **28.3 s** | 27 | 9 | ≈ 3.14 s |
| **C. Fast block: whole string + Enter** (0.7.32) | 1 | **1.25 s** | 2 | 0 | — |
| **D. Fast block: 9 key steps** (still one closing frame) | 1 | **1.35 s** | 2 | 0 | ≈ 0.15 s |

- A → C is **11.0 s → 1.25 s (~8.8×)**: one model round trip, the whole expression typed once, one frame at the start and one at the end; against B it is **28.3 s → 1.25 s (~22×)**, because a fast block skips per-step captures and cloud verification;
- a guarded block (B) keeps per-step captures and cloud verification for spatial steps, so 9 clicks are the slowest (**28.3 s**) — steps that click, scroll or drag stay per-step verified;
- a fast block of nine individual keys (D) still skips intermediate captures/verification and costs only 0.1 s more than the single-string variant;
- Reproduce: `cargo test --test task_time_suite -- --nocapture --test-threads=1`. More platforms and model latencies are in [docs/benchmarks.md](docs/benchmarks.md).

---

## Measured platforms

| Environment | Binary size | Measured highlights | Support scope |
| --- | --- | --- | --- |
| **Linux X11** | `13.8 MiB` (v0.4.0 baseline) | `5.74 ms` 1080p capture, `10.74 ms` pause ack | Full capture, input, HUD, and local confirmation |
| **Linux Wayland** | same | KWin `ScreenShot2` `21.24 ms`, Sway live scaling | Confirmation stays fail-closed on native Wayland; `--session x11` uses XWayland |
| **macOS Apple Silicon** | `10.2 MiB` (v0.4.0 baseline) | `5.57–10.63 ms p50` takeover release | ScreenCaptureKit + CGEvent + AppKit; the current build adds in-process SenseVoice and is ~30 MB |
| **Windows 10/11** | `11.4 MiB` | Layered HUD at 100%/150% DPI, tray recovery | Simultaneous mixed-DPI multi-monitor planned for v0.4.x |

Full methodology, Decider benchmarks, and known limits live in [docs/benchmarks.md](docs/benchmarks.md).

---

## WorkDive vs OpenAI Skydive

| Dimension | WorkDive | OpenAI Skydive |
| --- | --- | --- |
| **License** | `MIT OR Apache-2.0` open source | Proprietary |
| **Models** | Any model across 5 swappable roles | OpenAI models only |
| **Platforms** | Linux (X11 / Wayland), macOS, Windows, Android | macOS and Windows ChatGPT app (no Linux / Android) |
| **Distribution and cost** | Single binary; $0 local path or BYO keys | ChatGPT Pro / Business subscription |
| **Interfaces** | TUI (7 languages), CLI (18+1 commands), MCP, local ACP, Android app | Consumer desktop UI |

*Comparison details as of December 2026.*

---

## Documentation and community

- **Guides**: [Architecture & extension](docs/architecture.md) · [Configuration (`v1` & v0.3 migration)](docs/configuration.md) · [CLI, TUI & ACP](docs/cli-and-tui.md) · [Benchmarks & notes](docs/benchmarks.md) · [macOS](docs/macos.md) · [Wayland & X11](docs/wayland.md) · [System design (Chinese)](docs/system-design.zh-CN.md) · [Android](android/README.md)
- **Web & AI index**: [Homepage](https://gitee.com/jimibot/workdive/) · [`llms.txt`](https://gitee.com/jimibot/workdive/llms.txt) · [`SKILL.md`](skills/workdive/SKILL.md)
- **Community & governance**: [Discussions](https://gitee.com/jimibot/workdive/discussions) · [CONTRIBUTING.md](CONTRIBUTING.md) · [GOVERNANCE.md](GOVERNANCE.md) · [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) · [SECURITY.md](SECURITY.md) · [NOTICE](NOTICE) · [`MIT`](LICENSE-MIT) OR [`Apache-2.0`](LICENSE-APACHE)
