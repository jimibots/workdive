# macOS Setup and Display Capture

WorkDive ships prebuilt archives for macOS Apple Silicon (`aarch64-apple-darwin`, `13.4 MiB` in `v0.4.0` and larger in current releases, which link the in-process SenseVoice runtime) and Intel (`x86_64-apple-darwin`) alongside source builds via `cargo`.

## First launch and permissions

- **Gatekeeper on downloaded binaries**: If macOS warns on the downloaded `workdive` binary because it is not notarized yet, inspect it in System Settings -> Privacy & Security (Open Anyway) or clear the quarantine attribute after verifying `SHA256SUMS`:
  ```sh
  xattr -d com.apple.quarantine "$(command -v workdive)"
  ```
- **Screen Recording and Accessibility**: macOS prompts separately for Screen Recording (display capture) and Accessibility (pointer and keyboard control). After enabling WorkDive in System Settings -> Privacy & Security, quit and reopen your terminal or coding agent host so the updated permissions apply.
- **First-run graphical window**: with no `workdive.toml` yet, a local macOS launch (`workdive ui`, or opening `WorkDive.app` / `workdive daemon run` when the app is the only instance) opens a native setup window instead of the terminal wizard: a two-stage flow with the same steps, written by the same config writer. Stage 1/2 lists the system permissions (Screen Recording, Accessibility and Input Monitoring all required — a missing Input Monitoring grant would pause every session) with 申请权限 / 打开系统设置 / 重新检查权限 buttons; stage 2/2 walks language → model provider (preset list — including the five cloud APIs serving open-weight models: 硅基流动 SiliconFlow, 魔搭 ModelScope, OpenRouter, Kimi 开放平台 and 智谱 GLM, whose forms come prefilled with endpoint, `API_KEY_ENV` and provider name — or the full protocol list for 自定义), the provider form (Name, Endpoint, Model ID, API key — the key is masked and stored in the private `env` file, never in `workdive.toml`), local speech (Whisper / SenseVoice / skip), then execution mode and pacing. `⌘V` pastes into the focused field, `⌘Q`/`⌘W` or the window close button quits. Over SSH or with `WORKDIVE_NO_SETUP_UI=1` the terminal wizard is used instead. When every permission is already granted the window starts at the language step. See `src/overlay/wizard.rs` (state + tiny-skia rendering), `src/overlay/macos/wizard.rs` (AppKit host) and `src/overlay/macos/wizard.m` (view). A busy instance keeps the runtime lock: `daemon run` reports the claim error before any window opens.
- **Terminal first-run permission step**: with no `workdive.toml` yet, the first launch of `workdive ui` opens on the permission list before the model setup. `Enter` on a missing permission calls the system request APIs (`CGRequestScreenCaptureAccess`, `CGRequestPostEventAccess`, `CGRequestListenEventAccess` in `src/permissions.m`); if macOS will not ask again, the matching System Settings pane opens. `o` opens that pane directly, `r` re-probes, `c` continues to the model stage once all three permissions are granted. Input Monitoring is required as well: without it the physical-input monitor cannot start and every session would pause, so the wizard stays on the permission step until it passes. See `src/permissions.rs`.
- **Notch, safe-area HUD, and menu bar tray**: WorkDive reads `NSScreen.safeAreaInsets` and AppKit `visibleFrame` automatically to keep the pill, popover, and bottom-right companion inside the usable display area. You can add extra top padding with `--hud-top-offset <PX>`. Left-clicking the monochrome template `NSStatusBar` icon opens Quick Controls; right-clicking opens the native menu.
- **Headless runs (`--headless`)**: `workdive run --headless`, `workdive mcp --headless`, and `workdive mcp --print-config` skip AppKit initialization when you do not need the floating HUD.

## Local `.app` and DMG package

`scripts/build-dmg.sh` builds a drag-to-install `WorkDive.app` inside a compressed disk image (`dist/WorkDive-<version>-<arch>.dmg` plus a `.sha256` and `INSTALL.txt`). It reuses `target/release/workdive` (`--skip-build`), renders `assets/AppIcon.icns` from the shared three-bar voice mark (tall orange centre between two short ink bars) via `scripts/make-app-icon.py`, and ad-hoc signs the bundle unless `--sign "Developer ID Application: ..."` is passed.

