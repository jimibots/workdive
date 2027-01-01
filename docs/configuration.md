# Configuration Guide (`workdive.toml` v1)

WorkDive stores configuration in `~/.config/workdive/workdive.toml` (or pass `--config <FILE>` on any command). Secrets never belong in `workdive.toml`.

When no file exists yet, WorkDive starts from a built-in default: the **DeepSeek official API** (`kind = "deepseek-chat"`, `endpoint = "https://api.deepseek.com"`, `model = "deepseek-chat"`) bound as `brain`, with an **empty API key** that is read from `DEEPSEEK_API_KEY` (environment or `~/.config/workdive/env`). Other roles keep their zero-model built-ins.

See the full annotated template in [`workdive.example.toml`](../workdive.example.toml).

## Why five roles (and why you only need one model)

WorkDive separates desktop automation into five independent roles under `[routing]`:

| Role | What it does | Built-in default (no model needed) |
| --- | --- | --- |
| `speech` | Turns voice into text or forwards realtime audio | `"disabled"` (or `"passthrough"` for realtime voice+screen models) |
| `brain` | Reads the goal and screenshot, plans the next step | **DeepSeek official API** (`deepseek-chat`, key from `DEEPSEEK_API_KEY`) when no config exists |
| `decide` | Fast yes/no/choice guardrails (addressability, risk checks) | `"local"` (built-in deterministic rules) — any other value binds that provider's model behind a local-first composite |
| `motor` | Translates a target into pointer coordinates | `"direct"` (direct coordinates, zero CUDA) |
| `verify` | Checks whether an action changed the expected screen/window state | `"os"` (instant OS predicate checks, zero CUDA) |

You can reuse one provider across multiple roles and override `model` per role, just like the default template in `workdive.example.toml`:

```toml
version = 1

[providers.shared]
kind = "deepseek-chat"
endpoint = "https://api.deepseek.com"
api_key_env = "DEEPSEEK_API_KEY"
credential_name = "work"
thinking = false

[routing]
speech = "disabled"
brain = { provider = "shared", model = "deepseek-chat" }
decide = "local"
motor = "direct"
verify = { provider = "shared", model = "deepseek-reasoner" }

[control]
model_timeout_secs = 60
action_block_enabled = true

[ui]
locale = "en"
hud_scale = 1.0
```

### Prompt cache routing key (sent by default)

Every OpenAI-protocol request (`openai-compat`, `openai-responses`, OpenRouter-style gateways, the realtime session) now sends a stable `prompt_cache_key` even when no `cache` block is configured: `wd-` + a 128-bit hash of provider name + model + endpoint (+ role for routed providers), at most 35 ASCII characters and never containing a model name, host or secret. Consecutive turns and restarted sessions therefore hit the same prefix cache shard without any operator action. To pin your own value set `cache.prompt_cache_key = "..."`; an explicit empty string `""` suppresses the field. DeepSeek's native `deepseek-chat` protocol is left alone (its context cache is automatic).

```toml
[providers.shared.cache]
prompt_cache_key = "my-prefix"   # optional; generated when omitted
```

### Small decisions can use any provider (local first, model fallback)

`decide = "local"` is the zero-cost default. Pointing `decide` at a provider you already configured — a cheap chat model is enough — does **not** replace the deterministic rules with a model call: the route becomes a **composite** whose local check runs first and the model is consulted only when the local answer is `Uncertain` (and, for risk advice, only for actions the local rules did not already escalate). Risk advice from the remote leg is capped at 250 ms and fails closed to a `Confirm` card. No new adapter name is needed:

```toml
[routing]
decide = { provider = "shared", model = "deepseek-chat" }
```

## Explicit model IDs (no hidden stale defaults)

Starting in `v0.4.0`, generic and local provider kinds do **not** silently inject hardcoded legacy model IDs. Set `model = "<your-model-id>"` explicitly (either on `[providers.<name>]` or per role inside `[routing]`) for:

- `openai`, `openai-compat`, `openai-compatible`, `openai-responses`
- `anthropic`
- `gemini-http`
- `ollama`
- `openai-transcribe`
- `cerebras`
- `sglang-omni`, `openai-grounding`

If `model` is omitted on these kinds, WorkDive returns a configuration error. Official single-protocol endpoints keep aligned defaults: `deepseek-chat` -> `deepseek-chat`, `gemini-live` -> `gemini-4-live`, and `qwen-omni-realtime` -> `qwen3.8-omni-flash-realtime`.

## Storing API keys privately

