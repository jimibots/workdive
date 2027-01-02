# CLI, TUI Console, MCP, and Local ACP Guide

WorkDive `v0.6.0` gives you three interchangeable ways to work: an interactive terminal console (`workdive ui`), 19 scriptable CLI subcommands (all supporting `--json`), and native MCP / local ACP integrations.

## 1. Terminal console (`workdive ui`)

Run `workdive ui` in any terminal (works locally and over SSH):

- **First-run wizard** (when no `workdive.toml` exists yet; on a local macOS desktop this is a native graphical window — see `docs/macos.md` — while terminals, SSH sessions and `WORKDIVE_NO_SETUP_UI=1` use the terminal wizard below), two stages:
  1. **System permissions** (skipped automatically when the platform needs none): each required permission is listed with its state. `Enter` asks the operating system for the highlighted permission (system prompt or System Settings pane), `o` opens the matching settings pane, `r` re-probes without prompting, `c` continues once the required permissions are granted. On macOS: Screen Recording, Accessibility and Input Monitoring are all required. If the required set is still missing, continuing shows a warning and stays on the step.
  2. **Model setup**: choose interface language (auto-selects from your system locale across 7 languages, including Russian), pick a model provider preset — official APIs (default **`DeepSeek`** `https://api.deepseek.com` · `deepseek-chat`, key may stay empty until `DEEPSEEK_API_KEY` is set; `SGLang Omni`, `Ollama`, `OpenAI`, `Anthropic`, `Gemini`, `Qwen Omni Realtime`), cloud APIs serving open-weight models (`SiliconFlow`, `ModelScope`, `OpenRouter`, `Kimi (Moonshot)`, `Zhipu GLM`; each prefills its endpoint and `API_KEY_ENV`, you only enter the model ID and key), `Custom` for any other protocol/endpoint, an auto-detected local ACP CLI tool, or skip for later, then choose execution mode (`Standard`, `Step confirm`, `Dry run`, `Guide`) and pacing (`Calm` / `Standard` / `Fast`).
- **Four console views** (switch with `1`–`4` or `Tab`, exit with `q`):
  - **`1 Live`**: Resident daemon status, `[s] Start daemon`, active route, execution defaults, local recording toggle (`v`), the recent accepted typed and spoken inputs (`文字` / `语音` tags, newest last, up to six), and most recent run.
  - **`2 Models`**: Manage named providers, assign the 5 roles (`Brain`, `Decide`, `Motor`, `Verify`, `Speech`), set credentials, and test reachability. When a shared provider omits a provider-level `model`, the detail pane displays `Model override`.
  - **`3 Activity`**: Recent 7-day execution history (`u` opens usage and estimated cost).
  - **`4 System`**: Persistent preferences (language, desktop HUD style/anchor/skin, execution mode, pacing, recording settings), memory browser (`g`), diagnostics (`h`), and session log (`x`, typed and spoken commands with a Clear button key `c`).

![WorkDive terminal console Models view](../assets/workdive-tui-models.png)

## 2. Full CLI reference (19 commands)

Every command accepts `--json` for scripting and agent callers, plus `--config <TOML>`, `--locale`, `--hud-style`, `--hud-anchor`, `--hud-scale`, `--skin`, and `--session <wayland|x11>`.