The bundle is a menu-bar app (`LSUIElement`): opening it from Finder runs `workdive daemon run` — the HUD pill, tray and IPC socket — and a second launch exits quietly. Calling `WorkDive.app/Contents/MacOS/WorkDive <command>` behaves exactly like the `workdive` CLI, so one install covers both. Because the bundle has its own identity, macOS asks for **Input Monitoring** again for `WorkDive.app`; until it is granted the session starts paused with an explicit message, and a resident launch requests the permission once at start-up. The pinned HUD panel on a permission pause offers **Open Input Monitoring settings** to jump straight to the System Settings pane.

## Settings window (Models, Speech, Permissions)

Clicking the gear in the HUD panel header (or picking **Settings** in the tray menu) opens a native 820×640 window, `src/overlay/settings.rs` (state + tiny-skia rendering) hosted by the same AppKit pixel view as the setup wizard (`src/overlay/macos/settings.rs`). The left column is the navigation (模型设置 / 语音设置 / 权限配置), the right side is the selected section:

- **模型设置 (Models)**: lists every `[providers.*]` entry with its kind and model; add / edit / delete a provider, including custom endpoints. New providers are saved through the same `ModelEdit::Add`/`Edit` writer as the terminal (`src/config/persist.rs`) and bound to the role their kind serves (speech / brain / motor / decide). The API key field stores its value in the private `env` file under a generated `WORKDIVE_<uuid>` reference, never in `workdive.toml`.
- **语音设置 (Speech)**: lists the two bundled local recognizers (Whisper, SenseVoice) with a checkbox that ticks when the payload is present (`local_stt::model_present`: Whisper's GGUF in `~/.config/workdive/models`, SenseVoice's `models/sense-voice/model.int8.onnx` + `tokens.txt`). **SenseVoice downloads its 228 MB ONNX checkpoint automatically in the background the first time its route is bound** (`local_stt::auto_download`: no click needed; the row shows the downloading state, and once the file lands the next utterance runs). **Whisper stays manual**: its 539 MB GGUF is only fetched when the 下载 / Download button is clicked, which runs `tools/stt/whisper.sh` with `WORKDIVE_STT_DOWNLOAD=1` (same download/resume/checksum path, exits without starting the server). Clicking an engine row writes the `local-stt` provider (`whisper-1` on 18180 or `sensevoice` on 18190) and binds `routing.speech`. A matching 云端语音 (Cloud speech) block edits endpoint, model ID and API key and saves a `cloud-speech` provider bound to the speech role; `⌘V` pastes into any field. Saving a non-local endpoint without a key (none typed and none stored for that provider) is refused with a notice instead of binding a speech route that cannot start: the daemon and `workdive run` would otherwise fail on a missing `OPENAI_API_KEY`-style variable.
- **权限配置 (Permissions)**: the three macOS grants (Screen Recording, Accessibility, Input Monitoring) with 已授予/未授予 state and a ticked box, 申请权限 (OS prompt), 打开系统设置 (deep link) and 重新检查权限 (re-probe) buttons.

After the window closes, the daemon re-binds the running owner onto the edited `workdive.toml` (`rebind_models`) so model changes take effect without a restart. On non-macOS the same panel action opens `workdive ui` in a terminal instead.

## Bundled voice (whisper.cpp)

The DMG includes the whisper.cpp runtime under `Contents/Resources/tools/stt/` (the server and the six dylibs it loads, ~10 MB) but not the model. `tools/stt/whisper.sh` only downloads `ggml-medium-q5_0.bin` (539 MB) when asked to — the settings window Download button, or `WORKDIVE_STT_DOWNLOAD=1 tools/stt/whisper.sh` — never as a side effect of launching. The download verifies its SHA-256, resumes from a `.part` file when interrupted, pulls with four parallel HTTP Range connections, can be redirected with `WORKDIVE_STT_URL`, and prefers ModelScope (domestic CDN) before falling back to `hf-mirror.com` and `huggingface.co`.

The resident daemon starts this recognizer when `routing.speech` names a loopback `openai-transcribe` endpoint with no listener; a standalone `workdive run` does the same. `STT_MODEL=ggml-small-q5_1.bin` (190 MB) or `ggml-base-q5_1.bin` (60 MB) trade accuracy for size; the resume's `tools/stt/bin/` binaries still have to be built from source per `tools/stt/README.md`.

