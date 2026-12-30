# Architecture and Extension Guide

WorkDive `v0.6.0` ships as one Rust binary for the desktop (Linux X11 / Wayland, macOS, Windows) plus a standalone Kotlin Android app. Both share the same ideas — SenseVoice speech recognition, a bundled Silero VAD at `assets/models/silero-vad/silero_vad.onnx`, an OpenAI-compatible tool-call loop — but only the desktop side owns a desktop session: the Android app runs entirely on the phone.

## System overview

```mermaid
flowchart TB
  subgraph L1["1. Entry Points"]
    UI["workdive ui\n(Wizard + 4-view TUI)"]
    CLI["18 CLI subcommands + register\n(all --json)"]
    MCP["workdive mcp / connect\n(Claude Code, Codex, OpenCode, Cursor, Antigravity)"]
    ACP["Local ACP uplinks\n(qwen, gemini, codex-acp, claude-agent-acp, qodercli)"]
    HUD["Native HUD & Tray\n(Pill, Companion, tray-only, Confirm cards, settings)"]
  end

  subgraph L2["2. Resident Daemon & Local Control"]
    IPC["Local IPC v2\n(0700 Unix socket / SID-locked Named Pipe)"]
    CLAIM["Single-writer DesktopClaim\n(runtime.lock)"]
    OWNER["Owner / Authority / Gate / Motion\n(Confirm, Repeat/Progress guard, Calm 300 ms)"]
  end

  subgraph L3["3. Five-Role Inference Catalog"]
    CAT["Catalog & RoutePlan\n(version = 1 TOML, 0600 credentials)"]
    ROLES["Speech | Brain (required) | Decide | Motor | Verify"]
    SPEECH["In-process SenseVoice + Silero VAD\n(sherpa-onnx, macOS/Windows)"]
    EX["Bounded HTTP & Realtime WebSocket exchanges"]
  end

  subgraph L4["4. Four Unified Desktop Backends"]
    X11["Linux X11\n(MIT-SHM, XTest, XI2)"]
    WL["Linux Wayland\n(ScreenShot2 / Portal, layer-shell)"]
    MAC["macOS\n(ScreenCaptureKit, CGEvent, AppKit)"]
    WIN["Windows\n(GDI BitBlt, SendInput, layered HUD, tray recovery)"]
  end

  L1 --> IPC
  IPC --> CLAIM --> OWNER
  OWNER --> CAT --> ROLES --> EX
  ROLES --> SPEECH
  OWNER --> L4
  HUD --> OWNER
```

## Android app (independent process, no desktop daemon)

```mermaid
flowchart TB
  MIC["Microphone 16 kHz\nVoiceInput + VoiceVad"]
  TXT["Home text field\nExecute pill / Enter"]
  VAD["VoiceVad\nSilero VAD (APK assets/vad)"]
  ASR["LocalAsr\nSenseVoice int8 via sherpa-onnx"]
  MODEL["SpeechModel\npost-install download, 4-way Range"]
  PART["Interim decoder thread\n500 ms cadence, 7 s tail window"]
  SVC["AgentService\nforeground, microphone type"]
  AGENT["PhoneAgent\nOpenAI-compatible tool loop, 12 steps"]
  SHOT["ScreenCapture\nAccessibilityService.takeScreenshot()"]
  A11Y["WorkDiveAccessibilityService\ngestures, global actions, text"]
  SESS["AgentSession\nStateFlow -> home screen"]

  MIC --> VAD --> ASR --> SVC
  TXT --> SVC
  PART --> SESS
  ASR --> SESS
  MODEL --> ASR
  SVC --> AGENT
  AGENT --> SHOT
  AGENT --> A11Y
  AGENT --> SESS
```

## Module structure

`v0.4.0` split the earlier single interactive loop into explicit contracts; `v0.5.x` and `v0.6.0` kept those contracts and layered voice, Android and download changes on top of them. The current codebase (`src/`: 197 `.rs` files / 106,078 lines, inline tests included; Android: 23 `.kt` files / 4,150 lines):

1. **Entry points (`src/cli/`, `src/tui/`, `src/mcp.rs`, `src/connect/`, `src/overlay/`, `src/tray/`)**
   All user-facing surfaces talk to the same daemon IPC or direct control interfaces. The TUI never duplicates safety logic, and `workdive connect` edits only WorkDive's own MCP entry inside supported host configurations (Claude Code, Codex, OpenCode, Cursor, Antigravity). `connect` also accepts the `claude`, `open-code` and `agy` aliases.
