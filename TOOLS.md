# TOOLS.md — WorkDive 可调用的工具

本文件是**工具清单**：有哪些工具、做什么、参数是什么、风险等级如何。与代码保持一致：
- brain 工具来自 `src/models/brain/tools.rs`（桌面控制与回答）；
- MCP 工具来自 `src/mcp.rs`（对外暴露给宿主 agent 的六个工具）；
- 另列内部角色工具（语音、决策、校验），它们由系统调用、不直接暴露给模型。

> 本文件只描述「有哪些工具」，不定义工作守则（见 `AGENTS.md`），不写角色与输出格式（见 `PROMPT.md`）。

## A. Brain 工具（模型可调用）

| 工具 | 作用 | 主要参数 | 风险 |
| --- | --- | --- | --- |
| `move` | 移动指针悬停，不点击 | `target` | 低 |
| `click` | 移动到目标并点击（默认左键一次） | `target`, `button`, `count` | 中；破坏性标签需确认 |
| `drag` | 从一点拖到另一点 | `from`, `to` | 中 |
| `scroll` | 滚轮滚动（正数向上，负数向下，1–20 档） | `target`, `delta` | 低 |
| `key` | 按键或组合键（如 `["Ctrl","L"]`） | `chord` | 中；部分组合需确认 |
| `text` | 输入文本（整串一次给出） | `text` | 中；聚焦不确定时可能需确认 |
| `inspect` | 查看屏幕或定位命名控件（不执行动作） | `target` | 只读 |
| `wait` | 等待指定毫秒，或等屏幕/步骤/用户 | `ms`, `for`, `max_ms` | 只读 |
| `task` | 命名或清除屏幕上方的任务名 | `name`, `lasting` | 只读 |
| `look_back` | 回看 0–60 秒前的屏幕帧 | `seconds_ago` | 只读 |
| `stop` | 立即终止 WorkDive 会话；仅用于停止，不用于正常完成任务 | — | 控制 |
| `circle` / `ellipse` / `box` / `arrow` / `line` / `curve` / `label` / `formula` | 在屏幕上绘制标注形状；`label.text` 可含换行显示多行文字，`formula` 用 LaTeX 排版数学公式（本地 RaTeX，无需联网） | 各形状参数（`center`, `radius_px`, `bounds`, `from`, `to`, `points`, `at`, `text`, `latex`, `size_px` 等） | 只读（仅标注） |
| `annotate` | 一次提交多个标注形状（每轮最多一次，最多 64 个形状） | `shapes` | 只读（仅标注） |
| `clear` | 清除所有标注 | — | 只读 |
| `action_block` | 一次提交 1–16 步顺序动作，步间不再等模型往返 | `steps`（每项为 `move` / `click` / `type_text` / `press_key` / `scroll` / `wait` 之一） | 每步仍过准入与审查；失败中止后续 |
| `semantic_action` | 请求原生动作：`focus_window`、`launch_app`、`open_url`、`clipboard_paste` | `intent`, `target`, `expected_effect` | 中；按策略可需确认 |

**`target` 的写法**：`{"point":{"x":0–1,"y":0–1}}`（归一化坐标）或 `{"query":"控件文字"}`（按可见文字定位）。

**`action_block` 的两种块**：
- fast 块：只含 `type_text` / `press_key` / `wait`，块内中间步骤不截图、不校验，仅末步取一帧。
- guarded 块：含 `click` / `move` / `scroll`，每步前后截图并校验，坐标漂移时中止。

## B. MCP 工具（对外暴露给宿主）

| 工具 | 作用 | 备注 |
| --- | --- | --- |
| `desktop_observe` | 抓取一帧（灰度化前先裁剪 ROI，可限最大尺寸） | 只读；带 `session_id` 等 envelope |
| `desktop_act` | 提交一个动作 / 更新 / 受守卫的工作流 | 走准入与审查；`StepConfirm` 与破坏性动作需本地确认 |
| `overlay_annotate` | 在抓取画面上追加标注形状（空列表清空） | 只读（标注） |
| `session_status` | 读取当前会话状态与版本计数 | 只读 |
| `session_resume` | 检查本地控制是否已恢复 | 只读；不能清除暂停/停止/编辑/待确认 |
| `session_stop` | 停止自动化、释放按住的输入并清空音频 | 控制 |

## C. 内部角色工具（系统调用，不直接暴露）

| 角色 | 职责 | 默认 |
| --- | --- | --- |
| `speech` | 语音转文字、VAD 门控、静音断句（EOT） | `disabled` |
| `decide` | 快速是/否判定：可寻址性、风险升级、重排、watch 条件 | `local` 规则 |
| `motor` | 把目标转成指针坐标（`direct` / `grounding` / `dexter`） | `direct` |
| `verify` | 判定动作是否改变了预期屏幕/窗口状态 | `os` 谓词 |

## D. 附：命令与即时命令（不经模型）

- **即时命令**（`src/control/instant.rs`，逐条仍过准入与审查）：
  `clear`、`scroll up|down [N]`、`page up|down`、`a page`、`half a page`、`a little`、
  `open <url|裸域名>`、`zoom in|out`、`press <组合键>`、`type <文本>`、
  `again` / `a little more` / `another page`（15 秒窗口），以及浏览器快捷键
  （`next|previous tab`、`select all`、`reload`、`back`、`forward`、`find`、`new tab`）。
- **听写**：`type` / `dictate` / `输入` / `听写` + 文本，直接把文本送进当前焦点。

## E. 工具选择速查

| 想做的事 | 用哪个 |
| --- | --- |
| 先看当前屏幕 | `inspect`（或宿主侧 `desktop_observe`） |
| 输入一串文字 / 算式 | `text`（整串一次）或 `action_block` 的 `type_text` |
| 填多个字段、连续快捷键 | 一个 `action_block` 提交，不要一步一步来 |
| 点页面上的某个文字 | `click` + `query`（或 `semantic_action` 的 `click`） |
| 打开应用 / 网址 | `semantic_action` 的 `launch_app` / `open_url` |
| 删除、支付、发送等 | 先说明风险并等确认；不要绕过审查 |

## 与其它文件的分工

- 工作守则 → `AGENTS.md`
- 角色与输出格式 → `PROMPT.md`
- 能力触发与执行步骤 → `skills/<name>/SKILL.md`（本文件不重复）