Use either standard environment variables (`DEEPSEEK_API_KEY`, `GEMINI_API_KEY`, `DASHSCOPE_API_KEY`, `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`) or WorkDive's owner-only credentials store (`~/.config/workdive/env`, `chmod 600`):

```sh
# Preferred: reads one secret from stdin (never appears in process argv)
printf '%s\n' "$DEEPSEEK_API_KEY" | workdive credential set work

# Inspect stored key names (values are never printed)
workdive credential list
```

Local loopback endpoints (`127.0.0.1`, `localhost`) skip API keys unless you explicitly set `api_key_env` or `credential_name`.

## Execution modes, pacing, and HUD settings

Under `[control]`:
- `execution_mode`:
  - `"standard"` (default): runs routine actions directly and pauses risky actions at the local `Confirm` card.
  - `"step_confirm"` (alias `"step-confirm"`): asks for local confirmation before every action.
  - `"dry_run"` (alias `"dry-run"`): plans and reports actions without touching the desktop (`executed = false`).
  - `"guide"`: allows on-screen annotation only and blocks all desktop input.
- `pacing`:
  - `"calm"`: adds a `300 ms` pre-click guard; any user pointer movement past the guard threshold (`3 px` observed on 2x macOS M4) cancels the click cleanly.
  - `"standard"` (default): balanced human-readable motion (`24` / `16` ms hover and hold).
  - `"fast"`: minimal pause before clicking (`4` / `4` ms).
- `burst_pacing`: optional pacing for the 2nd and later desktop actions of one instruction (`"calm"`, `"standard"` or `"fast"`). The first click of an instruction keeps `pacing`, so the cautious pre-click guard still covers an unexpected window change; a continuous multi-step task then runs its follow-up clicks with the faster setting. Unset keeps `pacing` for every step.
- `speech_vad`:
  - `"silero"` (default): the bundled Silero VAD model gates live microphone speech (1.8 MB, shipped in the binary and the APK, no download). Steady background noise such as fans or keyboards no longer starts a turn, and noisy rooms stop cutting off at the 15 s / 30 s cap. Falls back to the energy gate if the model cannot be loaded.
  - `"energy"`: the original adaptive RMS gate, useful for telemetry or comparison.
- Text fast path (no toggle): on macOS the focused control is read through Accessibility each capture (`editable`: plain text field = `true`, anything else or unknown = `None`/`false`). When focus evidence is a plain editable field and the text is a non-empty string whose only control characters are line breaks (`\n`, `\r`), the optional composite risk decider is skipped and the local deterministic rules still apply; destructive words, shell text and erasing control characters keep their review. Only `Action::Text` / a single-line block gains this; clicks and key chords are unchanged.
- `action_block_enabled` (default `true`): lets the model submit a `action_block` of 1 to 16 sequential steps that are admitted and executed in one turn without a model round-trip between them. Each step still passes its own admission decision and review stops the whole sequence; a failed step aborts the rest. A **fast block** (only `type_text` / `press_key` / `wait`, no pointer target) skips the per-step capture, visual verification and progress sample and takes one final frame after its last step; a **guarded block** (with `click` / `move` / `scroll`) keeps the per-step capture and verification. Set `false` to restrict the model to one action per call.
- `verify_before_click` (default `true`):
  - before a pointer action (`click`, `scroll`, `drag`) the runner captures the screen again and compares the target area against the frame the model decided on. A meaningful difference refuses the action before any input, and the fresh frame becomes the one the model re-decides on. Set `false` to skip the extra capture (for example on very slow capture backends).
- `takeover_pauses` (default `true`):
  - the pointer belongs to the operator: a physical pointer move past `deadband_px` or any key press pauses a running turn and releases held inputs. A single small jitter inside the deadband is ignored; `Resume` returns to the paused turn. Set `false` when incidental input must not interrupt a watched run. Double Escape and the HUD Stop button always interrupt regardless of this setting.
- Spending limits (micro-USD, `1_000_000 = $1`):
  - `max_session_micro_usd`: cap for one session; a new session starts from zero.
  - `max_daily_micro_usd`: cap for the current UTC day, seeded from the ledger so a restart cannot reset it.
  - `max_total_micro_usd`: lifetime cap across every session (seeded from the ledger).
  - DeepSeek quotes double during its peak windows (01:00–04:00 and 06:00–10:00 UTC on weekdays). A model missing from the catalog is counted at the dearest published tariff when estimating a budget, never as free; `workdive usage` reports both the known spend and that worst-case estimate.