| Group | Commands | Purpose |
| --- | --- | --- |
| **Console & interactive** | `workdive ui`<br>`workdive run [--prompt TEXT] [--text-only] [--headless]` | Open the terminal console or start a direct voice/text session. |
| **Daemon, session & recording** | `workdive daemon start\|stop\|status\|run\|logs`<br>`workdive session status\|pause\|resume\|stop\|reset`<br>`workdive record start\|status\|stop` | Manage the single-writer background service, inspect or control the live session, or toggle default-off local screen recording. |
| **Config & models** | `workdive config show\|migrate`<br>`workdive provider list\|add\|edit\|remove\|route\|test`<br>`workdive credential list\|set\|remove` | Inspect/migrate `workdive.toml`, wire named providers to roles, test reachability without leaking secrets, and store keys privately via stdin. |
| **Host integration & MCP** | `workdive connect <claude-code\|codex\|opencode\|cursor\|antigravity>`<br>`workdive disconnect <host>`<br>`workdive mcp [--headless] [--print-config]` | Register/remove WorkDive cleanly in coding agent configs (aliases: `claude`, `open-code`, `agy`), or serve the 6 desktop tools over JSON-RPC stdio. |
| **Local ACP uplinks** | `workdive uplink list\|prompt\|cancel\|steer\|progress` | List auto-detected local ACP CLI agents, send jobs, steer active jobs, inspect cursor-based progress, or cancel running work. |
| **Memory & diagnostics** | `workdive memory list\|add\|forget\|edit\|reload`<br>`workdive self-check`<br>`workdive doctor [--all-routes] [--auth]` | Manage private persistent memory, test local capture/HUD/input monitoring, and check environment health. |
| **Records & benchmarks** | `workdive usage [--days N]`<br>`workdive history [--days N]`<br>`workdive bench --output <DIR> [--gui]`<br>`workdive register [--overwrite]` | Summarize token usage and cost, list recorded runs, benchmark capture/models, or register KWin Wayland desktop authorization. |

> **Note**: Changing and persisting UI/pacing preferences (`locale`, `hud_style`, `hud_anchor`, `skin`, `execution_mode`, `pacing`) is currently done in `workdive ui` (`4 System`) or by editing `workdive.toml`. CLI flags apply per invocation.

### Common CLI examples

```sh
# Check host readiness in JSON
workdive doctor --json

# Add an OpenAI-compatible provider (explicit --model required) and route brain to it
workdive provider add local_vllm --kind openai-compat --endpoint http://127.0.0.1:8000/v1 --model my-model
workdive provider route brain local_vllm

# Store a secret via stdin without placing it in shell argv
printf '%s\n' "$MY_API_KEY" | workdive credential set work

# Register WorkDive inside Claude Code without touching other settings
workdive connect claude-code

# Preview v0.3 -> v1 config migration before applying
workdive config migrate
```

## 3. What local ACP uplinks are (`workdive uplink`)

**ACP (Agent Client Protocol)** lets WorkDive talk to local command-line agents over stdin/stdout JSON-RPC without asking you to configure a separate API key.

During first-run setup, WorkDive checks `PATH` for five supported local CLIs:
- `codex-acp`
- `claude-agent-acp`
- `qwen` (invoked with `--acp`)
- `gemini` (invoked with `--acp`)
- `qodercli` (invoked with `--acp`)

If any are found, WorkDive lists them dynamically under setup step 2 (machines without them do not see those entries). Choosing one adds an `[uplinks.<name>]` entry so you can dispatch jobs via `workdive uplink prompt` while permission requests route through WorkDive's native desktop approval card.

## 4. MCP desktop tools (`workdive mcp`)

| Tool | Purpose |
| --- | --- |
| `desktop_observe` | Capture a HUD-excluded screenshot and display geometry (`monitor_id`, `max_size` optional). |
| `desktop_act` | Submit one pointer/key/wait action or semantic update (`envelope` fences stale coordinates; risky clicks wait at `Confirm`). |
| `overlay_annotate` | Draw click-through highlights (`circle`, `ellipse`, `box`, `arrow`, `line`, `curve`, `label` with multi-line text, `formula` for LaTeX math typeset locally with RaTeX; optional `color` and `fill`; up to 64 shapes per call) or clear with an empty list. |
| `session_status` | Read current state (`Active`, `Paused`, `Reviewing`, etc.) and revision counters. |
| `session_resume` | Read-only check of whether control has resumed; cannot clear pause, stop, edit or a pending review. |
| `session_stop` | Halt automation, release held inputs, and flush pending audio immediately. |

Pass `--headless` to keep desktop tools available without rendering the floating HUD pill.