2. **Resident daemon and local IPC (`src/daemon/`, `src/host/`)**
   A single background process owns active desktop sessions under an exclusive lock (`DesktopClaim`). Local IPC is protocol v2 over a `0700` Unix domain socket (falling back cleanly to `$XDG_RUNTIME_DIR` or `/tmp/workdive-<uid>-<hash>` when `$HOME` exceeds `SUN_LEN`) or a current-SID-restricted Windows Named Pipe. Local ACP agent jobs (`src/daemon/acp.rs`, `src/daemon/uplink.rs`) run through this same layer so permission prompts reach the native desktop card. Passive conditional watching lives in `src/daemon/watch.rs`.
3. **Single-writer control and safety gate (`src/control/`)**
   `Owner`, `Authority`, `Gate`, and `Motion` enforce execution modes (`standard`, `step_confirm`, `dry_run`, `guide`), the physical-input takeover pause (`takeover_pauses`, on by default), instant stop (single Esc pause, double Esc terminate, Pause/Play pill button or `Space`), `RepeatGuard` / `ProgressGuard`, the `Calm` `300 ms` pre-click guard, and per-session spend limits. External MCP calls, synthetic inputs and the model itself cannot approve `Confirm` or ACP permission cards.
4. **Five-role inference router (`src/models/`, `src/config/`)**
   `Catalog` resolves provider definitions and role bindings from `workdive.toml` (`version = 1`) into a unified `RoutePlan` across bounded HTTP and realtime WebSocket exchanges (`src/models/exchange/`): 15 provider kinds, 14 wire protocols, 20 engine presets. Generic endpoints never silently substitute stale default model IDs.
   The `speech` role has two local paths: on macOS / Windows builds linking `sherpa-onnx`, a loopback `openai-transcribe` provider whose model is `sensevoice` is served in-process (`src/models/speech/local.rs`), gated by a bundled Silero VAD (`src/models/speech/vad.rs`, 1.8 MB ONNX compiled into the binary from `assets/models/silero-vad/`); otherwise `openai.rs` posts audio to `/audio/transcriptions` or a realtime model passes audio through (`passthrough`). `[control].speech_vad = "silero" | "energy"` picks the voice gate; energy stays as the fallback when the VAD model cannot be loaded. Model weights: SenseVoice (228 MB) downloads automatically on first bind, Whisper (539 MB) only from the settings Download button or `WORKDIVE_STT_DOWNLOAD=1 tools/stt/whisper.sh`.
5. **Four unified desktop backends (`src/desktop/`)**
   `driver.rs` defines the shared capture, input, monitor, and window contract implemented by `x11/`, `wayland.rs` + `kwin.rs`, `macos/`, and `win32/`. Each backend reports supported capabilities explicitly; when a native Wayland compositor cannot verify physical input origin, confirmation cards return `Unavailable`. `frame.rs` adds the 256×160 brightness-signature frame gate and ROI comparison used to throttle model uploads.
6. **Private state and telemetry (`src/config/`, `src/telemetry/`)**
   Secrets stay in the environment or the owner-only credential store (`~/.config/workdive/env`, `0600`); memory rejects secret-like lines and scopes symlink checks to WorkDive's own config/memory boundaries; token/latency ledgers power `workdive usage` and `workdive history`.
7. **Android app (`android/app/src/main/java/com/workdive/overlay/`)**
   `MainActivity` routes eight pages (`HOME`, `GUIDE`, `SETTINGS`, `MODEL`, `SPEECH`, `NETWORK`, `TOOLS`, `LOG`) through a tiny hand-written native-View design system (`ui/Design.kt`). `voice/VoiceInput.kt` records 16 kHz PCM, gates speech with `voice/VoiceVad.kt` (bundled Silero VAD, RMS fallback), and streams interim captions while speaking; `voice/LocalAsr.kt` wraps sherpa-onnx SenseVoice (checkpoint downloaded by `voice/SpeechModel.kt` after install); `service/AgentService.kt` runs the session as a `microphone`-type foreground service; `agent/PhoneAgent.kt` is the OpenAI-compatible tool loop (7 tools, up to 12 steps), and `service/ScreenCapture.kt` captures frames via `WorkDiveAccessibilityService.screenshot()` (Android 11+ `takeScreenshot()`, no MediaProjection consent dialog) scaled to a 1056-pixel long edge. `input/WorkDiveAccessibilityService.kt` injects gestures and text. `model/ChatClient.kt` is the HTTP client with the `workdive/<version>-android` user agent.

## Where to extend WorkDive