- `review_policy` (Standard execution only; a stricter `execution_mode` always wins):
  - `"standard"` (default): keeps every built-in prompt (editing, high impact) and optional `decide` risk advice.
  - `"reduced"`: skips routine editing prompts (plain Enter / Delete / Backspace, plain multiline text) and optional risk advice; risky chords, shell text and destructive labels still require local confirmation.
  - `"unattended"`: no built-in prompts and no risk advice. **Setting it in the file is rejected** — it only takes effect via `--review-policy unattended` on a local launch, so a config edit cannot silently disable confirmation.
- `unknown_text_focus` (macOS text entry):
  - `"block"` (default, fail-closed): typing and printable key presses are refused when the focused field cannot be positively identified.
  - `"confirm"`: the same absence of evidence becomes a local `Confirm` review request; positive protection signals (secure input, untrusted Accessibility, a secure text field) still block outright.
- `review_timeout_secs` (default `30`): how long the local `Confirm` card waits for the operator before the action is cancelled. A multi-line text card needs reading time; `0` is rejected. A click on an expired card cancels instead of executing.
- Multi-line text (no toggle): a line break (`\n`, `\r\n`, a lone `\r`) in typed text is ordinary text and never asks for a confirmation; only the erasing control characters (`\x08` backspace, `\x7f` delete) keep their review, and shell or system-power words still prompt wherever a line break places them. On typing, each line break is sent as a real Return key on macOS and Windows (and as `XK_Return` on X11), and `\r\n` / `\r` count as one break, so a multi-line problem reaches Notes or any text area intact.
- `risk_frame_max_age_ms` (default `100`, `0` always re-captures): how old the most recent observation may be and still be reused as the risk evidence of one admission decision. Within a single decision the frame is captured at most once; policy lists, the editable-focus check and the mandatory floor always capture their own fresh frame. Set `0` to restore one capture per check.
- Screen noise (no toggle): a region that keeps changing on its own — a clock, a ticker, a video — no longer stops `wait on screen` from settling. Once the same pixel-only area changes alone twice (no focus, window-title or geometry change), later changes confined to it count as unchanged for that wait; a window, focus or geometry change clears the mask. This only affects the stability loop, never `after()` verification or the frame the model sees.
- `frame_stream` (default `"auto"`): `"auto"` starts a background screen sampler while a session is Running (a 250 ms `observe_passive` cycle, `FrameGate` change detection, 1 s heartbeat, 300 ms pause on HUD interaction). It only publishes a change signal into the observation pool's existing waits: `after()`'s visual-verify settle and `wait on screen` end as soon as the picture changes instead of sleeping the fixed 160 ms / polling every 150 ms, and the wait still captures its own frame for verification — `observation_id`, the 16-slot pool and `apply()` staleness are untouched. `"off"` keeps the original fixed polling.
- `busy_skip` (default `true`): a non-input action (move / scroll / wait / inspect) whose only post-action change is pixel noise inside a region that was already changing on its own on a previous step, with the same active window id and title, skips the remote verification and reports `Executed`. The region is learned from the first pixel-only change (padded by 24 px); a focus / title / geometry change clears it. Clicks, drags, keys and text always verify as before. Set `false` to keep the original verification for every step.
- `partial_addressability` (default `false`): when `true`, a stable interim transcript (repeated by the recognizer, at least two words and six characters) starts the addressability check once while the final utterance is still being produced; a final that starts with that hinted text reuses the verdict instead of asking the decider again, and any other final discards it and asks normally. Off by default, so every final still reaches the decider once.
- Session log (no toggle): every accepted command is recorded under `<config dir>/session-log.jsonl` (local RFC 3339 time, source `text` for typed input or `voice` for a spoken transcript, and the words), newest last, at most 500 entries. The HUD panel's "Session log" sheet lists them newest first with a source tag and has a Clear button at the top right; the TUI's Settings page has the same list on `x` (reload `r`, clear `c`). Clearing truncates the file; Android keeps the same format under `files/session-log.jsonl` and the same page under Settings. Consoles also print each accepted input with its source tag: the Live view shows the six most recent inputs (`文字` / `语音`), and `workdive run` (attached or standalone) prints every typed or spoken input to stderr as `[文字] …` / `[语音] …`.
- `local_proof` (default `true`): after an action whose result the local screen text can prove, the step confirms without a remote visual call. Two evidence sources, both local-only and never sent to a model or logged: the active window title / app name, and on macOS the focused plain-text control's `AXValue` (secure fields, secure input and untrusted Accessibility give nothing; other platforms give only the title). A semantic action whose `expected_effect` quotes the text it expects (`"Saved"`, `「已完成」`, backticks) attaches `ScreenTextContains`; a confirmation needs the text on the window title, app name or focused value (case-insensitive substring); a miss stays `uncertain` — never `contradicted` — so a proof can not turn a working path into a retry. Set `false` to attach no `ScreenTextContains` predicate.
- `frame_dedup` (default `true`): in a chat-protocol session (`openai-chat` / `deepseek-chat` / `anthropic` / `ollama` with a retained conversation), a frame whose screen signature, pixel size and scene revision match the last frame attached in the same epoch is not uploaded again. The turn carries a `[screen unchanged since the previous screenshot; the image above still applies]` note instead and the previous image stays in history; a changed screen uploads its new frame and replaces the old one, so a request always holds exactly one picture. Stateless protocols (`openai-responses`, `gemini-http`) keep sending every frame. The re-used frame is not counted in `images_sent`. Set `false` to upload every frame again.
- `wait_text` (default `true`): offers the two semantic text waits to the model — `wait {for: "wait_for", text, max_ms}` ends as soon as the text appears on screen and `wait {for: "wait_gone", text, max_ms}` as soon as it leaves. The check is local and free (no model call, no pixel change needed): the active window title and app name from the capture, plus the focused control's `AXValue` on macOS when it is a plain text field (secure fields, secure input and untrusted Accessibility give nothing). A wait that cannot read any screen text keeps polling until `max_ms` and still returns `Executed`, so the model can re-check. Set `false` to refuse the two conditions, for a prompt that does not know them.
- `instant_commands` (default `"extended"`): which phrases are matched locally before any model call. `"core"` keeps the original scroll / zoom / press / type / clear / open-URL / browser shortcuts; `"extended"` adds `open <App>` / `switch to <App>` (launch an app by a capitalised name; lowercase words and task sentences stay with the model) and `search <site> for <query>` (fixed Google / GitHub / Wikipedia / YouTube URLs, only the query is user text); `"off"` sends every phrase to the model. Matched phrases still pass the same admission and review gate as a model action.