The setup wizard's speech step lets you pick **Whisper** (multilingual, 539 MB manual download, port 18180) or **SenseVoice** (Chinese-first, faster, 228 MB automatic download, port 18190). SenseVoice needs no Python: the checkpoint is the sherpa-onnx int8 ONNX export of FunAudioLLM/SenseVoiceSmall, fetched by `tools/stt/sensevoice.sh` into `~/.config/workdive/models/sense-voice/` (checksum-verified, resumable) the first time the route is bound, then reused offline. The choice is stored as the `local-stt` provider's `model` (`whisper-1` or `sensevoice`) and its loopback endpoint.

## HUD pause/play and model errors

The pill's trailing button is an icon-only toggle: a **Pause** glyph (two bars) while Ready/Listening/Running and a **Play** triangle while Paused, with no text label; the glyph swaps in place so the pill width stays fixed. Pressing physical `Space` toggles the same state on every platform (macOS reports `KeyCode::SPACE` as `Space` in `src/desktop/macos/monitor.rs`; repeat presses are ignored). While paused the microphone capture is retired, so voice input is not accepted until Play resumes listening. While speech is arriving — and for a 5 s speaking window after the last utterance — the pill shows the spoken text and the shared three-bar voice glyph (tall orange centre bar between two shorter ink bars) bounces in place; a voice-committed turn never shows the Thinking/Running labels, and after 5 s with no speech the pill falls back to Listening. The leading voice-input glyph — three rounded vertical bars with a tall orange centre between two shorter ink bars — is shared by Listening and Paused, and the same glyph is the command editor's voice button and the Android listening indicator; the pencil button stays available while paused and opens the command editor, and leaving that editor returns to Paused. Pausing cancels any running turn and releases held inputs. A model transport/protocol error or turn timeout ends the turn and reports an error event; it no longer moves the session to Paused. The quick panel header no longer repeats the active model; the Models row below the header is the single place that shows it. The header's top-right corner no longer shows the `ACP 0` job counter; a gear icon there opens the graphical settings window (see below).

## Display capture (`ScreenCaptureKit` and Quartz fallback)

- Prebuilt release archives and source builds use `ScreenCaptureKit` (`SCScreenshotManager`) on macOS 14 and later with verified HUD window exclusion, and fall back to Quartz on older macOS releases.
- Build from source with the macOS 14 SDK or newer. The Objective-C bridge (`build.rs`) defaults to an `11.0` deployment target, matching the release workflow.
- If you override `MACOSX_DEPLOYMENT_TARGET`, keep it below `14.0` to retain the runtime Quartz fallback on older systems.
- **One-shot downscale**: when a capture request asks for a smaller `max_size`, `SCStreamConfiguration` is set to the target dimensions, so a 5K display is never allocated at full resolution just to be resized afterwards. Backends that cannot scale natively still get the shared resize path.
- **Unknown text focus**: macOS reports `AXFocusedUIElement` and `AXRole` for the focused control. When that evidence is missing or unsupported, `[control] unknown_text_focus = "block"` (the default) refuses typing; `"confirm"` turns that one case into a local `Confirm` review. Positive protection signals (secure input, untrusted Accessibility, an `AXSecureTextField`) always block. The parenthesised reason in the refusal text distinguishes an unsupported attribute (`-25205`) from an attribute with no value (`-25212`).

## Verified on Apple Silicon (`v0.4.0` baseline)

Tested on bare-metal Apple M4 (`macOS 27.3`, 4K `3840x2160` 2x Retina, `1920x1080` pt):
- `250/250` core/native tests and `113/113` post-fix cross-platform suite green (including Unix IPC `SUN_LEN` fallback for long `$HOME` paths and scoped symlink checks for `/var -> /private/var`).
- Hardware-event relinquishment measured `5.57–10.63 ms p50` across drag, modifier, wait, confirm, and motor cases (`n = 10` each).
- Calm `300 ms` pre-click guard allows `2 px` drift and cancels cleanly at `3 px` user pointer movement.

## Multi-display opt-in verification

With two extended displays connected and Screen Recording permission granted, leave a visible window on screen and run the live opt-in tests from the repository root:

```sh
cargo test --locked --lib screen_capture_kit_ -- --ignored --test-threads=1
```

If a display disappears mid-run or `ScreenCaptureKit` cannot identify every requested HUD window, capture fails explicitly instead of returning stale coordinates or capturing the visible HUD. Pass `monitor_id` in `desktop_observe` to target a single display.

Multi-monitor notch layouts and non-standard Dock positions can still have edge cases; please report anything unexpected with `workdive doctor --json`.