| Task | Primary files |
| --- | --- |
| Add or fix a model provider protocol | `src/models/catalog.rs`, `src/models/brain/`, `src/models/exchange/` |
| Add a local decision or verify backend | `src/models/decider/`, `src/models/verify/` |
| Add a motor or grounding adapter | `src/models/motor/` (`grounding/`, `dexter/`) |
| Adjust speech recognition, VAD gate or end-of-turn | `src/models/speech/vad.rs`, `src/models/speech/openai.rs`, `src/models/speech/local.rs`, `src/local_stt.rs` |
| Fix Linux X11 capture, input, or overlay | `src/desktop/x11/`, `src/overlay/x11.rs` |
| Fix Linux Wayland compositors (KWin, Sway, Hyprland, GNOME) | `src/desktop/wayland.rs`, `src/desktop/kwin.rs`, `src/overlay/wayland/` |
| Fix macOS capture, input, tray, or safe-area HUD | `src/desktop/macos/`, `src/overlay/macos/`, `src/tray/macos.rs` |
| Fix Windows capture, input, DPI, HUD, or tray | `src/desktop/win32/`, `src/overlay/win32.rs`, `src/tray/win32.rs` |
| Adjust safety gate, takeover, or pacing rules | `src/control/owner.rs`, `src/control/owner/admission.rs`, `src/control/gate.rs`, `src/control/motion.rs` |
| Change execution/pacing/HUD config values | `src/config/mod.rs` (`ExecutionMode`, `ActionPacing`, `SpeechVad`, `HudStyle`, `HudAnchor`) |
| Add a CLI subcommand or TUI view | `src/cli/`, `src/tui/` |
| Add or adjust a coding agent host in `connect` | `src/connect/mod.rs` (`HostKind`) |
| Update 7-locale UI copy | `src/i18n/catalog.rs` |
| Android: recording, VAD, interim captions | `android/.../voice/VoiceInput.kt`, `voice/VoiceVad.kt`, `voice/LocalAsr.kt` |
| Android: speech model download | `android/.../voice/SpeechModel.kt` |
| Android: screenshot or capture budget | `android/.../service/ScreenCapture.kt`, `input/WorkDiveAccessibilityService.kt`, `capture/Geometry.kt` |
| Android: agent tools or loop guards | `android/.../agent/PhoneAgent.kt`, `input/InputBackend.kt` |
| Android: a page or settings row | `android/.../MainActivity.kt` (`Page`), `ui/SettingsPage.kt`, `ui/HomeState.kt` |

## Architecture notes (v0.6.0)

- **Speech**: local SenseVoice on macOS / Windows runs in-process (`sherpa-onnx`, no Python, no loopback daemon on 18190); the bundled Silero VAD decides whether a block of microphone audio contains speech, while the segmenter (`early_asr_ms`, `min_silence_ms`, `min_speech_ms`) decides when an utterance ends. Talk-time previews emit `SpeechEvent::Partial` every ~0.5 s so the HUD shows words before the pause. Android mirrors this with an on-device `VoiceVad` and a 500 ms / 7 s-window interim decode on a background thread.
- **Android capture without consent dialogs**: `AccessibilityService.takeScreenshot()` (API 31+, `canTakeScreenshot="true"`) replaces `MediaProjection`; the foreground service only declares the `microphone` type, capture retries once after 350 ms when the OS throttles, and `FLAG_SECURE` windows cannot be captured (system boundary).
- **Model downloads**: Android downloads the 228 MB SenseVoice checkpoint right after install (ModelScope first, then `hf-mirror.com`, then `huggingface.co`; 4 parallel HTTP Range connections with `.part` resume and SHA-256 verification) into `files/asr/...`; desktop `sensevoice.sh` / `whisper.sh` use the same source order.
- **Test surface**: Rust — 40 integration test files under `tests/` plus inline `src` tests, 1,427 test functions in total, `Cargo.lock` with 421 packages; Android — 29 JVM unit tests across 6 files (`VoiceEndpointTest`, `GeometryTest`, `SpeechModelTest`, `ModelConfigTest`, `AgentLoopGuardTest`, `EnterFallbackTest`). Device-verified so far: Android 0.5.5/0.5.6/0.5.8/0.5.9 on a vivo V2548A (Android 16) and desktop builds on Linux X11, Linux KWin Wayland, macOS Apple Silicon, Windows 10/11 (see `docs/benchmarks.md`).
- **Compatibility**: four operating systems and multiple Wayland compositors still exceed a small test matrix; multi-display mixed-DPI on Windows, GNOME/Hyprland overlays, and physical USB HID latency remain documented gaps. Issues and PRs with `workdive doctor --json` output are welcome.