Under `[policy]` (checked before any review; a denial never reaches a decider or the `Confirm` card):
- `denied_apps`: array of app IDs; actions targeting them are refused. Exact match, so window titles, substrings and wildcards do not select apps. `focus_window` and `launch_app` targets are checked by their own target name, other actions by the foreground app.
- `denied_actions`: array of effect classes — `move`, `click`, `drag`, `scroll`, `key`, `text`, `focus_window`, `launch_app`, `open_url`, `clipboard_paste`, `annotate`.
- `review_actions`: array of the same classes; each requires local confirmation under every review policy.

Under `[privacy]`:
- `excluded_apps`: array of app IDs. An action aimed at one of these apps is refused and its observation withheld, including when the foreground app only supplies the context for a targeted `focus_window` / `launch_app`.

### MCP tools: return_observation and workflow_v1

`desktop_act` accepts two additional fields:
- `return_observation` (boolean, default `false`): attach the post-action frame to the same reply, for `move`, `click`, `drag`, `scroll`, `text`, `key` and workflows. Wait-only, `inspect` and overlay actions cannot request it, and a cropped observation must be followed by a full `desktop_observe` first.
- `workflow` (`{ "steps": [...], "checkpoints": [...] }`): 1 to 12 ordered steps using the action-block vocabulary, each admitted on its own. `checkpoints` names up to 3 strictly increasing one-based step numbers before the final step; the workflow stops before that step and returns `status: "checkpoint"` with `completed_steps` and `next_step`. A review, refusal or failure ends the workflow at that step — earlier steps may already have run.

Under `[ui]`:
- `locale`: `"en"`, `"zh-cn"`, `"ja"`, `"ko"`, `"es"`, `"pt-br"`, `"ru"`
- `hud_style`: `"pill"`, `"companion"`, `"tray-only"` (kebab-case, as serialized)
- `hud_anchor`: `"top-left"`, `"top-right"`, `"middle-left"`, `"middle-right"`, `"bottom-left"`, `"bottom-right"` (kebab-case, as serialized)
- `hud_scale`: `0.5` to `3.0`

These preferences can be changed persistently in `workdive ui` (`4 System`) or by editing `workdive.toml`, and temporarily overridden per command via `--locale`, `--hud-style`, `--hud-anchor`, `--hud-scale`, and `--skin`.

## Optional local recording, watch, EOT, and provider timeouts

- `[recording]` (human-initiated only via CLI/TUI/popover; never exposed to AI models or MCP):
  - `output_dir`: target directory for finalized MP4 files (defaults to `~/.config/workdive/recordings`).
  - `include_hud`: `true` by default; `false` omits WorkDive's HUD when supported by the OS recorder (on Windows without capture exclusion support, returns a clean unsupported error).
  - `max_disk_mb`: optional positive cap; old recordings are never auto-deleted (stops cleanly when full).
- `[watch]` (optional passive local-first monitor; holds zero desktop control authority):
  - `enabled`: `false` by default; `interval_ms` (default `2000`), `allow_remote` (`false`), optional `max_calls`, optional `condition`.
- `[control.speech_eot]` (optional external HTTP end-of-turn sidecar):
  - `enabled`: `false` by default; optional `endpoint`, `timeout_ms`, and `threshold` (`0.0` to `1.0`).
- `[wake]` (voice wake-up; the settings window Speech page toggles it):
  - `enabled`: `false` by default. When `[wake]` is enabled the legacy
    `[control] wake_enabled` / `wake_words` must be empty; if only the legacy
    keys are set, the old transcript-prefix behaviour is kept unchanged.
  - `engine`: `kws` (default, acoustic gate on the bundled sherpa-onnx
    Zipformer zh-en 3M model) or `transcript` (the legacy behaviour: the
    recognizer transcribes everything, then checks the transcript prefix).
  - `mode`: `wake_then_command` (default: wait for the wake word, open a
    command window, treat the next utterance as the instruction) or
    `same_utterance` (the wake word must start the same sentence).
  - `words`: 1–16 built-in phrases (`你好小迪`, `嗨小迪`, `小迪小迪`,
    `你好助手`, `你好戴夫`, `嗨戴夫`, `Hey Dive`). Custom phrases are not
    accepted because the model needs phoneme tokens that cannot be made on
    device.
  - `command_window_ms`: 2000–15000, how long the gate waits for an
    instruction after a hit (default 6000).
  - `threshold` (`0.05`–`0.95`, default `0.25`) and `score` (`0.1`–`10`,
    default `1.0`): keyword-spotter matching knobs; the settings window
    exposes three sensitivity presets (high `0.18`, standard `0.25`,
    low `0.35`). While the gate waits for a wake word it never transcribes,
    uploads or stores audio; a `SpeechEvent::WakeWord` is only emitted after
    the model matched.
- Per-provider `[providers.<name>]` fields: optional `timeout_secs` (must be `>= 1`), `vision_max_edge` and `vision_detail` (`auto`, `low`, `high` or `original`; Gemini Live maps `low`/`high` to `mediaResolution`, which trades image tokens for detail). The brain's default screenshot edge is 1280 px (set `vision_max_edge` on the brain provider to lower or raise it).
- Visual accuracy knobs (no extra configuration):
  - **Grounding refinement**: when the grounding model's viewport was downscaled and the answer is small (≤ 64 px on either side, or a point without a box), a second pass localises it on a native-resolution crop around the coarse answer. A small returned box also snaps the click point to the box centre.
  - **Retry after a miss**: when verification reports `contradicted` or `uncertain` for a grounded action, that query's cached location is dropped and the next attempt is prompted to look afresh. A `confirmed` clears the counter.
  - **Verifier crop**: `desktop_act` / `verify` sends the full before/after pair plus a native-resolution crop of the target region (±16 px) and names the goal in the claim (for example `The control "Save" was clicked.`).
  - **Ambiguous candidate tie-break**: with `decide = local`, when several grounding candidates tie on the deterministic label rank, the `verify` visual role picks one from the screenshot (risk review and wake-word logic stay local).
  - **Adaptive settle**: visual verification waits 160 ms after an action; if the screen is still pixel-identical to the pre-action frame, it waits one more 160 ms window before sampling (cancellable by Stop/pause/deadline).
  - **macOS window focus**: `focus_window` can now list on-screen windows and raise one exact window (Accessibility), instead of only launching the app.

## Network proxies

Model HTTP requests honor `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` (and lowercase variants) plus `NO_PROXY`, including `http://`, `https://` and `socks5://` / `socks5h://` proxies. WebSocket model connections connect directly without env proxies. Connectivity probes used by `doctor` and `provider test` stay direct.

## Upgrading from v0.3

Existing `v0.3` configs (`[profiles.*]` + string `[routing]`) continue to load automatically in `v0.6.1`. To convert your file to `version = 1` cleanly:

```sh
# Preview the exact unified diff without modifying anything
workdive config migrate

# Apply the migration after saving a private backup
workdive config migrate --apply
```

Run `workdive config show --json` afterwards to verify the resolved providers and role bindings.
