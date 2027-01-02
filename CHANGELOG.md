# 变更日志

本项目的版本号规则：**每次改动递增最后一位，满 10 进位**。
例如 `0.5.1 → 0.5.2 → … → 0.5.9 → 0.6.0 → … → 0.9.9 → 1.0.0`。

版本号递增与 Gitee 发行版**不同步**：每次改动只递增版本号并记入本文件，
Gitee 发行版（Release）由维护者**不定期手工发布**，不会每次改动都自动创建。

## v0.7.32 — 2027-01-02

屏幕上可以显示多行文字和数学公式。

### 新增
- **`formula` 标注形状与单工具**（`src/overlay/mod.rs` `OverlayShape::Formula`、`src/control/mod.rs` `Action::Formula`）：在归一化坐标 `at` 处排一个 LaTeX 数学公式，字段 `at`、`latex`（≤2000 字符、非空、无控制符）、可选 `size_px`（10–96，默认 22 像素 em）、可选 `color`。`annotate` 的 `shapes` 与单工具 `formula` 都接受；`tools.rs` / `mcp.rs`（`overlay_annotate` 与 `desktop_act`）/ `validation` / `canvas` / `gate` / `admission` / `history` 全链路同步。
- **本地排版、零联网**（`src/overlay/render.rs::typeset_formula`）：用纯 Rust 的 RaTeX（`ratex-parser` / `ratex-layout` / `ratex-render` / `ratex-types`）把 LaTeX 转成透明 PNG 再合成到 HUD 画布，公式画在深色圆角卡片里、按显示器缩放；内置 KaTeX 字体，支持 `\frac`、`\sqrt`、上下标、积分、`aligned` 多行对齐，以及 `\text{中文}`（走系统 CJK 字体回退）。非法 LaTeX 只记日志并跳过该形状，不影响同屏其他标注。
- **多行文字**：`label.text` 本来就按 `\n` 换行，本次在工具描述与文档里写明可写多行笔记，并补了「两行比一行高」的渲染测试；多行 `label` 与 `formula` 可同屏混排。
- 依赖：`Cargo.toml` 增加 4 个 `ratex-*` crate；`tiny-skia` 打开 `png-format` 特性用于解码公式 PNG。

### 许可与文档
- `NOTICE` 增加 RaTeX（MIT）与 KaTeX 字体（OFL-1.1）条目；新增 `THIRD_PARTY_LICENSES/ratex-MIT.txt`、`THIRD_PARTY_LICENSES/OFL-katex-fonts.txt`。
- 七份 README 的 `overlay_annotate` 行、`docs/cli-and-tui.md`、`docs/system-design.zh-CN.md`、`TOOLS.md` 补 `formula` 与多行 `label` 说明。

### 测试
- `models::brain::tools::tests::formula_tool_and_annotate_formula_shape_parse_latex_and_size`：单工具与 `annotate` 内解析、`aligned` 源码、尺寸/颜色、带索引路径的拒绝。
- `overlay::render::tests::typeset_formula_returns_ink_for_latex_and_none_for_garbage`：标准二次公式出像素、坏 LaTeX 返回 None。
- `overlay::render::tests::annotations_draw_a_formula_and_multiline_labels_without_failing`：青色公式墨迹、坏公式被跳过、两行标签比一行高。

## v0.7.31 — 2027-01-02

暂时停用语音唤醒（桌面端与 Android 端），语音输入回到「直接说话即指令」。

### 改动
- **桌面端唤醒门控失效**（`src/config/mod.rs::wake_effective`、`src/control/mod.rs::ControlConfig::from`）：`[wake]` 段与旧 `[control] wake_enabled` / `wake_words` 键仍可解析、校验并保留在配置里，但 `wake_effective()` 恒返回关闭；`ControlConfig::from(&AppConfig)` 也不再带入唤醒字段。麦克风不再走「先等唤醒词」的声学门控，转写文本不再要求唤醒词前缀，HUD 不再显示「说唤醒词」提示。
- **设置窗口移除唤醒开关**（`src/overlay/settings.rs`）：语音设置页不再显示唤醒开关、灵敏度档位和词表；`SettingsHit::WakeEnable` / `WakeSensitivity` 与对应处理函数一并删除。
- **Android 端停用**：设置列表的「语音唤醒」入口与 `Page.WAKE` 页面移除；`MainActivity.onResume` 不再 `WakeService.resumeIfArmed`，`AgentService` 结束时不再重新武装，主页不再显示「待唤醒」；`WakePrefs` 新增 `PAUSED = true` 与 `effectiveEnabled()`，`load()` 恒返回未开启，`WakeService.start` / `resumeIfArmed` 入口直接返回。唤醒相关的 Kotlin 类与内置模型保留，恢复时打开 `PAUSED` 即可。
- **文档**：`docs/configuration.md` 与 `workdive.example.toml` 说明 `[wake]` 为「本版本暂停、仅保留兼容」。

### 测试
- `tests/contracts_suite.rs::voice_wake_up_stays_paused_even_when_the_config_asks_for_it`：`[wake] enabled = true` 与 legacy `wake_enabled = true` 均不再产生有效唤醒，`ControlConfig` 字段恒为关闭。
- 设置窗口测试 `speech_page_no_longer_offers_the_wake_controls`；`invalid_wake_word_is_refused_by_the_config_boundary` 补断言已保存的 `[wake]` 不生效。
- Android `WakeWordTest.wakeUpStaysPausedEvenWhenTheStoredSwitchSaysOn`。

## v0.7.30 — 2027-01-02

修复「云端语音没有密钥却能被保存，导致下次启动报缺少环境变量」的问题。

### 修复
- **云端语音无密钥不再允许保存**（`src/overlay/settings.rs::save_cloud_speech`）：保存前用候选 `openai-transcribe` 配置试解析一次凭据（`EnvFileStore::resolve`）；非本机地址且既未输入新密钥、该提供商也没有已存 `credential_name` 时，提示「请先填写 API 密钥：该云端语音服务没有密钥将无法使用。」（新 i18n 键 `SettingsCloudKeyRequired`，7 语言 + ASCII）并拒绝保存。本机回环地址仍可无密钥保存。之前保存会把 `routing.speech` 绑定到一个没有密钥的 `cloud-speech`，守护进程启动时即报 `Missing environment variable OPENAI_API_KEY for profile 'OPENAI_API_KEY'` 而无法工作。
- **保存前清掉旧提示**：`save_cloud_speech` 开头把 `notice` 置空，复用同一个窗口连续保存时，上一次的提示不会冒充本次结果。
- **缺失密钥报错点名的是提供商而不是变量**（`src/models/routing.rs::RoutePlan::bind`）：`EnvFileStore::resolve` 只知道凭据变量名，会把 profile 字段填成变量名本身；现在 `bind` 把它改写为路由指向的提供商名（如 `cloud-speech`），报错变成 `... for profile 'cloud-speech'`，可直接定位到该改哪个配置块。

### 测试
- 设置窗口单测 `cloud_speech_without_any_key_is_refused_so_the_route_never_fails_at_start`：无密钥保存被拒且配置不变（仍是 `local-stt`）；回环地址无密钥可保存。
- 路由测试 `missing_key_for_a_named_provider_names_the_provider_not_the_variable`。
- i18n：`MsgKey::ALL` 471 → 472。

### 本机配置
- `~/.config/workdive/workdive.toml` 的 `routing.speech` 已由 `cloud-speech`（无密钥）改回 `local-stt`（SenseVoice），并移除空的 `[providers.cloud-speech]`；原文件备份为 `workdive.toml.bak-20270102-153446`。

## v0.7.29 — 2027-01-02

桌面端与 Android 端语音唤醒（P0）：新增 sherpa-onnx 流式关键词检测作为声学门控，听到内置唤醒词后才把音频交给识别器；唤醒前不转写、不出网、不落盘。

### 桌面端
- 配置 `[wake]` 段（`AppConfig.wake`，`src/config/mod.rs`）：`enabled`、`engine = "kws"|"transcript"`、`mode = "wake_then_command"|"same_utterance"`、`words`、`command_window_ms`（2–15 s）、`threshold`、`score`；校验内置词表、词长 2–16、阈值范围。老配置 `control.wake_enabled/wake_words` 通过 `AppConfig::wake_effective()` / `ControlConfig::effective_wake()` 折算为旧的 `transcript + same_utterance`，行为与测试原样保留。
- 新模块 `src/models/speech/kws.rs`：sherpa-onnx `KeywordSpotter`（zipformer zh-en 3M int8，约 5.5 MB，随仓库内置在 `assets/models/kws/`，首次使用解包到 `~/.config/workdive/models/kws/`，无需下载）。内置 7 个唤醒词：你好小迪、嗨小迪、小迪小迪、你好助手、你好戴夫、嗨戴夫、Hey Dive（ppinyin / CMU 音素 token 已用 `sherpa-onnx-cli text2token` 生成并验证）。`open_gated()` 在常驻等待阶段只把麦克风帧喂给 spotter，命中后发出新 `SpeechEvent::WakeWord`，打开 `command_window_ms` 的命令窗口并把后续帧交给原有受控识别链路；窗口内无人开口则取消识别器并发出 `SpeechEnded` 回到等待；模型不可用时回退到普通 `open_controlled`。`open_microphone()` 统一入口。
- 对话层（`src/control/owner/dialogue.rs`）：门控 + `wake_then_command` 时 `addressed()` 不再要求句首唤醒词（唤醒已由声学层确认）；`WakeWord` 事件写入 `SessionEvent::WakeWord`（交互终端显示 `[wake]`），并清空 HUD「待唤醒」提示；窗口超时后恢复。
- 路由（`src/models/routing.rs`）：`LocalDecider.wake_words` 仅在需要前缀匹配时注入，门控模式下不会把不带前缀的指令判为无关。
- HUD：`HudContext.wake` 携带唤醒词，`PillLayout` / `render.rs` 在 `Ready`（以及门控等待期的 `Listening`）状态显示「说「你好小迪」唤醒」；命中后自动消失，`Running` 期间不显示、不抢麦。
- 设置窗口（`src/overlay/settings.rs`）：语音页新增「语音唤醒」开关与灵敏度（标准/高/低，对应阈值 0.25/0.18/0.35）、内置词说明；`save_wake_settings()` 只改 `[wake]` 段并在开启时清掉旧 `control.wake_enabled`；语音页支持滚动（原来超过高度会截断）。
- i18n：新增 14 个键（`StatusWakeArmed`、`SettingsWake*`），7 种语言含 ASCII 回退，`MsgKey::ALL` 457 → 471。
- 测试：`kws` 单测 8 项（词表/词行/解包/录音命中/闸门不提前开会话/闸门命中开窗/旧配置回退）；`dialogue` 新增 `addressed_prefix_rule_depends_on_the_wake_engine_and_mode`；设置窗口 `wake_toggle_persists_...` 与 `invalid_wake_word_is_refused_...`。

### Android 端
- 新模块 `voice/KeywordWake.kt`：内置模型资产 `assets/kws/`（随 APK，约 5.5 MB）+ `KeywordWake`/`KeywordGate` 封装 sherpa-onnx `KeywordSpotter`，同一份内置唤醒词与 `keywords.txt` 生成逻辑。
- 新服务 `service/WakeService.kt`：前台常驻（`foregroundServiceType="microphone"`），录音循环只喂关键词检测；命中后发通知、释放麦克风并启动 `AgentService`（`voice=true`）；任务结束由 `AgentService.onDestroy` 调 `WakeService.resumeIfArmed()` 重新待命；常驻通知带「关闭唤醒」动作。
- 新模块 `voice/WakePrefs.kt`、`voice/WakeState.kt`：`workdive_prefs` 保存开关/唤醒词/灵敏度；首页与设置页共享状态。`WakeWordLogic.shouldStartTurn` 保证执行中不抢麦。
- 界面：设置页「语音唤醒」行与 `Page.WAKE` 页（开关、切换唤醒词、切换灵敏度、耗电说明）；首页待唤醒时显示「待唤醒：说「你好小迪」或点下方开始」；`MainActivity.onResume` 每次前置时重新武装；`AndroidManifest.xml` 注册 `WakeService`。
- 单测 `WakeWordTest`（5 项：词行格式、未知词拒绝、去重、空闲门控、灵敏度循环），`testDebugUnitTest` 60 项通过。

### 通用
- 版本 0.7.28 → 0.7.29（全仓含七份 README、Android `versionName`、`Cargo.lock`）。

## v0.7.28 — 2027-01-02

命令输入框增加复制、粘贴、全选、剪切；输入超过可视宽度时不再丢最后一个字。

### 文字操作（HUD 命令输入框）
- **选区**：`Shift+←/→/Home/End`（macOS 也支持在输入框内拖动鼠标，Windows 与 X11 支持 Shift+方向键/Home/End）扩展或收缩选区；鼠标点击输入框或普通方向键会收拢选区；选区以橙色半透明高亮绘制在文字下方，光标仍跟随插入点，选区不改变输入法合成状态。
- **快捷键**：`Cmd/⌘+C / V / X / A`（macOS）与 `Ctrl+C / V / X / A`（Windows、X11）分别执行复制、粘贴、剪切、全选；只读命令输入框、合成输入法时这些快捷键仍交给输入法，不会被抢走。
- **语义**：复制在有选区时复制选区，无选区时复制整段草稿；剪切复制后删除选区；粘贴把系统剪贴板文本插到光标处（替换选区，换行与制表符折成空格）；全选把选区设为整段；粘贴到空输入框也能正常落字。
- **跨平台剪贴板**：macOS 用 `NSPasteboard` 读写（经 `input.m` 的 `DD_INPUT_PASTE` 事件与 `set_clipboard`）；Windows 用 `OpenClipboard/GetClipboardData/SetClipboardData`（`CF_UNICODETEXT`，已为 `windows-sys` 开启 `Win32_System_DataExchange` + `Win32_System_Memory`）；X11 认领 `CLIPBOARD` 并应答其他程序的 `SelectionRequest`，`Ctrl+V` 通过 `convert_selection`/`SelectionNotify` 读取。
- **与输入法兼容**：输入法合成期间 Ctrl/Cmd 快捷键与选区命令不拦截，仍由输入法处理；`Undo` 不做（输入框无历史栈）。

### 输入超过可视宽度不再丢最后一字
- **根因**：编辑框水平滚动起点用了「≤ 偏移的最后边界」（向下取整），绘制起点会向左偏最多一个字宽，导致右端可绘制宽度变短，末尾字符被 `draw_text` 裁掉/省略；加上滚动后仍在用会省略号截断的绘制函数，最后一字就看不见了。
- **修复**：抽出 `visible_editor_window()`：起点改为「≥ 偏移的第一个边界」（向上取整），尾部按 `base_x + width` 精确取整；编辑框文字改用 `draw_text_clipped()` 不启用省略号，直接裁到文本框，长文本滚到末尾时最后一个字完整可见。`editor_index` 的点击定位继续使用同一 `editor_scroll` 偏移。
- 单测：`render.rs` 新增 `visible_editor_window_keeps_the_last_character_inside_the_field`、`editor_selection_draws_over_the_text_without_moving_the_caret`；`native/tests.rs` 新增 `selection_copy_cut_paste_and_select_all_edit_the_draft`、`clipboard_events_are_ignored_outside_the_editor`、`extend_caret_clamps_like_the_plain_caret`；`native_macos_suite.rs` 新增 3 项（Cmd 快捷键事件、合成期间不抢快捷键、剪贴板夹具）。
- 不改默认行为：未编辑时不处理这些事件，命令提交路径不变。

## v0.7.27 — 2027-01-01

多行文本（数学题进备忘录）不再要求确认，确认后的文本也能真正落到屏幕上。

### 修复
- **换行符不再触发确认**：`gate::has_control_key` 只把「会擦除已有内容」的控制符（`\x08` 退格、`\x7f` 删除）当需要确认的控制字符；`\n`、`\r\n`、单独的 `\r` 是多行文本本身，直接放行。`shell` / `system_power` 仍按整串（含跨行）判定，包含 `rm -rf`、`shutdown` 的词无论放在哪一行都照旧弹确认；`HighImpactOnly`（reduced 策略）同步。
- **多行文本按真实回车键入**：macOS 的 `type_text` 把换行改成 `CGEvent` 的返回值（`KeyCode::RETURN`）而不是塞进字符串事件的 `\n`；Windows 发 `VK_RETURN`；X11/XKB 映射为 `XK_Return`；`\r\n` 与单独的 `\r` 各算一次换行（不再产生两个回车）。之前即使确认通过，备忘录/文本域里也可能看不到换行或整段没落进去。
- **确认卡片等待时间可配**：新增 `[control] review_timeout_secs`（默认 30 秒，`0` 被拒绝）。原来写死 10 秒，长题目还没读完卡片就过期，点击过期卡片会被当成取消。
- **菜单栏时钟不再取消确认**：`gate::recheck` 在确认前后的截图像素比对中，忽略位于显示器顶部 44 pt 系统菜单栏条带内的变化（macOS 时钟跳分钟、电池/网络图标刷新）；条带以下任何变化（包括编辑区、别的窗口）仍判为画面漂移并取消。没有显示器几何信息时（例如测试或后端不给）保持原来的全量 fail-closed 比对。
- **文本快路径与本地证明同步放宽**：`CompositeDecider` 的常规文本判断和 `work::typed_proof` 允许 `\n`/`\r`，不再因为多行而放弃本地确认/跳过远端风险模型。

### 测试
- 单测 `gate::tests::line_breaks_do_not_prompt_but_erasing_controls_and_shell_still_do`、`gate::tests::recheck_ignores_menu_bar_clock_changes_but_not_edits_below_the_band`。
- 集成 `control_suite::multiline_text_types_directly_without_review_and_reaches_the_desktop`、`control_suite::multiline_crlf_text_also_skips_review`、`control_suite::a_reviewed_text_action_still_types_after_the_operator_confirms`。
- `config_v04_suite` 增加 `review_timeout_secs` 校验（默认 30、`0` 拒绝、`45` 生效）。
- `safety_v04_suite::dialog_and_super_actions_require_review` 里原来用 `"ls\n"` 测“需要确认”，改为 `"rm -rf dir\n"`（换行本身不再触发确认）。

## v0.7.26 — 2027-01-01

修复绘图场景下 `inspect` 被多余参数拒绝的问题。

### 修复
- **`inspect` 只读工具容忍未声明字段**：模型在 `inspect` 里附带 `reason`、`note` 等未声明字段时，不再整批拒绝（原报错 `Unexpected tool argument. Use only declared fields.`，`args={"extra_fields":1}`），直接忽略多余字段继续执行。`inspect` 不移动指针、不输入文字，多余字段无法改变行为；Grounded 模式下夹带坐标（`target` 里同时有 `query` 和 `point`）仍按 `TARGET_MODE_MISMATCH` 拒绝。
- **`inspect` 接受顶层 `query` 别名**：模型把查询写成 `{"query":"..."}` 而不是 `{"target":{"query":"..."}}` 时，按 `target` 解析，命名控件查找照常生效。
- **其他工具的报错列出允许字段**：`click` / `action_block` 等有副作用的工具仍严格校验，报错文案从 `Unexpected tool argument. Use only declared fields.` 改为附带该工具声明的字段清单（如 `target, button, count, finish_on_success`），便于模型一次改正。
- 单测 `tools::tests::inspect_ignores_undeclared_fields_while_actions_still_reject_them`。

## v0.7.25 — 2026-12-31

P0 四项落地：语义文本等待（`wait_for` / `wait_gone`）、帧去重、本地表证明谓词、帧泵默认开启 + 忙屏跳过。全部在 `[control]` 下可单开关关闭。

### P0-1 语义文本等待（`wait_text`，默认 true）
- `WaitOn` 新增 `WaitFor(String)` / `WaitGone(String)`，`wait` 工具 `for` 枚举扩到 `wait_for` / `wait_gone` 并新增 `text` 字段（1–80 字符、无控制字符）；`wait {for:"wait_for", text, max_ms}` 在文本出现时立即结束，`wait_gone` 在文本消失时结束，条件不满足时按 `max_ms` 超时返回。
- 判定完全本地、不调模型：活跃窗口标题 / app 名（来自抓帧），macOS 另读焦点纯文本控件的 `AXValue`（`desktop::focused_text_value`，secure field / secure input / 非可信 AX 一律 None）；每次探测抓新帧只读文本，不发送、不入模型请求。无文本证据时按超时返回 `Executed`，不阻塞。
- 开关关闭时 `Owner` 对两个新条件返回明确失败消息。`gate.rs` 摘要文案、`src/models/verify` 单测补齐。

### P0-4 帧去重（`frame_dedup`，默认 true）
- `HttpEpoch` 记录本 epoch 最后一次真正附图的帧指纹（`FrameSignature::digest` + 尺寸 + scene revision）：同指纹的后续帧不再 `attach_image`，改为追加 `[screen unchanged since the previous screenshot; the image above still applies]` 注记，旧图保留在历史中；新帧附图时替换旧图，请求始终只带一张图。
- 仅在保留式 chat 协议（`C::CHAT`：openai-chat / deepseek-chat / anthropic / ollama）启用；stateless 协议（openai-responses / gemini-http）仍每帧上传。同帧复用的帧不计 `images_sent`。`routing.rs` 把 `[control] frame_dedup` 传给 chat 客户端。

### P0-2 本地表证明谓词（`local_proof`，默认 true）
- `OsPredicate` 新增 `ScreenTextContains { text }` 与 `FocusedTextMatches { expected_digest }`；`verify::evaluate` 本地判定：窗口标题 / app / 焦点控件值命中 → `Confirmed`，未命中或无证据 → `Uncertain`（**绝不 `Contradicted`**，避免把正常路径变重试）；两个谓词都只本地使用，不序列化进远端校验请求。
- `work.rs`：`SemanticAction.expected_effect` 中首个引号片段（`"` / `“ ”` / `「 」` / 反引号 / `‘ ’`，2–80 字符）→ `ScreenTextContains`；`Action::Text` 在聚焦值可读时用「先前值 + 键入文本」摘要做 `FocusedTextMatches`，确认则直接 `Verified` 不发远端；不可读或未确认则保持原 `Executed` 路径。`models::text_digest`（xxh3_64）。

### P0-3 帧泵默认开启 + 忙屏跳过（`busy_skip`，默认 true）
- `FrameStream` 默认值 `Off → Auto`：Running 时后台 250ms 采样（`observe_passive`），`settle` / `wait on screen` 的事件唤醒默认生效；`frame_stream = "off"` 仍可回退。
- 忙屏跳过：`Work` 记录上一次「仅像素变化」的外扩 24px 区域与窗口身份（`busy_region/busy_window`，Owner 跨步保存）；`after()` 对非输入动作（move / scroll / wait / inspect）判定：变化区域 ⊂ 已知区域 且窗口 id+title 相同 → 视为噪声，跳过远端校验并记 `frames_skipped_busy`，该步返回 `Executed`；输入动作（click / drag / key / text）永不跳过；focus/title/geometry 变化清除持忙状态。`after()` 同一步骤二次调用复用同一帧（`after_done`）。
- `UsageRecord/UsageSummary.frames_skipped_busy` + TUI usage 行「忙屏跳过」；i18n 新键 `UsageFramesSkippedBusy`（`MsgKey::ALL` 456→457）。

### 测试（全量 `cargo test` 通过，`cargo fmt --check` 干净）
- 新增：`brain::tools::tests::wait_for_and_task_tools_parse_into_their_actions` 扩展 `wait_for/wait_gone` 与非法输入；`control::work::local_proof_tests` 3 项；`control_suite::wait_for_ends_as_soon_as_the_text_appears`、`wait_gone_ends_when_the_text_is_not_on_screen`、`a_quoted_expectation_confirms_from_the_local_window_title`、`a_self_changing_region_lets_a_move_step_skip_verification`；`models_brain_suite::an_unchanged_screen_is_not_attached_again_in_a_chat_epoch`。
- 受影响的旧断言（依赖固定轮询或固定计数）按新默认改配置而非改断言：`sensory_fluidity_suite::slow_warmup_does_not_evict_initial_observation` 与 `verify_settle_suite::an_unchanged_frame_waits_a_second_settle_window` 固定 `frame_stream = false`。

## v0.7.24 — 2026-12-31

控制台打印输入内容：终端控制台把每次被接受的**语音输入**与**文字输入**都直接显示出来，带 `[语音]` / `[文字]` 标记。

### 控制台输出
- **`workdive run` 终端**：`ControlOwner` 在命令被接受时发送 `SessionEvent::Input(Source, 文本)`（语音直达 Brain 的路径也记录），终端收到即打印 `[语音] …` / `[文字] …`；标签跟随界面语言（七语种，ASCII 回退也有）。
- **附着到常驻守护进程的控制台**（`workdive run` 命中已有 daemon 时）：每 250 ms 读取 `IpcRequest::SessionLog`，只打印本次会话新增的条目，历史记录不回放；`IpcHost::session_log()` 新增。
- **TUI 控制台 `1 Live` 视图**：在录制行下新增「近期输入」区块，显示最近 6 条被接受的输入（`HH:MM  文字/语音  原文`，倒序取值后正序展示），数据来自 `DaemonStatus.recent_inputs`（会话日志尾部 6 条，`serde(default)` 兼容旧守护进程）。**需要重启常驻 daemon** 才能看到该字段。
- 会话日志行统一走 `session_log::row()`：控制字符折成空格防断行；TUI 会先经过 `Ui::safe` 转义。

### 数据与事件
- `SessionEvent::Input(crate::session_log::Source, String)`（`Source::Text` / `Source::Voice`）。
- `ControlOwner::record_input(origin, text)`：记录会话日志 + 发出 Input 事件 + 刷新面板；空白文本不发送事件。
- `DaemonStatus.recent_inputs: Vec<session_log::Entry>`（默认空）；`DaemonServer::RECENT_INPUTS = 6`。
- i18n 新键 `LiveInputs`（Recent input / 近期输入 / 最近の入力 / 최근 입력 / Entrada reciente / Entrada recente / Недавний ввод），`MsgKey::ALL` 455 → 456。

### 测试
- `control_suite::typed_and_spoken_commands_are_logged_with_their_source_and_cleared` 增加 Input 事件断言；`instant_commands_use_the_desktop_and_leave_brain_for_other_prompts` 先断言 Input 事件再断言状态。
- `tui_suite::live_view_prints_recent_typed_and_spoken_input`（七言：标题/时间/原文/来源标签）。
- `cli_suite::run_console_prints_typed_and_spoken_input`（headless 管线下 stderr 出现输入行）。
- `session_log::tests::a_console_row_tags_the_source_and_folds_control_characters`。
- 全量 `cargo test` 通过；`cargo fmt --check` 干净。

## v0.7.23 — 2026-12-31

面板里的「重置会话」改为「会话记录」：记录每次文字输入与语音转写（分别标记 `文字` / `语音`），可在会话记录页查看并清除；Android 端同步加入。

### 会话记录数据层（`src/session_log.rs`）
- 新模块 `session_log`：`SessionLog` 记录每条被接受的命令（本地时间 RFC 3339、来源 `text` / `voice`、原文），追加写入 `<配置目录>/session-log.jsonl`，内存与磁盘同步，最多保留 500 条（超出丢弃最旧）。
- `record` 忽略空白文本；`entries()` 升序返回全部；`clear()` 清空内存并截断文件，返回删除条数。单测覆盖 记录/重开/清空/裁剪。

### 控制层与 IPC（`control` / `daemon`）
- `ControlConfig.session_log_path`（`main.rs` 指向 `default_config_dir()/session-log.jsonl`，测试可注入临时路径；`None` 仅内存）。
- `Owner.command()` 在命令被接受后按来源记入会话日志：`CommandOrigin::CommittedSpeech` → `voice`，其余 → `text`；`handle_panel_locally` 时立即刷新面板。
- `ControlHandle::session_log()` / `clear_session_log()`；IPC 新增 `IpcRequest::SessionLog` / `ClearSessionLog` 与 `IpcResponse::SessionLog(Vec<Entry>)` / `SessionLogCleared { removed }`；daemon 的 `panel_action` 处理 `ClearSessionLog` 并刷新面板；`DaemonServer::refresh_panel` 把日志带进 `QuickPanel.session_log`。

### HUD 面板会话记录页（`overlay/panel`）
- 主列表的「重置会话」行改为「会话记录」（有记录时右侧显示条数），点击进入会话记录 sheet；`PanelTarget::SessionLog`、`PanelAction::ClearSessionLog` 新增。
- 记录页：返回按钮在左，**右上角「清除」**按钮在右（`ClearSessionLog`），条目按时间倒序（最新在上），每条显示 `HH:MM 原文` 与来源标记（`文字` 中性色 / `语音` 朱红）。
- 清除后 sheet 保持打开（`chrome.panel_click` 不再因 `ClearSessionLog` 关闭面板），空列表显示「暂无会话记录」。
- 新增 i18n 文案 5 个（`SessionLog`/`SessionLogText`/`SessionLogVoice`/`SessionLogEmpty`/`SessionLogClear`，七语言含 ASCII 回退）；`MsgKey::ALL` 450 → 455。

### TUI（`tui`）
- 设置页 `x` 行由「重置会话」改为「会话记录」：进入 `SystemPage::SessionLog` 显示记录列表（按时间倒序，带 `文字`/`语音` 标记），`r` 重读、`c` 清除（`IpcRequest::ClearSessionLog`）、`Esc` 返回；`IpcResponse::SessionLog` / `SessionLogCleared` 处理。

### Android（`android/`）
- 新增 `model/SessionLogStore.kt`（`files/session-log.jsonl`，`SessionEntry(atMs, voice, text)`，上限 500，`record/entries/clear`）。
- `AgentService.begin()` 在收到指令后记录来源（`voice` 或文字）。
- 设置页新增「会话记录」行（显示条数）→ 新页面 `Page.SESSION_LOG`：标题栏右侧「清除」按钮（确认对话框后清空并刷新），列表按时间倒序显示 `文字`/`语音` 标签、时间与原文，空态提示「暂无会话记录」。
- Android 单测 `SessionLogStoreTest`（记录/重开/清空/裁剪）。

### 测试
- `tests/control_suite.rs::typed_and_spoken_commands_are_logged_with_their_source_and_cleared`
- `tests/hud_overlay_suite.rs::the_panel_lists_the_session_log_and_clears_it_from_the_sheet_header`
- `tests/tui_suite.rs` 更新 `x` 键期望为 `IpcRequest::SessionLog`
- 全量 `cargo test`（55 套件）与 `cargo fmt` 通过；Android `testDebugUnitTest` 通过。

## v0.7.22 — 2026-12-31

移除仓库内的静态站点（`site/` 目录及其配套的 Pages 部署工作流与字体许可条目）。站点内容已不再随仓库维护，仓库只保留源码、文档与构建脚本。

### 删除内容
- 整个 `site/` 目录（69 个跟踪文件，约 9.8 MB）：`index.html`、多语言页面、`notes/` 与对比专题、`assets/` 字体/图片、`llms*.txt`、`robots.txt`、`sitemap.xml`、`styles.css`、`showcase.js` 等。
- `.github/workflows/pages.yml`（Push `site/**` 时构建并部署 GitHub Pages 的工作流）。
- `THIRD_PARTY_LICENSES/OFL-1.1.txt`，以及 `NOTICE` 中「Bundled web fonts (site/assets/fonts)」整节与对应许可指向行（JetBrains Mono / Plus Jakarta Sans / Space Grotesk 随站点一起移除，仓库内已无使用）。

### 版本与测试
- 全仓版本 0.7.21 → 0.7.22（`Cargo.toml`、`Cargo.lock` workdive 段、`Info.plist`、`build.gradle.kts`、`ChatClient.kt` UA、七份 README、`skills/workdive/SKILL.md`）。
- `tests/licensing_suite.rs`、`tests/readme_i18n_suite.rs`、`tests/agent_docs_suite.rs` 均通过；`cargo test` 全量通过。

## v0.7.21 — 2026-12-31

把 WorkDive 作为 agent 的「自身说明层」落成文件：`AGENTS.md` / `PROMPT.md` / `TOOLS.md` 三个根文件 + `skills/` 能力包 + `~/.workdive/workspace/` 按日期时间记录的会话工作区。仓库放模板，首次运行复制到 `~/.workdive/`，加载时叠加到既有系统提示之前。

### 三个说明文件（仓库根，随版本发布）
- `AGENTS.md`：在这个项目里怎么工作——身份、工作方式六条、边界四条、记忆与记录、多线程协作、何时用 skill。
- `PROMPT.md`：角色、任务理解、输出格式（结论先行 / 依据其次 / 下一步最后）、确认与拒绝、语气。不写工具、不写守则。
- `TOOLS.md`：工具清单——brain 工具 22 个（`src/models/brain/tools.rs`）、MCP 六个工具（`src/mcp.rs`）、内部角色（speech/decide/motor/verify）、即时命令与听写；含「工具选择速查」。与 `AGENTS.md`/`PROMPT.md` 分工不重叠。
- `skills/`：`README.md`（目录与 SKILL.md 格式约定）、`manifest.json`（`schema` + 技能索引）、示例 `skills/calculator-input/SKILL.md`（front matter：`name` + `description` 触发条件）。

### 运行时：首次运行种子 + 叠加加载
- 新增 `src/agent.rs`：`seed()` 首次运行把三个模板复制到 `~/.workdive/` 并建 `skills/`、`workspace/`（已存在文件永不覆盖，操作者的修改为准）；`load()` 读操作者副本，缺失/为空回退模板；`skills_at()` 扫 `~/.workdive/skills/*/SKILL.md` 的 front matter 解析成技能卡；`render()` 把 AGENTS→PROMPT 正文 + 技能卡摘要拼成 system prompt 段。
- `MemoryConfig.agent`（`#[serde(skip)]`，不落配置）→ `EpochSnapshot.agent`：HTTP 的 `reference_prefix()` 与实时通道的 `instruction_parts()` 把 agent 文档插在既有参考行之前（叠加，不替换）；会话摘要 / memory / anchored 约束等原有内容原样保留，`agent: None` 时前缀逐字节不变。
- `main.rs::cli_app_config` 启动时 `seed()` + `load()` 后放进 `MemoryConfig.agent`。
- 提示层：`TOOLS.md` 在 prompt 中只发「文件在哪」的指针，工具 schema 照旧随请求下发，不重复灌全文。

### `~/.workdive/workspace/` 日期目录
- 路径 `~/.workdive/workspace/YYYY/MM/DD/HHMM-<短名>/`：`session.jsonl`（对话与动作流水：`user`/`assistant`/`tool`）、`run.md`（可读摘要）、`artifacts/`（产物目录）。同一分钟重名加 `-2`、`-3`。
- `topic_slug`：取用户首句前 12 个字符，空白与非字母数字压成 `-`；空则 `task`。
- `Owner` 在命令校验通过后 `workspace_begin` + `workspace_user`；`TextDelta` 进回复缓冲、`finish_command` 时落 `assistant`；每步动作在 `push_history_step` 记 `tool`/action/disposition；`Workspace::append` 后刷新 `run.md`。
- **一次性即时命令（`clear`、`scroll down`、`next tab` 等）不建 workspace 文件夹**，否则每个按键一个目录。
- `ControlConfig.workspace_root: Option<PathBuf>`：`None` 用 `~/.workdive/workspace`，测试指向临时目录。
- `Workspace::prune(keep)` 保留最新 N 个会话（`MAX_SESSIONS = 200`）。

### 测试
- `src/agent.rs` 单测 7 项：种子只建一次且不覆盖、缺失回退模板、读取操作者副本与技能卡、`session_dir` 本地日期时间与重名不冲突、`topic_slug` 规则、`append` 写 `session.jsonl` 并刷新 `run.md`、`prune` 留最新。
- `tests/agent_docs_suite.rs` 4 项：`TOOLS.md` 覆盖每个 brain 工具名（从 `declarations` 源码解析）、覆盖六个 MCP 工具、模板存在且与编译进去的常量一致、每个 `skills/*/SKILL.md` 有合法 front matter 且 `name` 等于目录名。
- `tests/contracts_suite.rs` 加 `agent_documents_layer_onto_the_reference_prefix_without_replacing_it`；`tests/control_suite.rs` 加 `workspace_records_the_conversation_and_actions_under_a_dated_folder`、`instant_commands_do_not_create_workspace_sessions`。
- 依赖：`Cargo.toml` 加 `chrono 0.4`（`default-features = false`, `features = ["clock","std"]`），用于本地日期时间目录；锁文件新增 `chrono` / `iana-time-zone` / `windows-core 0.59` 等。
- 全量 `cargo test` 通过；`cargo fmt` 通过；版本 0.7.20 → 0.7.21（全仓含七份 README）。

## v0.7.20 — 2026-12-31

五项提速方案 **I4 迭代**：默认下发 `prompt_cache_key`、shell 展开归一化与系统项硬拒绝、macOS 的 `editable` 焦点证据（文本快路径真正生效）、`wait on screen` 忙屏噪声区域不再拖住稳定判定。

### 默认下发 `prompt_cache_key`（`src/models/exchange/bounded.rs`、`src/models/brain/openai_compat.rs`）
- 未配置 `[providers.*.cache]` 时，OpenAI 协议（`openai-compat` / `openai-responses` / 兼容网关）请求自动带上稳定的 `prompt_cache_key`：`wd-` + provider/model/endpoint 的 128 位哈希（routed 时再加 role），35 个 ASCII 字符、不含模型名/host/密钥。连续轮次与重启后的会话落在同一前缀缓存分片，与 Freefall 0.5.0 的 `cache hit 0→42.6%` 同一杠杆。
- 显式配置 `cache.prompt_cache_key = "..."` 照旧优先；显式空串 `""` 表示**关闭**该字段（不写入）。DeepSeek 原生 `deepseek-chat` 协议不加（其上下文缓存自动）。
- 测试 `tests/models_brain_suite.rs::requests_carry_a_stable_generated_prompt_cache_key_unless_cleared`（三种协议默认带 key 且两轮一致、显式值、空串关闭）；`docs/configuration.md` 新增「Prompt cache routing key」小节。

### shell 展开归一化 + 系统项硬拒绝（`src/control/gate.rs`）
- `shell()` 改为 `unfold_shell()` 三个读法（原文 / `$IFS`+续行作空格+去引号去 `^` 去反斜杠 / 续行直接连接）逐一匹配，`r''m -rf`、`rm${IFS}-rf`、`d^el`、`s\hred`、`r\<换行>m` 这类绕过全部仍要求确认；普通文本（`form 1040`、`perform`、`normalize`）不误伤。
- 新增 `system_power()`：`shutdown / poweroff / reboot / halt / logoff / logout / suspend / sleepnow` 作为词出现即要求确认（文本、单击标签、语义动作三处都查），与 `destructive` 同级；`system_power` 也走展开读法（`sh\updown`、`shut\<换行>down`）。单测 `shell_unfold_tests`（展开读法 + 系统项各 2 项）。

### macOS `editable` 焦点证据（`src/desktop/macos.rs`、`protected.rs`）
- `active_window()` 在 Quartz 窗口信息 `editable == None` 时，用 `AXFocusedUIElement` 的 `AXRole`/`AXSubrole` 补上：仅 `AXTextField / AXTextArea / AXComboBox` 且非 `AXSecureTextField` 为 `Some(true)`；AX 不可信、secure input 开启、无焦点元素或其它角色为 `None`（永不把「未知」当「可编辑」）。
- 于是 `CompositeDecider` 已有的文本快路径（`editable == Some(true)` 且单行无控制字符 → 跳过远端风险 decider，本地 destructive/shell 检查仍在）在 macOS 上**真正生效**；`protected::editable_text_role` 单测在 `tests/native_macos_suite.rs`。
- `docs/configuration.md` 补「Text fast path」说明。

### `wait on screen` 噪声区域稳定判定（`src/control/work.rs`）
- `WaitOn::Screen` 的稳定循环改用 `frame_delta()`：像素变化但**焦点/窗口标题/几何/显示器都没变**只算 `Pixels(rect)`；同一片已变区域（外扩 24px）再次变化即视为噪声（时钟、视频、ticker）不再阻塞稳定计数；出现 `Environment` 变化（窗口/焦点/标题/几何）立即清空掩码、恢复严格判定。
- `after()` 的二次 settle 判定不变（仍按全屏 unchanged）。
- 新集成测试 `tests/p1_speed_suite.rs::wait_on_screen_settles_across_a_self_changing_region`（每 40ms 翻转像素的噪声源下 30s 上限等待在 <3s 内返回）；`docs/configuration.md` 补「Screen noise」说明。

## v0.7.19 — 2026-12-31

五项提速方案 **I3 迭代**（收尾）：C-2 语音稳定片段寻址预热（`partial_addressability`，默认 `off`）、D-2 风险预取 key 补上可编辑焦点证据、帧泵类型整理与文档。A v2（帧泵直接供帧）不做：信号版已覆盖收益且不动观察池。

### C-2 稳定语音片段寻址预热（`src/control/owner/dialogue.rs`）
- `Microphone` 新增 `last_partial / partial_repeats / partial_hint`：同一 interim 文本**连续重复**（`partial_repeats >= 1`）且至少 2 个词、6 个字符时，用 `addressability_with_context` 发一次**预判**，结果经 `oneshot` 写入 `PartialHint`。
- Final 到达时若 `check_text` 以 hint 文本为**前缀** → 直接等待该 oneshot 的裁定（`Command`/`Uncertain` 放行，`Ignore` 丢弃），不再调 decider；不匹配则丢弃 hint 照旧走 `check_address`。`SpeechEnded`、直达本地命令（`RememberIntent`/`dictation`）与 stale generation 清空 hint。
- 只影响判定时机，**最终语音仍走原有提交路径**（`record→command→submit→admit`），预判从不触发执行；`partial` 阶段仍不外泄任何动作。
- 配置 `[control] partial_addressability = false`（默认关闭，行为与 0.7.18 一致；开启后单次稳定 interim 只问 decider 一次）：`docs/configuration.md`、`workdive.example.toml` 已补。测试 `tests/control_suite.rs::a_stable_partial_can_precheck_addressability_and_its_verdict_is_reused`（开：稳定 interim 问一次、final 复用；关：仅 final 问一次）。

### D-2 风险预取 key 补全（`src/control/verdict_cache.rs`、`owner.rs`、`admission.rs`）
- `VerdictKey` 增加 `editable: Option<bool>`：流式预取在没有焦点证据的情况下提问（`None`），因此**永远不会**回答一个读到了 `Some(true)`/`Some(false)` 的准入判定；`admission.decide` 用当前 `editable` 查缓存。单测覆盖「无证据的 Allow 对 `Some(true)` 不命中」。
- 仅 `Allow` 可被复用（`take_allow` 消费即删；`Review`/超时/过期一律落回 decider），策略列表、可编辑焦点与强制下限都在查缓存之前执行，缓存只替代可选的 decider 调用。

### 其他
- `PumpView` 的类型提取为 `PumpChannel` 别名（clippy 无新增）。
- 版本 0.7.18 → 0.7.19；全量 `cargo test` 通过，`cargo fmt` 干净；I1–I3 三个迭代完成，`frame_stream` / `partial_addressability` 默认关闭，默认行为与 0.7.16 一致。

## v0.7.18 — 2026-12-31

五项提速方案 **I2 迭代**：A 信号版帧泵（`frame_stream`，默认 `off`）、B 流式 `action_block` 步骤闭合预览（`stream_json`）、C-1/D-2 风险判定预取缓存（`VerdictCache` + 流式预览风险预取）、Responses 适配器补 `take_previews`。继续不动单写者 Owner、16 槽观察池与物理确认三条地基。

### A 信号版帧泵（`src/control/pump.rs`、`owner.rs`、`work.rs`）
- 新增 `FramePump`：由 Owner 在进入 `Running` 时启动、离开时 drop；每 250 ms 用 `observe_passive` 抓一帧（**不占 16 槽池、不递增 `observation_id`**），`FrameGate` 判定变化后仅向 `watch` 通道发一个 `FrameSignal { id, at, heartbeat }`（变化即发；1 s 心跳；HUD 交互 `PumpControl::pause(300 ms)`；动作后 `kick()` 立即采样）。**信号不带帧**，等待方醒来后仍走 `capture()` 取帧 —— 观察池、`observation_id` 与 `apply()` 的 stale 校验零改动。
- `Work::settle()`（视觉校验前的 160 ms settle）：有帧泵时 `kick()` → 等变化信号 → 最多再给 30 ms 绘制宽限 → 提前结束 sleep；无帧泵时仍是原来的固定 160 ms。实测同一场景 `with_sampler=48.6 ms` vs `without=182.6 ms`。
- `WaitOn::Screen`：有帧泵时把每轮 150 ms 的固定 sleep 换成「等下一个变化信号或 150 ms」，命中阈值仍为连续 2 帧相同。截图/验证逻辑不变。
- 配置 `[control] frame_stream = "off" | "auto"`（`FrameStream`），**默认 `off`** —— 现有 55 个测试套件行为与 0.7.17 完全一致；`auto` 由 `tests/p1_speed_suite.rs` 的 `the_frame_sampler_ends_the_settle_wait_when_the_picture_changes` 验证。文档 `docs/configuration.md` 与 `workdive.example.toml` 已补。

### B 流式 `action_block` 闭合步骤预览（`src/models/brain/stream_json.rs`、`chat.rs`、`bounded.rs`）
- 新增 `stream_json::closed_steps(args)`：对仍在增长的参数字符串做增量扫描，找出 `{"steps":[…]}` 中**括号深度已回到起始层**的元素（转义字符串、嵌套对象、尾随空白均正确），任何不完整/畸形输入返回空。单测覆盖截断、字符串内含 `}`、元素间空白、非 steps 对象。
- `chat::Reply` 记录 `reported_steps`（每 call 已报告的步数）；`Codec::take_closed_steps` 流循环里每步闭合即回调 `ctx.note_query_preview`（仅 click/move/scroll 的 query 目标，经完整 `tools::checked` 校验），早于整块到齐 —— 对应 0.6.0「行级派发」的预热侧。
- `bounded.rs` 新增 `preview_call_update` / `preview_step_update`：把已闭合的完整调用/步骤校验成 `Update`，经新增 `Ctx::note_update_preview` 交给 owner（见下）；`QueryPreview::with_update` 承载查询 + 更新两个回调。
- `ResponsesCodec` 补齐 `take_previews`（流式 `function_call_arguments` 闭合即报），此前该适配器没有任何 preview。测试：`models_brain_suite::a_streamed_action_block_previews_each_step_as_it_closes`（12 字节分片，只命中 click 的 `Save` 一次）、`issue19_responses_suite::a_streamed_responses_call_previews_its_query_before_the_stream_completes`。
- 未做：`stream_actions` 开关与 fast 块 step 闭合即执行（需 `BlockRun::append_step` 与 Owner 块调度改造，留 I3 评估）。

### C-1 / D-2 风险判定预取缓存（`src/control/verdict_cache.rs`、`owner.rs`、`admission.rs`）
- 新增 `VerdictCache`：key = `(observation_id, action_digest)`，`digest` 为规范化 `Update` 的 JSON 哈希；`reserve` 占位、`VerdictHandle::complete` 填答案、`take_allow` 只取 **`Allow`**（`Review`/超时/过期一律丢弃并走 decider）；8 s TTL、最多 32 条、`clear()` 在新观察到达 / 会话中断时调用。
- Owner `context()` 的预览回调接入 `risk_preview_hook`：流式预览到可预取的动作（`Key` / `Move` / `Scroll` / query 目标 `Click` / `SemanticAction` —— 点按与文本因依赖新鲜帧/可编辑焦点**不预取**）且 `Standard + review_policy=standard` 时，spawn 一次 `risk_escalation_with_focus(ctx, input, None)` 填入缓存。`admission.decide` 在 decider 之前查 `work.verdicts.take_allow(...)`，命中则 `decider_calls_saved += 1` 并直接 Allow；`floor`、策略列表、焦点证据全部在查缓存之前、不受影响。
- 客户端自带帧的 `Work`（`client_observation` 存在）不持有缓存，避免用 owner 帧的预取回答客户端观察。
- 单测 `verdict_cache::tests::only_an_allow_answer_is_reused_and_a_review_is_dropped`；`p1_speed_suite` 等既有套件全绿。

### 版本与验证
- 0.7.17 → 0.7.18（`Cargo.toml`/`Cargo.lock`/`Info.plist`/Android `versionName` + UA/七份 README/`SKILL.md`/`site/index.html`）。
- 全量 `cargo test` 通过（358 lib + 各集成套件，两个新测试在内）；`cargo fmt` 干净；`frame_stream` 默认 `off`，默认行为与 0.7.17 一致。

## v0.7.17 — 2026-12-31

五项提速方案（`artifacts/speedup-plan-freefall-060-2026-12-31.md`）**I1 迭代**：风险帧复用、本地决策否定语境、即时命令收尾（`open <App>` / `switch to <App>` / `search <site> for`）与配置文档。不动单写者 Owner 与物理确认两条地基，全部可开关回退。

### D-1 风险判定复用同一帧（`src/control/owner/admission.rs`、`src/control/work.rs`）
- `risk_capture` 改为「一次准入判定内证据共享」：`SafetyAdmission::decide` 用一个 `evidence` 槽，首次检查抓帧后，后续检查（`deny_by_policy` 读前台应用 → 可编辑焦点 → 点按视觉上下文 → decider 风险建议）在 `risk_frame_max_age_ms`（默认 100 ms）内**复用该帧**，不再重复抓屏。
- 复用只发生在**同一次判定内部**，且永远不取 `work.last`：策略列表、可编辑焦点与强制下限仍各自抓新帧，decider 仍只看到本次判定实际抓到的画面（`safety_v04_suite` 的像素断言原样通过）。
- `risk_frame_max_age_ms = 0` 退回「每次检查重新抓帧」（v0.7.16 行为）。`[control] risk_frame_max_age_ms`（默认 100）经 `ControlConfig.risk_frame_max_age` 下发到 `Work`。
- `tests/p1_speed_suite.rs` 新增 `risk_evidence_is_captured_once_per_decision_inside_the_window`：同一判定内有策略列表 + 点按视觉上下文两次检查，窗口 5000 ms 时抓屏比窗口 0 ms 少一次。

### C-3 本地 decider 否定语境（`src/models/decider/local.rs`）
- `sensitive()` 先过 `strip_negation`：否定词（`not / never / no / without / don't / do not / no need to / 别 / 不要 / 不用 / 不必 / 不需要 / 没有 / 勿 / 莫 / não` 等）后紧跟的敏感词不再升级为 Review——「don't delete it」「不要删除这个文件」「请勿覆盖」直接 Allow；否定只中和紧随其后的那个词，所以「send no money」「不要点删除」「don't delete and send it」仍会 Review。
- 中文粘连词（`不要删除`）由 `strip_glued` 按「否定前缀 + 词表词」成对剥离，避免把整句误吞。
- 单测 `negation_tests`：9 条 Allow 表 + 6 条 Review 表。

### E-2 即时命令收尾（`src/control/instant.rs`）
- 统一入口改为 `parse_commands(text, window, last_scroll, now, commands)`，按 `[control] instant_commands` 选词集：`extended`（默认，v0.7.17 集合）／`core`（v0.7.16 集合）／`off`（全部交给模型）。`parse_with` 保留为 `extended` 的测试入口。
- **`open <App>`**、**`switch to <App>`** → `SemanticAction{launch_app}`，与模型发起的同一路径（`work.rs` → `native::launch`），仍过 `admit()` 与 `[policy]`；应用名需以大写字母或非拉丁字符开头、≤40 字符、≤3 个词、不含路径/链接/冠词/模式词（`open notes`、`open the window`、`switch to dark`、`open notes.txt` 全部回退模型）。
- **`search <site> for <query>`**（`google` / `github` / `wikipedia` / `youtube`）→ 固定 origin+path 的 `open_url`，只有 query 是用户文本（`form_urlencoded` 编码）；query 含后续动作词（`then` / `and open` …）回退模型。
- 解析无窗口时也无需抓屏；新命令解析后走同一 `submit → admit → execute` 准入链。
- 单测新增 `open_and_switch_to_an_app_name_launch_it_while_tasks_stay_with_the_model`、`instant_command_modes_gate_extended_phrases`；`tests/control_suite.rs` 新增 `extended_instant_app_and_search_phrases_are_admitted_without_the_model`（用 `[policy] denied_actions` 证明命中即时命令且**不进模型**）。
- 测试调整：`paused_session_opens_the_editor_for_typing_and_returns_to_paused` 的样本句改为 `open the notes`（原 `open notes` 现在是合法应用名，会被本地启动而不再到模型）。

### C-4 文档（`docs/configuration.md`、`workdive.example.toml`）
- 写明 `decide` 可直接绑定任意已配置的对话提供方（不需要新适配器名）：路由自动成为 **local 先判、模型仅在本地 `Uncertain` 时兜底** 的 composite，远程风险建议 250 ms 上限且失败收敛到 Confirm。
- 新增 `risk_frame_max_age_ms` 与 `instant_commands` 的说明与示例值；`tests/routing_suite.rs` 新增 `a_chat_provider_bound_as_decide_resolves_to_a_local_first_composite`。

### 版本
- 0.7.16 → 0.7.17（`Cargo.toml`/`Cargo.lock`/`Info.plist`/Android `versionName` 与 UA/七份 README/`SKILL.md`/`site/index.html`）。
- 全量 `cargo test` 通过；`cargo fmt` 干净；未新增 clippy 警告。

## v0.7.16 — 2026-12-31

扩展本地「即时命令」：常见的高频短句在送给模型之前就被识别并直接生成动作，**不走模型**（仍过准入、安全门控与审查）。参考 Freefall 的 `instant` 文法，把原来约 10 条的覆盖面扩到 20+ 条，并统一入口、补上「重复上次滚动」。

### 新增即时命令（`src/control/instant.rs`）
- **缩放**：`zoom in` / `zoom out`（macOS 用 `Cmd`，其它平台 `Ctrl` + `=`/`-`）。
- **按键**：`press <组合键>`，如 `press cmd+t`、`press enter`、`press ctrl+shift+tab`；未知键名不匹配（`press the button` 回退模型）。支持 `cmd++`。
- **输入**：`type <文本>` / `输入 <文本>`，整串字面量直送当前焦点；像任务的句子（`type a reply to Anna`、冠词开头、含连接词）回退模型；显式引号按字面输入。
- **打开**：`open <url>`、`open <裸域名>`（`open example.com` → `https://example.com`）。
- **滚动自然说法**：`scroll down a page`、`half a page`、`a little`、`scroll down 2 pages`。
- **重复上次滚动**：`again` / `a little more` / `another page`（15 秒窗口；`a little more` 为半幅；没有上次滚动则 `again` 回退模型、`another page` 滚一页向下）。
- **浏览器快捷键扩到 9 条**：新增 `new tab` / `新标签页`；全部仅前台窗口是浏览器时生效。
- 统一入口 `parse_with(text, active_window, last_scroll, now) -> Option<Parsed>`：解析结果带 `browser` 标记，浏览器专属快捷键在执行时**再核对一次当前前台窗口仍是浏览器**（`Work::browser_guard`），其它按键（如 `press cmd+t`）不再被误判为浏览器专属。

### 修复「即时命令要先付一次抓屏」的问题
- `command()` 里用统一入口 `parse_with`，`active_window` 取最近一帧的 `active_window`（`self.last`），`next tab`、`reload` 这类浏览器快捷键从「抓帧→识别」变成**零额外抓屏**识别；`Completion::Prompt` 里的 `parse_browser` 只作为无近期帧时的兜底。

### 状态与测试
- `Owner` 新增 `last_scroll: Option<instant::LastScroll>`（`Work` 透传、`record_work` 回写）：任何成功执行的 `Action::Scroll`（即时命令或模型调用）都会记录 `(Instant, delta)`，供 `again` / `a little more` / `another page` 使用；暂停/终止不清空（15 秒窗口由时间本身决定）。
- `src/control/instant.rs` 单测扩到 9 项：原有 5 项 + `zoom_and_press_parse_to_platform_chords`、`type_types_literal_text_and_leaves_tasks_to_the_model`、`open_accepts_urls_and_bare_domains_only`、`again_repeats_the_last_scroll_only_inside_the_window`。
- `tests/control_suite.rs` 新增 2 项集成测试：`extended_instant_commands_run_locally_without_the_model_or_a_capture`（zoom/press/type/裸域名/任务句回退模型）、`again_repeats_the_last_scroll_and_expires_after_fifteen_seconds`。
- 全量 `cargo test` 通过；`cargo fmt`、clippy 无新增；版本 0.7.15 → 0.7.16（全仓含七份 README）。

## v0.7.15 — 2026-12-30

新增 GitHub 镜像仓库 `https://github.com/jimibots/workdive`，并让每次提交同时推送到 Gitee 与 GitHub；GitHub 推送失败不重试，留待网络恢复后统一补推。

### 双远端同步
- 新增 `tools/sync_push.sh`（`push` / `flush` / `watch` / `status`）与 `.githooks/post-commit`（提交后后台触发，恒 `exit 0`，不阻塞提交）。
- 流程：先推 Gitee（`origin`）当前分支，再把 Gitee 新增的每个提交生成一个**树相同、作者/时间/提交说明相同**的镜像提交，接在 GitHub 现有 `main` 之后推送。GitHub 的根提交保持为「仅最新代码」的快照（`8808e87`，对应 Gitee `39a79b6`），**不携带 Gitee 的旧提交历史**。
- GitHub 推送失败时只写 `.git/workdive-sync/pending` 待推标记，**不重试**；由 `tools/sync_push.sh watch` 在网络恢复后统一补推一次。所有推送共用 `.git/workdive-sync.lock`，带 PID 存活校验与无主锁回收。
- 锁释放用 `rmdir` + `/bin/rmdir` 回退：某些沙箱把 PATH 上的 `rmdir` 拦掉会留下空锁目录，导致之后的同步全部被跳过（已修复并验证）。
- 新克隆启用钩子：`git config core.hooksPath .githooks`。
- 版本 0.7.14 → 0.7.15（全仓含七份 README）。

## v0.7.14 — 2026-12-30

许可证与第三方声明整理：补入 SayHand、DeskDive、Skyphone 三个上游项目的许可证文本，`LICENSE-MIT`、`NOTICE` 改署当前项目名。

### 第三方许可证
- 新增 `THIRD_PARTY_LICENSES/sayhand-MIT.txt`（MIT，Copyright (c) 2026 Lenfaa，https://github.com/Lenfaa/SayHand）：借鉴了其物理接管暂停、费用账本与预算、任务命名与 lasting、语义等待、回看、流式预热、点击前核对、本地控制词、语音偏好写回等设计，未打包其源码。
- 新增 `THIRD_PARTY_LICENSES/deskdive-MIT.txt`（MIT，Copyright (c) 2026 DeskDive contributors）：WorkDive 的曾用名（至 v0.4.x），桌面前身。
- 新增 `THIRD_PARTY_LICENSES/skyphone-MIT.txt`（MIT，Copyright (c) skyphone contributors，https://github.com/qybaihe/skyphone）：Android 端由 skyphone Android overlay 应用导入后重做而来。
- `NOTICE`：标题由 `DeskDive` 改为 `WorkDive`，正文两处 “DeskDive uses/selects…” 同步为 WorkDive；新增 “Upstream projects and earlier names” 一节（含三个项目的版权、仓库地址、许可证与贡献说明）；「License texts」末尾列出三份新文本的对应关系，并补上此前遗漏的 `whisper.cpp-MIT.txt` 映射。

### 项目许可证
- `LICENSE-MIT`：`Copyright (c) 2026 DeskDive contributors` → `Copyright (c) 2026 WorkDive contributors`（MIT 正文不变）。
- 新增 `tests/licensing_suite.rs`（3 项）：`THIRD_PARTY_LICENSES/` 下每个 `.txt` 都在 `NOTICE` 中有对应条目、`LICENSE-MIT` 与 `NOTICE` 署名 WorkDive 且不含旧名、SayHand/DeskDive/Skyphone 的 NOTICE 条目与许可证文本（含版权行与仓库地址）齐全。
- 版本 0.7.13 → 0.7.14（全仓含七份 README）。

## v0.7.13 — 2026-12-29

修复 HUD 中文输入法组合时（拼音字母输入阶段）光标停在原处不跟随字母移动的问题，并让方向键可移动光标。

### 原因
- 编辑态渲染把组合预览（`marked`）无条件拼在整段草稿末尾，视觉光标索引也用 `caret`；中文输入法在中间位置开始组合时，光标不会随拼音字母前进。
- macOS 输入法桥 `DDInputView` 把组合文本 `setMarkedText:`/`commitMarkedText`/`insertText:`/`documentText` 都当成“永远追加在末尾”，中间插入时文档与选区错位；`doCommandBySelector:` 不处理方向键，`keyDown:` 也不识别方向键键码，所以上下左右/Home/End 完全不起作用。
- X11 键符号只映射了 Enter/Backspace/Delete/Escape，方向键与 Home/End 被丢弃；Win32 只认左右与 Home/End，没有上下。

### 改动
- HUD 渲染（`src/overlay/native.rs`）：编辑态草稿按插入点重建为 `前缀 + 组合预览 + 后缀`，视觉光标 = `caret + 预览字符数`，每输入一个拼音字母光标就前进；组合态下点击不移动光标。
- 方向键（`UiInput::CaretStep` / `Caret(0)` / `Caret(MAX)`）：有组合预览时先结束组合（保留已输入的已提交草稿），再移动光标并同步给输入法；`set_focus` 重新获得焦点时一并同步插入点。
- macOS `input.m`：`DDInputView` 的 `documentText`、`markedRange`、`selectedRange`、`insertText:`、`commitMarkedText`、`setMarkedText:` 全部以 `insertionPoint` 为准（组合从光标处开始、在该处提交、显式替换在替换处落点）；新增 `DD_INPUT_LEFT/RIGHT/HOME/END` 事件；空闲时 `keyDown:` 直接按 `event.keyCode`（123/124/125/126/115/119）发出移动事件，让会吞键的第三方输入法也无法挡住光标移动；组合态让 IME 优先（方向键翻候选）；IME 透传的选择器 `moveLeft:` 等会先丢弃预览再发移动事件。
- `src/overlay/macos/appkit.rs`：把新事件转成 `CaretStep(±1)` / `Caret(0)` / `Caret(MAX)`。
- X11（`src/overlay/x11.rs`、`src/desktop/x11/keyboard.rs`）：抽 `editor_key(sym)`，映射 `LEFT/RIGHT` 为 `CaretStep±1`、`UP/HOME` 到行首、`DOWN/END` 到行尾；新增键符号常量与单测。
- Win32（`src/overlay/win32.rs`）：`VK_UP` 等同 Home、`VK_DOWN` 等同 End。
- 测试：`overlay::native::tests` 新增 `arrow_keys_move_the_caret_and_end_an_active_composition`、`composition_preview_sits_at_the_caret_not_after_the_draft`（含渲染光标随组合长度右移的断言）；`tests/native_macos_suite.rs` 新增 `arrow_keys_emit_caret_moves_when_idle_and_cancel_the_preview`、`composition_commits_at_the_caret_not_the_end`；`overlay::x11::tests::editor_keys_move_the_caret_and_text_carries_its_character`。全量 `cargo test` 通过。
- 版本 0.7.12 → 0.7.13（全仓含七份 README）。

## v0.7.12 — 2026-12-29

修复桌面端设置窗口「添加/编辑模型」时输入与粘贴的内容消失、无法保存的问题。

### 原因
- 设置窗口只在按 Enter 时提交当前输入框；点另一个字段、点「保存」或点空白处会直接丢掉未提交的文本，所以看起来像「输入后就消失、不能保存」。
- 粘贴路径没有清洗换行与控制字符：从别处复制的多行内容（例如带结尾换行的 API 密钥）带 `\n` 进来会被编辑器的「拒绝控制字符」规则整段丢弃，粘贴后字段仍是空的。
- 校验失败时编辑器被关闭，已输入的内容看不到也无法改；macOS 宿主还漏传了方向键、Tab、Delete 与 Cmd+C。

### 改动
- 设置窗口（`src/overlay/settings.rs`）：点击其他字段、点空白处、点「保存」都会先提交当前输入，再切换/保存；提交被拒时保持输入框打开并保留原文，直到改对为止。
- 新增 `single_line()`：粘贴与提交时把换行/制表符转成空格、其余控制字符过滤掉；API 密钥框粘贴时用 `single_key()` 归一为一份并整格替换（重复粘贴同一密钥不会拼成两遍），模型名/地址/模型 ID 支持正常插入粘贴。密钥留空提交不再报错，保留已存密钥。
- 表单支持 `Tab`/`BackTab` 在名称→地址→模型 ID→密钥之间切换并逐项提交。
- 新增 `copy_text()`：`Cmd+C` 把当前字段文本放进剪贴板，密钥字段永不复制。
- macOS 宿主（`wizard.m`、`overlay/macos/settings.rs`、`overlay/macos/wizard.rs`）：`Cmd+C` 上报新事件；方向键、Home/End、Tab、Delete、Backspace 按 Mac 虚拟键码映射为编辑动作，不再依赖 `event.characters`（控制字符不再误插成乱码）。首次启动向导共用同一套事件与粘贴清洗。
- 测试：`overlay::settings` 新增 5 项（切换字段/保存先提交、多行粘贴、非法密钥保留编辑框并阻止保存、仅非密钥字段可复制、Tab 连续切换字段）；`overlay::wizard` 新增 2 项（复制/粘贴、点击其他字段保留输入）；`overlay::macos::settings` 新增 2 项（事件保留键码、编辑键码映射）。全量 `cargo test` 全部通过。
- 版本 0.7.11 → 0.7.12（全仓含七份 README）。

## v0.7.11 — 2026-12-29

桌面端两处体验修正：设置里去掉「伴侣停靠位」（固定右上角），HUD 文字输入支持鼠标点击定位插入点。

### 伴侣固定右上角
- HUD 面板的设置列表不再有「伴侣停靠位」一项，也不再弹出位置选择；伴侣始终停靠在主屏右上角（`HudAnchor::default()` 即 `TopRight`）。
- 终端界面（`workdive ui`）的系统偏好列表同步去掉「停靠位」项与 `a` 快捷键。
- `PanelTarget::Anchor` / `SetHudAnchor` 动作仍在协议里（旧配置与会话记录仍能解析），只是界面不再暴露；面板高度因此少一行。

### HUD 输入支持点击定位插入点
- 编辑态下用鼠标点命令胶囊里的文字，插入点就会落到最近的字形边界（按与渲染同一套 `cosmic-text` 排版计算出的字符起点 x，长文本按当前滚动偏移换算），光标立即画在新位置。
- 键入、退格、Delete、左右方向键（Win32 含 Shift 加 5 个字符跳）都在插入点处生效，不再只能追加/从末尾删除；Enter 提交、Esc 取消不变。
- 长文本会随插入点水平滚动，只绘制可见区间并保证字形与全文字坐标对齐。
- macOS：`input.m` 的 `DDInputView` 维护 UTF-16 插入点，`insertText:` 落在插入点、`deleteBackward:`/`deleteForward:` 分别删前后字符、`setMarkedText:` 从插入点开始拼字、`selectedRange` 如实上报；新增 `dd_input_view_set_insertion` / `dd_input_view_take_insertion` 与 Rust 的 `Surfaces::sync_edit_caret` 双向同步，IME 自己移动插入点时以 `UiInput::Select` 回传。
- X11 增加 `Delete` 键；Win32 增加 `WM_KEYDOWN` 的 Backspace/Delete/Left/Right/Home/End 处理。
- 测试：`overlay::native::tests` 新增 `typing_lands_at_the_clicked_insertion_point`、`a_click_inside_the_field_places_the_caret_on_the_glyph_boundary`、`utf16_offsets_from_the_input_method_map_back_to_characters`；面板测试改为 `the_panel_no_longer_offers_a_companion_position_picker`。
- 版本 0.7.10 → 0.7.11（全仓含七份 README）。

## v0.7.10 — 2026-12-29

修复设置页保存 API 密钥时误报「API 密钥不能包含空白或控制字符（最长 512）」：重复粘贴两行相同密钥时自动归一为一份，真正的空格/换行给出具体原因。

### 原因
- 用户在密钥输入框粘贴了两行同样的密钥（同一条密钥出现两次）。单行输入框把换行转成空格，于是得到「密钥 密钥」共 173 个字符且含空格；`ModelConfigStore.valid` 只返回布尔值，设置页统一提示成「不能包含空白或控制字符（最长 512）」，看不出是哪一项不对。
- 该密钥本身合法（86 字符、无空白/控制字符）；用同一地址、模型、密钥实测网关返回 HTTP 200（对话与流式 + 工具调用均正常），在真机 Android 0.7.9 上填入单行密钥也能保存并「测试连接」成功。

### 改动
- Android `ModelConfigStore`：新增 `singleKey()`（把仅由同一 token 重复拼成的粘贴文本归一为一份，如 `k k` / `k\nk` 都得到 `k`）；新增 `keyProblem()` 返回具体原因——接口地址无效 / 请输入模型 ID / 模型 ID 过长 / 请输入 API 密钥 / API 密钥过长 / 不能包含换行或控制字符，请只保留一行 / 不能包含空格（可能粘贴了多行内容，只保留一行即可）。`valid()` 改为 `keyProblem() == null`。
- Android `SettingsPage`：保存前用 `singleKey()` 归一；保存与「测试连接」都按 `keyProblem()` 给出精确错误（分别落到接口地址 / 模型 ID / 密钥字段），不再统一报「空白或控制字符」。
- 桌面端同步：图形设置窗口（`overlay/settings.rs`）与终端/向导表单（`tui/models.rs`）的密钥输入都经 `single_key()` 归一；`EnvFileStore` 拒绝含空格的密钥（单 token）。
- 测试：Android `ModelConfigTest.pastedKeyTwiceBecomesOneKeyAndWhitespaceGetsARealReason`；Rust `overlay::settings::tests.pasted_key_twice_collapses_to_one_key`；全量 `cargo test` 55 个套件全绿，Android `testDebugUnitTest` 53 项通过。
- 版本 0.7.9 → 0.7.10（全仓含七份 README）。

## v0.7.9 — 2026-12-29

设置界面显示当前版本号：macOS / Linux / Windows 的图形设置窗口与终端界面、Android 应用设置页都能一眼看到版本。

### 桌面设置界面
- 图形设置窗口（`src/overlay/settings.rs`，macOS AppKit 宿主显示；Linux / Windows 共用同一渲染模型）：页脚右侧显示本地化的「版本 x.y.z」（取自编译时的 `CARGO_PKG_VERSION`），有保存/下载提示时版本仍固定在右边缘、提示文字让出位置；渲染结果的 `labels` 也附带该文本，便于无障碍与测试读取。
- 终端界面（`tui`）的「系统 → 设置」页最后一行同样显示「版本 x.y.z」。
- 新增 i18n 文案键 `SettingsVersion`（7 种语言，「版本 {version}」），i18n 键总数 449 → 450。

### Android 设置
- `ui/SettingsPage.kt` 的设置首页新增「关于」分组，显示「版本 0.7.9」（读取 `BuildConfig.VERSION_NAME`，随打包版本号变化）。

### 测试与版本
- 新增 `overlay::settings::tests::footer_shows_the_build_version_in_every_locale`（7 种语言都能渲染出含版本号的页脚标签）、`tui_suite::settings_page_shows_the_build_version`。
- 全量 `cargo test`、`cargo fmt --check`、Android `testDebugUnitTest` 通过；版本号 0.7.8 → 0.7.9 全仓同步（含七份 README）。

## v0.7.8 — 2026-12-29

本次发布两部分改动：一是把提交到 Gitee 的代码与 macOS/Android 安装包统一改为默认使用 **DeepSeek 官方 API**（`https://api.deepseek.com` · `deepseek-chat`）、**API 密钥为空**（仓库与安装包不内置任何密钥，由用户用自己的 `DEEPSEEK_API_KEY` 或应用内设置的密钥）；二是 README 改为七种语言同步维护并加测试防漂移。

### 默认模型：DeepSeek 官方 API、空密钥
#### 桌面端（Rust / macOS）
- 新增出厂默认配置 `AppConfig::builtin_default()`：`[providers.deepseek]` 为 `kind = "deepseek-chat"`、`endpoint = "https://api.deepseek.com"`、`model = "deepseek-chat"`、`api_key_env = "DEEPSEEK_API_KEY"`，`routing.brain = "deepseek"`；不写任何字面量密钥。无 `workdive.toml` 时的 CLI（`run` / `doctor` / `provider list` / `config show` 等）、守护进程面板与设置窗口都从它起步；首次写入配置文件（`save_model_edit` / 设置补丁）在文件不存在时也以它为初始内容。
- 移除旧的按环境变量自动选择的 `RoutingConfig::interactive`（原来无配置时在 DeepSeek 与 Gemini Live 间自选）；CLI `run`/`doctor` 帮助与「No brain selected」提示文案同步。
- 首次向导（终端与图形共用）默认选中 **DeepSeek** 并预填官方地址、`deepseek-chat` 与 `DEEPSEEK_API_KEY` 引用；DeepSeek 官方预设允许**密钥留空**保存（后续用 `DEEPSEEK_API_KEY` 或 `workdive credential set` 补上），其他预设仍需密钥。无密钥运行时明确报 `DEEPSEEK_API_KEY` 缺失。
- 新增测试：`config::persist::missing_file_defaults_to_deepseek_official_without_an_embedded_key`（缺失文件时写入的默认 provider 无内置密钥）、`overlay::wizard::deepseek_official_is_the_default_preset_and_saves_with_an_empty_key`（向导默认项、预填值、空密钥保存）。

#### Android
- `android/app/build.gradle.kts` 内置默认改为 `DEFAULT_MODEL_ENDPOINT = https://api.deepseek.com/chat/completions`、`DEFAULT_MODEL_ID = deepseek-chat`、`DEFAULT_MODEL_API_KEY = ""`；`secretField` 对空值回退到内置默认，且本机 `android/secrets.properties` 已清空（保留为 gitignore 的可选覆盖）。
- 设置页「模型配置」文案与占位符改为 DeepSeek 官方接口/模型；执行时若密钥为空，首页直接提示「模型 API 密钥为空：请到『设置 → 模型配置』填写 DeepSeek API 密钥」，不再发出无鉴权请求。
- `ModelConfigTest` 改为断言默认即 DeepSeek 官方接口、`deepseek-chat`、密钥为空且 `valid` 为 false。

#### 文档
- 中/英/日/韩/西/葡/俄七份 README、`android/README.md`、`docs/configuration.md`、`docs/cli-and-tui.md`、`docs/system-design.zh-CN.md` 的默认模型说明同步为 DeepSeek 官方 + 空密钥；仓库源码与文档中不再包含旧网关地址与旧模型 ID。

### 测试与版本
- 全量 `cargo test` 通过、`cargo fmt --check` 干净；Android `testDebugUnitTest` 25 项通过。版本号 0.7.8 保持（含前一条多语言 README 改动）。


### 七种语言 README 同步
README 改为七种语言同步维护：修好简体中文，补齐日/韩/西/葡/俄五份过时的 v0.4.1 快照，并加一条测试守住以后不再漂移。

#### 简体中文 README 补齐
- `README.zh-CN.md` 补回缺失的 `# WorkDive` 标题、头部第二张架构图与说明、任务执行时间表的 C 行标注（与英文版逐段对齐）。

#### 五份翻译重写为 v0.7.8 现状
- `docs/i18n/README.ja.md`、`README.ko.md`、`README.es.md`、`README.pt-BR.md`、`README.ru.md` 从 151~158 行的 v0.4.1 快照扩到与 `README.md` 同结构（14 个章节、10 张图、10 个代码块），内容覆盖：Android 端、任务执行时间实测、界面截图、四平台实测、安全与数据边界、配置与目录结构、入口与安全门控、提供商/角色路由、仓库结构。
- 相对路径全部改为 `../../`（资源、文档、Android README），语言切换栏与版本徽章同步到 v0.7.8；表格与代码块中的英文命令/字段保持原样。
- 同步修正各语言中残留的旧数字与旧表述（19 命令、~10–14 MB、v0.4.1 徽章等）。

#### 防漂移检查
- 新增 `tests/readme_i18n_suite.rs`（4 项）：六份译文的标题数、图片数、代码块数与英文版一致；各版本引用一致；内部文档链接带正确前缀且目标存在；语言切换栏七种语言互相可达。

### 测试与版本
- `cargo test --test readme_i18n_suite` 4 passed；全量 `cargo test` 通过；`cargo fmt` 通过。版本号 0.7.7 → 0.7.8。

## v0.7.7 — 2026-12-28

屏幕标注从 4 种基础图元扩成可画复杂物体的一套：椭圆、直线、平滑曲线、半透明填充，颜色增至 13 种，单次上限放宽到 64 个图形。

### 新图元
- **`ellipse`**：`center` + `radius_x_px` / `radius_y_px` + 可选 `rotation_deg`（顺时针度数），用于花瓣、脸、椭圆车轮等；`fill` 为半透明同色填充。
- **`line`**：`from` → `to` 直线，`width_px` 可调线宽（0<w≤64）。
- **`curve`**：2–64 个点的 Catmull-Rom 样条（3 点以上自动平滑成曲线；2 点为直线段），`closed` 闭合、`fill` 半透明填充——用于花瓣、叶、衣服轮廓、头发等有机形状。单点或超过 64 点会被拒绝。
- **`fill`**：`circle`/`ellipse`/`box`/`curve` 均可填充（同色 28% 透明度），描边仍保留深色阴影 + 彩色笔。
- **颜色扩到 13 种**：新增 `pink`、`brown`、`white`、`black`、`grey`（`gray` 同义）、`cyan`。

### 上限
- `annotate` 与 `SceneDelta` 的单次图形数 16 → **64**；单条 `curve` 最多 64 点。校验错误带索引路径（`shapes[i].ellipse.radius_x_px` 等）。

### 对接
- `OverlayShape` / `Action` 新增 `Ellipse`、`Line`、`Curve(Curve)` 变体与 `fill`；`render.rs` 新增 `ellipse_path`（旋转椭圆）、`curve_path`（Catmull-Rom → 三次贝塞尔）、`draw_annotation`（填充 + 描边 + 线宽）。
- 工具 schema（`tools.rs`：`annotate` 集合 + 单工具 `ellipse`/`line`/`curve`）、`history::guide_tool`、`mcp.rs` 的 `overlay_annotate`/action schema 同步。
- 测试：`annotate_parses_ellipse_line_curve_and_fill`（解析 + 非法路径报错）、`overlay_rasterizes_ellipse_curve_line_and_fill`（填充椭圆、绿色曲线、蓝色直线像素）、`annotate_requires_one_to_sixty_four_shapes`；适配上限的旧测试（contracts / routing / models_brain）。全量 `cargo test` 通过。

## v0.7.6 — 2026-12-28

屏幕标注 `annotate`（及 `circle`/`box`/`arrow`/`label` 单工具、`overlay_annotate` MCP）支持可选颜色。

### 标注颜色
- `OverlayShape` 四个变体新增可选 `color`（`ink`（默认墨白）/`red`/`orange`/`yellow`/`green`/`blue`/`purple`，serde 输出用 `skip_serializing_if` 省略默认值，旧 JSON 兼容）；`Action` 的 Circle/Box/Arrow/Label 同步新增可选 `color` 透传到场景。
- 渲染（`src/overlay/render.rs`）：新增 `ShapeColor → Color` 映射与 `outline_colored`，描边仍是深色阴影 + 1.5px 彩色笔；`Label` 边框与文字同色。`wrapped` 增加可指定文字颜色的 `wrapped_colored`。
- 工具 schema（`tools.rs`）与 MCP（`src/mcp.rs`）补 `color` 字段与枚举说明；`shape_color()` 校验颜色名（`white` 视为 `ink`），非法值报 `shapes[i].<shape>.color` 路径错误。
- 测试：`annotate_shapes_accept_an_optional_colour`（chat 工具与单形状工具解析、非法颜色报错）、`overlay_rasterizes_an_explicit_shape_colour`（红色 arrow 的描边像素为红、暗影仍存在）。
- 文档同步：README / README.zh-CN / docs/cli-and-tui.md / docs/system-design.zh-CN.md 的 `overlay_annotate` 行补 `color` 说明。版本号 0.7.5 → 0.7.6。

## v0.7.5 — 2026-12-28

README 补任务执行时间实测结果与 macOS / Android 交互界面截图。

### 任务执行时间实测（`tests/task_time_suite.rs`）
- 以「计算器输入 `123+456=` 并回车」（9 次输入）为任务，在真实控制引擎上注入本机 bench 测得的延迟（截图 120 ms、模型单轮 800 ms、云端校验 2500 ms、按键注入 12 ms），对比三种驱动方式：逐步每动作一次往返 **11.0 s**（9 次往返、17 次截图）；guarded 块 9 次点按 **28.3 s**（每步截图 + 校验）；fast 块整串输入 + 回车 **1.25 s**（1 次往返、2 次截图，约 8.8× 提速）；fast 块 9 个按键步骤 **1.35 s**。
- 同步写入 `README.md` 的 "Task execution time" 与 `README.zh-CN.md` 的 "任务执行时间实测"（含目录锚点）。

### 交互界面截图
- `assets/workdive-hud-macos.png`：用应用真实 HUD 渲染器（tiny-skia + 内置字体，2x）导出的就绪、聆听中、运行中、已暂停胶囊与本地 Confirm 卡片。
- `assets/workdive-ui-android.png`：真机（vivo V2548A）四步首页——就绪、聆听中、正在执行、结果回显。
- 中英文 README 新增 "Screenshots" / "界面截图" 小节引用两张图。版本号 0.7.4 → 0.7.5。

## v0.7.4 — 2026-12-28

`action_block` 按步骤构成自动分流：**fast 块**（只有 `type_text` / `press_key` / `wait`）跳过中间截图与视觉校验，只在最后一步后取一帧；**guarded 块**（含 `click` / `move` / `scroll`）保持原来逐步截图、校验与进度采样。

### fast / guarded 分流（`src/control/block.rs`、`owner.rs`）
- `ActionBlock::is_fast()`：块内没有指向屏幕坐标或移动指针的步骤即为 fast；`BlockRun` 记录该块是否为 fast、是否为最后一步。
- fast 块的中间步骤（`Executed`）不再调用 `work.after()`（无截图、无 settle 等待）、不做视觉校验、不产生进度采样；最后一步走正常路径，取一帧作为下一轮模型的当前屏幕，结果仍是一枚 `BlockOutcome::Completed { completed_steps }`。
- guarded 块一步不变：每步前/后截图、验证器评估、`ProgressGuard` 采样照旧。
- 焦点证据复用（`admission.rs`）：fast 块首个 `type_text` 步骤照旧读屏确认可编辑焦点（`focus_editable`），后续 `type_text` 步骤复用同一证据不再截屏；遇到 `press_key` 会清空该证据（按键可能把焦点移到别的输入框），`Review`/块结束/会话中断时清空。
- 实测（`tests/block_suite.rs`）：3 个 `type_text` 的 fast 块截图 2 次（进入证据 1 + 收尾 1）、校验 0 次；同样两步的 guarded 块校验 2 次、截图 5 次。

### 测试
- `tests/block_suite.rs` 新增 `fast_block_captures_once_after_the_final_step`、`guarded_block_keeps_per_step_captures_and_verification`；把依赖“每步都截图/校验”的无效动作守卫测试（`three_ineffective_actions_pause_even_across_blocks`、`final_ineffective_block_step_reports_paused_instead_of_completed`、`abort_counts_input_that_landed_even_if_capture_failed`、`brain_can_cancel_block_using_starting_observation_after_step_one`）与 `tests/q3_replay_suite.rs` 的阶段 5 改用含点按步骤的 guarded 块。
- 另：`Cargo.lock` 的 `tokio-util` 锁回 0.7.20（0.7.3 误锁 0.7.30 导致本机离线构建失败，本地缓存只有 0.7.20）。
- 全量 `cargo test` 通过；`cargo fmt` 通过；clippy 无新增。版本号 0.7.3 → 0.7.4。

## v0.7.3 — 2026-12-28

Android 端同步桌面端 SayHand 借鉴的 5 项改造（接管暂停、费用账本、task/lasting 与语义等待、look_back、流式预热）。

### 1. 用户操作时暂停（接管暂停）
- 新增 `agent/TurnControl.kt`（`AgentGate`、`TurnControl.phase`、`TakeoverPolicy`）与 `agent/OperatorSignals.kt`：Agent 运行中用户触摸/点击/滚动（无障碍 `TYPE_VIEW_CLICKED`/`LONG_CLICKED`/`SCROLLED`）、按硬件键（`onKeyEvent` 观察不拦截，`canRequestFilterKeyEvents` + `FLAG_REQUEST_FILTER_KEY_EVENTS`）、关闭屏幕、或切回 WorkDive 主界面时，在当前一步的检查点暂停本轮（不在工具调用中途打断）；`TurnControl.pause/resume` 与「继续 / 停止」双按钮（首页 + 通知栏 `ACTION_RESUME`）恢复从当前轮继续。Agent 自己派发手势后的 900 ms 窗口内的触摸/点击不计为用户操作（`agentGesture`）。设置页新增「用户操作时暂停」开关（`takeover_pauses`，默认开；关屏始终暂停）。
- `AgentSession` 新增 `paused/pauseReason/task/taskLasting/streamText` 字段及 `prepare/paused/resumed/stream/setTask` 方法；`HomeState` 新增 `Step.PAUSED`。

### 2. 费用账本
- 新增 `model/Pricing.kt`（`TokenUsage`、`Tariff`、DeepSeek 工作日 01–04 / 06–10 UTC 双倍计价 `deepSeekPeak`、未知模型按最贵已公布资费估价 `worstCaseMicroUsd`、`quoteOrWorstCase`）与 `model/CostLedger.kt`（`files/ledger/costs.jsonl` 逐条落盘，日/累计限额按账本计算，跨重启不归零，`blockReason` 在每次模型请求前 fail-closed 检查）。
- `ChatClient` 解析非流式/流式 `usage`（`prompt_tokens`/`completion_tokens`/`cached_tokens`）；`PhoneAgent` 每次 `chat` 记入账本，达到 `max_daily_micro_usd`/`max_total_micro_usd`（`workdive_prefs`，美元输入×1e6）后停止并返回原因。设置页新增「费用账本」行：今日/累计花费、调用数、未知模型数、设置上限、清空账本。

### 3. task 命名 / lasting 与语义等待
- `PhoneAgent` 工具集 7 → 10 个：新增 `task {name, lasting}`（首页显示「任务：…」，`lasting` 保留到用户停止；`finish/fail` 保留 lasting、`idle` 清空）、`wait {for: screen|step|user, max_ms}`（`screen` 等连续两帧不变；`step`/`user` 等 `TurnControl` wake——用户触摸/按键/切回，`user` 还会在 `wait` 期间用 `listenForWait()` 监听一句新语音）、`look_back {seconds_ago}`。
- 语义等待的纯逻辑在 `agent/WaitGate.kt`（`ScreenStable` 两次不变、`nextSleep`、`clampMaxMs` 默认 8000/上限 1 小时、`woke`）；`task/wait/look_back` 不进入重复批次守卫（`PASSIVE_TOOLS`），`wait` 在 `actionSignature` 有独立签名。
- `VoiceInput.listen` 加 `Mutex` 串行麦克风，避免 `wait for user` 监听与流程冲突。

### 4. look_back 近期帧历史
- 新增 `agent/FrameHistory.kt`：`RecentRing`（60 秒窗口、最多 64 帧，按时间戳取最接近的一帧，读时清理过期帧）与 `FrameHistory`（下采样到长边 ≤512 的 ARGB 副本，淘汰即 recycle）。
- `PhoneAgent` 每次交给模型的画面（开场/每批新截图）都进入历史；`look_back` 的工具结果之后追加「这是约 N 秒前的画面，仅用于对比」附图，**不替换当前屏幕**；无历史时返回 `no_history` 让模型看当前屏幕。

### 5. 流式响应与流式参数预热
- `ChatClient.chat` 新增 `stream/onDelta/onPreview`：SSE 解析（`data:` 行、`[DONE]`、增量 `content` 实时回调、`tool_calls` 按 index 累积、`usage` chunk），`stream_options.include_usage=true`；网关忽略 `stream` 返回 JSON 或流失败时回退非流式；`ChatReply` 增加 `usage`/`streamed`。
- **流式预热**：某个工具调用的 `arguments` 首次成为完整 JSON 对象时回调一次 `onPreview`（`previewed` 去重），`PhoneAgent.warmFetch` 在后台线程预抓一帧缓存；随后 `guardTargetDrift` 在 tap/long_press 前若命中间隔与坐标相同的窗口帧（`WaitGate.previewKey`）就直接用它做像素漂移核对，省一次抓帧。**只预热、不执行、不产生事件**。
- 流式文本经 `AgentSession.streamText` 实时显示在首页。

### 测试与版本
- 新增 `AndroidPortTest`（10 项：DeepSeek 分时双倍与边界、最贵估价、账本跨重启与日/总上限、屏幕稳定两次、等待上限与休眠、近期帧环与最接近帧、接管暂停判定、金额格式化）与 `StreamingToolsTest`（5 项：SSE 文本/tool_calls/usage/单次 preview、忽略 stream 回退、10 个工具声明、task+wait 无无障碍运行且 lasting 保留、look_back 无历史报错）。
- Android `testDebugUnitTest` 52 passed / 0 failed（11 个测试类），`compileDebugKotlin` 通过。版本号 0.7.2 → 0.7.3。

## v0.7.2 — 2026-12-28

界面操作里的确定性序列一次提交、连续执行（不再每步一次模型往返）。

### 动作块（ActionBlock）默认开启、上限放宽到 16 步
- `action_block_enabled` 默认改为 `true`，`ActionBlock::MAX_STEPS` 由 3 放宽到 16；工具 schema、校验文案（`Expected 1 to 16 steps`）、示例配置 `workdive.example.toml` 与 `docs/configuration.md` 同步。
- 模型可在一轮里用 `action_block` 提交 1~16 步（如计算器算式、整行表单、连续快捷键），每步仍逐步通过准入/审核，`StepConfirm` 仍会拦住并在确认后停止后续步骤；某步失败会中止剩余步骤。未依赖的步骤仍由 `click`/`scroll` 单独提议，避免坐标漂移。

### 提示词引导（桌面 + Android）
- 桌面 `tools.rs`：`action_block` 描述改为「1~16 步一轮执行，`type_text` 一项传入整串（算式/整行），不要逐字符拆项」，`text` 工具补「一次给完整字符串」。
- Android `PhoneAgent.kt`：系统提示改为「确定的连续操作一次给全；整串用一次 `input_text`，连续 `press_key` 可在同一轮并行发多个 tool call；需看新截图时再单发」；`input_text` 工具描述同步；批内 `input_text`/`press_key` 的停顿由 450 ms 降到 120 ms（点按类保持 450 ms）。

### 测试与版本
- 更新 `tests/block_suite.rs`（步数上界用 `MAX_STEPS`、16 步块可通过）、`tests/contracts_suite.rs`（默认开、块大小 [0,1,3,16,17]）、`src/models/brain/tools.rs` 单测（17 步拒绝）。
- 全量 `cargo test` 通过；Android `testDebugUnitTest` 37 passed / 0 failed。版本号 0.7.1 → 0.7.2。

## v0.7.1 — 2026-12-28

SayHand 借鉴清单的剩余项全部落地（在 v0.7.0 的接管默认开启与费用账本之后）。

### 任务命名 / lasting / 等待语义
- **`task` 工具**：`{"name":"整理下载目录","lasting":true}` 命名当前任务（显示在 HUD 顶端与 `ControlStatus.task_name`），空名清除；普通任务随回合结束清除，`lasting` 的保留到用户结束或会话终止。`HudContext.task` 与 `native.rs` 的 pill 文本兜底展示。
- **`wait for screen|step|user`**：`wait` 支持 `for` 与可选 `max_ms`（默认 8000、上限 1 小时）。`screen` 等连续两帧不变（`FrameGate::compare_roi == Unchanged`）或超时；`step`/`user` 在操作者下一次物理输入或新指令时立刻返回（Owner 的 `tokio::sync::Notify` wake，`command()` 与物理 `input()` 触发），仍受取消令牌与截止时间保护。数值 `wait(ms)` 行为不变。

### 回看历史帧（`look_back`）
- `look_back {seconds_ago: 0..60}` 从 Owner 的 60 秒 / 64 帧内存环里取最接近该时刻的画面，作为对比图附在对应的工具结果上（`BrainInput::Recall`），**不替换当前场景**——基于旧帧坐标的动作仍按过期观察被拒绝，必须重新 `inspect`。`bounded.rs` / `interactive.rs` / `aggregate.rs` 三条模型通路各自适配；`Recall` 在新 generation 清空。

### 流式工具调用的增量预热
- OpenAI 兼容 / DeepSeek 的 chat 流每收到一个分片就检查工具调用的 `arguments` 是否已是完整 JSON（`Reply::previewed` 去重）。新参数经 `Codec::take_previews` 交给 `bounded.rs`，仅在流未完成时把其中的 `query` 目标送进 `Ctx::note_query_preview`；`Owner::context` 挂的 `QueryPreview` 回调只在 `next_locate` 槽为空时写入，服务于既有的下一步定位预取。**只预热、不执行、不产生事件**，整批仍走全部准入门控。

### 测试与版本
- 新增：`task_tool_names_the_task_and_a_lasting_task_outlives_its_turn`、`wait_on_user_returns_when_the_operator_moves_the_pointer`、`wait_on_screen_returns_once_the_picture_is_stable`、`look_back_finds_a_recent_frame_and_refuses_when_history_is_empty`、`wait_for_and_task_tools_parse_into_their_actions`、`only_complete_query_targets_preview`，以及价格/限额 5 项（分时计价、最贵估价、日/总上限）。
- 全量 `cargo test`：1264 passed / 0 failed；`cargo fmt` 通过；新代码无 clippy 警告。版本号 0.7.0 → 0.7.1。

## v0.7.0 — 2026-12-28

物理输入接管默认开启；费用账本细账（分时计价、未知模型按最贵估价、跨会话日/总额上限）；任务命名与等待语义。

### 流式工具调用的增量预热（`ToolPreview` 的替代实现）
- **参数一闭合就预热**：OpenAI 兼容 / DeepSeek 的 chat 流在 `absorb` 每收到一个分片后，检查每个工具调用的 `arguments` 是否已经成为完整 JSON 对象（`Reply::previewed` 记录已报告过的下标，避免重复）。新参数通过 `Codec::take_previews` 暴露，`bounded.rs` 只在**流尚未完成时**把其中的 `query` 目标交给 `Ctx::note_query_preview`。
- **只预热、不执行**：`Owner::context` 给每次调用挂一个 `QueryPreview` 回调，写入共享的 `next_locate` 槽（仅在槽为空时）。这是流式预览唯一的消费方：`Locate` 预取在下一步验证期间照常发生，因此**不改变任何准入门控、不产生提前动作、不产生额外事件**；整批仍要经过完整的 `batch()` 校验，被拒绝时什么也没发生。
- 与 SayHand 的差异：SayHand 会边收边执行整条 `act` 列表；这里只预热定位（等价于"坐标一到就先移动鼠标"之前的定位阶段），因为 WorkDive 的安全模型要求每个动作都过本地门控。
- 测试：`models::exchange::bounded::preview_tests::only_complete_query_targets_preview`（完整 query 才预热、坐标与半截 JSON 不预热、非指针工具忽略）。`quote_micro_usd` 保持确定性基准价（分时加价只在记账时按时间点应用），否则按 UTC 时段波动的报价会改变既有预算测试的结果。

### 回看历史帧（`look_back`）
- **`look_back` 工具**：`{"seconds_ago": 0..60}` 取最近一段记忆里最接近该时刻的画面（Owner 内置 60 秒、最多 64 帧的内存环形缓存，不改磁盘）。该帧只作为对比附在对应的 `ToolResult` 上（`BrainInput::Recall`），**绝不替换当前场景**：基于旧帧坐标的指针动作仍按过期观察被拒绝，必须重新 `inspect` 当前屏幕。
- 三条适配：`bounded.rs`（HTTP 聊天）把 Recall 图附在该次工具结果之后，`interactive.rs`（实时/Responses）在工具答案后补发一帧，`aggregate.rs` 网关编码 `recall` 并计入图片用量；`Recall` 明确清空于新 generation，避免跨回合泄漏。
- 无历史时返回 `Failed("No frame that old is still in memory; inspect the current screen.")`。

### 任务命名 / lasting / 等待语义（借 SayHand 的 `task` 与 `wait for screen|step|user`）
- **任务命名工具 `task`**：`{"name":"整理下载目录","lasting":true}` 给当前任务起名（显示在 HUD 顶端与 `ControlStatus.task_name`），`name` 留空取消；`lasting` 让任务在回合结束后继续存在，直到用户结束（普通任务随回合结束清除）。终止会话时同时清空。
- **语义等待 `wait` 扩展**：`wait` 支持 `for: "screen" | "step" | "user"` 与可选 `max_ms`（默认 8000，上限 1 小时）。`screen` 等画面连续两帧一致（稳定）或超时；`step`/`user` 在操作者下一次物理输入或新语音/文字指令时立刻返回，或超时。数值 `wait(ms)` 行为不变。新增 `WaitOn` 枚举、`Action::WaitOn`、`ResolvedStep::WaitOn`、`Action::Task`、`ResolvedStep::Task`，`ControlValidation` 校验名称长度与 max_ms 上界。
- **唤醒机制**：Owner 持有一个 `tokio::sync::Notify`（`wake`），物理输入（`input()`）与新指令（`command()`）都会 `notify_waiters()`，`WaitOn::Step/User` 借此提前结束；同时保留取消令牌/截止时间 select，Stop 与暂停仍可中断等待。
- HUD：`HudContext` 新增 `task`，`native.rs` 在没有进行中的语音文本时把任务名显示在 pill 上。
- 测试：`task_tool_names_the_task_and_a_lasting_task_outlives_its_turn`、`wait_on_user_returns_when_the_operator_moves_the_pointer`、`wait_on_screen_returns_once_the_picture_is_stable`、`wait_for_and_task_tools_parse_into_their_actions`；`mcp.rs` 允许返回观测判定、`gate.rs` 摘要与细节、`admission.rs`、`validation.rs` 同步新变体。

### 费用账本细账
- **分时计价**：DeepSeek 在其高峰时段（工作日 01:00–04:00 与 06:00–10:00 UTC）按 2 倍计价，`quote_micro_usd_at` 按每次调用时间点结算；节假日例外未建模（只会高估、不会低估）。`UsageRecord::from_brain_usage` 改用时间感知的报价。
- **未知模型按最贵估价**：`[control]` 的 `UsageSummary` 新增 `unknown_worst_case_micro_usd`（`worst_case_micro_usd()` = 已知花费 + 该上界）。目录里查不到价格的模型不再只标 `Unknown`，而是按最高已公布资费（flat 文本与 modality 音频两者取大）估出上界，预算不会被“未知 = 零”低估。
- **跨会话日/总额上限**：`SessionMeter` 新增 `with_global_limits(daily, total, prior_daily, prior_total)`，`[control]` 新增 `max_daily_micro_usd` / `max_total_micro_usd`（`None` 默认不启用）。`main.rs` 的 `meter_for()` 启动时用账本 `usage_summary(1)` / `usage_summary(usize::MAX)` 的最坏估价播种，重启不能重置已花预算；`reserve`/`exceeded` 同时检查三个限额。
- 测试：`deepseek_peak_hours_double_the_quote_on_weekdays_only`、`an_unknown_model_is_estimated_at_the_dearest_published_tariff`、`daily_and_total_limits_count_spend_from_the_ledger_and_this_session`、`session_limit_still_blocks_an_unpriced_cloud_route`、`unknown_priced_records_carry_a_worst_case_estimate_in_the_summary`。文档补 `docs/configuration.md` 三条限额说明。

### 接管暂停改为默认开启

### 接管暂停改为默认开启
- `[control] takeover_pauses` 默认值 `false` → `true`：鼠标移动超过 `deadband_px` 或任意按键时立即暂停当前回合并释放已按住的输入（与 SayHand 的借用指针设计一致）。死区内的轻微抖动仍被忽略，不会被 UI 动画误触发；`Resume` 恢复原回合。双 Esc（终止）与 HUD 的 Stop 按钮不受此开关影响，始终有效。
- 需要“受注视的自动化不被偶发输入打断”时可在配置里显式设 `takeover_pauses = false`。
- 同步更新 `docs/configuration.md`、`docs/architecture.md`、`docs/system-design.zh-CN.md`、两个 README 的说明与默认值。
- 全量 Rust 测试通过（0 失败）。版本号 0.6.9 → 0.7.0（满 10 进位）。

## v0.6.9 — 2026-12-28

借鉴 SayHand 的三处时序与本地判定做法（桌面 + Android 同步）：点击前核对目标、本地控制词、语音偏好写入。

### 点击前目标漂移核对（桌面 + Android）
- 桌面端指针动作（`click` / `scroll` / `drag`）提交前先重新截屏，用 `FrameGate::compare_roi` 比较目标区域与模型所见图；**只在 `MeaningfulChange` 时拒绝**（`Inconclusive` 表示抓帧几何不同、无法判断，放行以免误杀）。拒绝时不动鼠标，新帧成为当前观察，提示模型重新看屏幕：`ERR_TARGET_DRIFTED = "Target area changed since the screenshot. Action cancelled; look again before retrying."`。入口 `motion.rs::Work::drive -> target_drifted`，开关 `[control] verify_before_click`（默认 `true`，可关闭）。
- Android 新增 `agent/TargetGuard.kt`（纯整数 ARGB 窗口比较，可在 JVM 单测）与 `PhoneAgent.guardTargetDrift`：`tap` / `long_press` 前抓当前帧，与模型看到的那一帧比较目标周围 65×65 窗口（`RADIUS=32`，通道差 >24 且变化像素 >10% 判为漂移）；漂移时返回 `target_changed` 并让模型看新截图，避免在旧坐标上硬点。
- 适配：三处旧测试依赖“点击前不抓屏”（`grounded_click_confirms_a_change...` 关掉预检单独测 ROI 确认；`stop_during_client_post_click_capture...` 关预检测点击后抓屏失败；`hud_overlay_suite` 抓屏计数 2→3；`grounded_direct_actions...` 改为按顺序断言 primitive，不再假设连续 observation_id）。

### 本地语音控制词（桌面 + Android）
- 桌面端新增 `models::speech::spoken_control(text) -> SpokenControl{None,Stop,Cancel}`：整句归一化后只匹配控制词（停/停下/停一下/别动/住手/стоп/stop now…、取消/算了/不用了/cancel that…），“取消订阅后打开设置”这类含词的句子仍是普通指令。`dialogue.rs` 的 Running/Reviewing 分支改用它；`CONTROL_WORDS` 同步扩充（`meaningful_transcript` 仍放行这些短词）。新增 2 项单测（识别 + 不误判句子）。
- Android 新增 `voice/VoicePhrase.kt`（`Control{None,Stop,Cancel}`，整句匹配），`AgentService` 在拿到识别文本后先过控制词：`停` 立即结束本次会话、`取消` 同理，**不调用模型**。

### 语音偏好写入（仅据说话内容）
- `RememberIntent` 支持中文口述“记住：以后少说话”，只接受明确的祈使前缀（记住/记一下/记下来），不采纳“以后台方式运行脚本”这类普通句子（“以后”单独出现不算）。该路径只使用用户说出的文字，不读屏幕、不带模型回复，页面文字无法写入偏好。新增内联单测 2 项。

### Android 日志脱敏
- `AgentService` 的指令与识别文本日志改为只记长度（`agent instruction: N chars` / `voice heard: N chars`），不再把语音原文写进共享日志。

### 测试与版本
- Rust 全量 1250 项通过（0 失败）；Android `compileDebugKotlin` / `testDebugUnitTest` 通过（新增 `TargetGuardTest` 4 项、`VoicePhraseTest` 2 项）。
- 版本号 0.6.8 → 0.6.9。

## v0.6.8 — 2026-12-27

运行中的任务不再被语音打断：说到一半的话、环境人声、下一句新指令都只排队，等当前任务自己结束。

### 语音指令排队，不打断当前任务
- 本地语音模式（`speech_input`，非双工实时音频）下，当前回合还在跑（`Running` 或仍有作业在执行）时，识别出的语音指令不再调用 `command()` 覆盖当前回合，而是进入 `Owner.queued_voice` 队列（最多 8 条，超出丢最旧的）；当前回合 `settle_turn()` 结算完成后，`start_queued_voice()` 自动把队首作为下一回合启动。
- 中途的实时字幕（Partial）与最终稿（Final）都会走「可寻址判定」：只有真正对助手说的指令才入队，背景闲聊 / 非指向性内容仍由判定器丢弃（`check_address` 在任务运行期间照常工作）。
- 「记住… / 口述输入」这类本地意图同样只排队，不抢当前回合。
- 显式打断仍然有效：说「停 / 停止 / stop / 取消 / cancel」等控制词会立刻终止/暂停当前任务并清空排队；按 Esc、点暂停、`ResetSession` 同样清空队列；暂停后恢复不会补跑被丢弃的语音。
- 双工实时音频（`brain_audio_input`，如 Gemini Live / Realtime 模型）保持原有的服务端驱动 barge-in 不变。
- HUD 会即时显示已收到并入队的语音文本（`Hearing` 事件 + `Partial` 提示）。

### 测试
- `spoken_input_never_interrupts_a_running_task`（原 `voice_onset_does_not_interrupt_a_running_task` 扩展）：起音与完整指令都不取消运行中任务，任务结束后排队的指令作为新回合启动。
- 新增 `queued_spoken_instruction_waits_for_the_running_turn_and_then_runs`：排队期间不打扰运行中的大脑（输入计数不变），回合结束后自动开启新回合。
- 新增 `explicit_pause_drops_queued_spoken_instructions`：暂停会清空队列，恢复后不会补跑。
- `physical_input_during_local_speech_cleanup_still_takes_over` 改为用显式文本指令触发接管（语音不再触发）。
- 全量 `cargo test`：0 失败（control_suite 161、hud_overlay_suite 29、库 323）。

## v0.6.7 — 2026-12-27

语音输入更稳：更早发出的起音不再打断正在执行的任务；识别结果在对话层再做一次幻觉过滤。

### 语音起音不再打断运行中任务（0.6.6 中已入库，本条补记）
- 本地语音识别（非实时双向音频模式）下，`SpeechStarted` 只表示麦克风听到人声，不再终止正在执行的回合：用户可能只是在对别人说话，或新指令还没说完。
- 只有**说完并被判定为可寻址的新指令**（`Final` → 可寻址判定/指令解析 → `command()`）才会接管并取消当前回合；「停 / 停止 / stop / 取消 / cancel」等控制词仍即时打断。实时音频（`brain_audio_input`）模式下仍保留服务端驱动的 barge-in。

### 对话层二次幻觉过滤
- `dialogue.rs` 的 `speech_event` 中，`Partial` 与 `Final` 在唤醒词剥离（`addressed`）之后再用 `meaningful_transcript` 判定一次：纯标点（「。」「.」）、单字与 `okay/okey/yes/thank you/嗯/好的/谢谢/测试` 等填充词既不显示在 HUD，也不送 `check_address` / 判定器 / 执行器；正在显示的实时预览会被清空。控制词照常放行。
- 此前过滤只加在 SenseVoice（`local.rs`）与 HTTP/Whisper（`openai.rs`）两个转写器里；这次补齐远程 / 聚合 / 实时网关等其它语音来源，所有路径统一收口。

### 测试
- `control_suite` 新增 `hallucinated_filler_transcripts_are_dropped_at_the_dialogue_boundary`：连续注入 6 组幻觉词（Partial+Final）不产生 HUD 文本、不进判定器，随后真实指令「open settings」正常送达，`Final("停止")` 正常终止会话。
- 新增 `voice_onset_does_not_interrupt_a_running_task`：起音不取消运行中任务，完整的新语音指令才接管（合并在 0.6.6 提交中）。
- 全量 `cargo test`：0 失败（control_suite 159，库 323）。

## v0.6.6 — 2026-12-27

过滤语音识别「幻觉」：静音/环境噪音下不再冒出「。」「okay」「okey」「yes」这类假文字并触发执行。

### 识别结果过滤（桌面 + Android）
- **统一判定 `meaningful_transcript`**（Rust `src/models/speech/mod.rs`、Kotlin `voice/TranscriptFilter.kt`）：去掉标点与空白后至少 2 个字母/数字才算有效指令；只有「停 / 停止 / stop / 取消 / cancel」等停止控制词允许单字通过。
- **幻觉词黑名单**：`okay/okey/ok/yes/yeah/no/nope/hmm/uh/um/thanks/thank you/hello/hi`，以及中文 `嗯/啊/哦/好的/是的/谢谢/测试/字幕/…` 等，正好是 Whisper、SenseVoice 在纯噪音上最常吐出的词。
- **桌面端**：进程内 SenseVoice 与 HTTP/Whisper 转写（`openai::Transcriber`、`local::SenseVoice`）在进入 `Final` 前过滤；说话中的实时预览 `Partial` 也只在文本有效时上报，HUD 胶囊/面板/控制台不会再闪现「。」或「okay」。`LocalDecider` 的 chatter 列表补充 `okey/yes/yep/yup/no/nope/nah`。
- **Android 端**：`VoiceInput` 的最终结果与每 0.5 秒的实时暂定字幕都经过 `TranscriptFilter`，被过滤时按「没有听清，请再说一次」处理，不会提交给 Agent；另外要求累计 **150 ms** 的 VAD 确认人声才进入听写（`MIN_SPEECH_MS`），单帧噪声/咳嗽不再启动识别。
- 单测：Rust `punctuation_only_and_filler_hallucinations_are_dropped` / `real_commands_and_stop_words_are_kept`；Android `TranscriptFilterTest` 两条。

## v0.6.5 — 2026-12-27

界面操作速度（P1）：多步任务里，下一步定位在验证等待期间并行预取，后续步骤可切快节奏。

### 预取定位（预取与验证并行）
- 同一条指令里若还有排队的下一次「按控件文字点击」（`click`/`scroll` 的 `Target::Query`），当前步执行**视觉验证**的同时，在动作后的同一帧上并行发起这一步的定位；定位结果写入 grounding 缓存，下一步直接命中，不再多花一次网络往返。
- 预取是尽力而为：实测定位（≈2.4–4.5 s）常比验证（≈2.4–3.1 s）慢，验证返回后最多再等 `PREFETCH_GRACE = 3000 ms` 让定位落完（下一步立刻就要用），超时就丢弃；预取失败/取消不影响当前步的验证结果。
- 定位缓存失效只清当前查询：`note_miss` 改为 `GroundingCache::clear_query(query)`，失败步骤不会顺手清掉刚预取的下一步缓存。
- 仅在同一指令已把后续点击排进队列时生效（模型连续下发两步点击的常见场景）。声明 `visual_verification` 时 `Work.prefetch` 才挂共享槽。

### 连续步骤节奏
- 新增 `[control] burst_pacing`（`calm`/`standard`/`fast`，默认不设即沿用 `pacing`）：同一指令里第 2 步及之后的桌面动作改用该档，第一步仍用 `pacing`（保守档的 300 ms 点击前守卫只保护首击，不拖慢后续点击）。
- `ActionPacing` 的等待由 `Work::apply_now` 按 `follower` 决定；`Owner.turn_step` 在每步桌面动作时递增，`begin_turn` 清零。

### 测试
- 新增 `tests/p1_speed_suite.rs` 4 项：首步用 `pacing`、后续用 `burst_pacing`；未设 `burst_pacing` 全用 `pacing`；验证阻塞期间下一步定位确实开始；**确定性耗时对比**（两级缓存电机，定位 400 ms > 验证 250 ms，按线上实测比例）预取 1.71 s vs 不预取 1.96 s（省下 ≈250 ms 验证时间）。
- `contracts_suite` 增加 `burst_pacing` 配置解析/传递断言。
- 全量 `cargo test` 通过（1239 项）。

## v0.6.4 — 2026-12-27

提高界面操作速度（P0）：单步点击从实测约 7.7 s 降到约 3.6 s。

### 验证（cloud-verify）
- **验证提示词精简、输出限长**：原提示词描述「图 3/4 是裁剪、从最强视图判断、给结论和简短理由」，实测回复 reason 常 70–160 token、耗时约 2.7 s；改为直接给三种结论的定义并要求 reason ≤8 词，同 10 例对照准确率 9/10 → 9/10（未降），p50 2.7 s → 1.35 s，输出 token ≈80 → ≈22。
- **决策请求默认整屏边 1024**（`DEFAULT_DECISION_EDGE`）：provider 未设 `vision_max_edge` 时，验证/判断等整屏帧按 1024 边发送；设了以 provider 为准。原生裁剪仍原分辨率。

### 定位（grounding）
- **一次请求带控件外框**：`Localize the UI element` 提示词要求视觉匹配时同时返回 `bounds`（控件自身轮廓，norm1000）。实测 8/8 目标都返回了框且落点在框内；「Save changes」「Cancel」「侧栏项」这类大控件（宽高均 >64 px）粗定位误差 8–41 px，已足够点击。
- **大框跳过精修**：`needs_refinement` 现在只在「无框」「框 ≤64 px」「落点不在框内」时才触发原生分辨率二次裁剪请求；大控件不再多花一次 ~1.4 s 的 API 调用。实测 8 目标里 3 个翻转开关（95×45 px）仍会精修，5 个大控件直接使用粗定位点。
- **默认整屏边 1280 → 1024**（`MAX_EDGE`）：定位整屏请求按 1024 边发送；原生裁剪精修仍全分辨率。provider 可用 `vision_max_edge` 覆盖。
- 本机用户配置 `~/.config/workdive/workdive.toml` 的 `vision_max_edge` 已同步从 1280 改为 1024（原文件备份为 `workdive.toml.bak-*`）。

### 测试
- `grounding::tests::refinement_is_skipped_only_for_large_boxes_holding_the_point`：大框含点跳过、小框精修、不含点的框精修、无框精修。
- `models_motor_suite::oversized_frame_is_reduced...`：2560×128 帧缩到 (1024, 51)。
- 全量 `cargo test` 通过（库 321 项）。

## v0.6.3 — 2026-12-27

提高界面操作准确率：定位更准、验证更看得清、原生动作不再必败。

### 定位（grounding）
- **降采样时对目标二次精定位**：整屏先按 1280 粗定；当返回的框很小（≤64 px 或没有框）且裁剪后不会再被缩小时，在原生分辨率的目标区域再定一次，误差从 ~7 px 降到 ~1–3 px。裁剪覆盖 3/4 以上视口时不重复请求。
- **小框内落点改取框心**：模型给了 button 级 `bounds`（宽 ≤160、高 ≤96 且包含所报点）时，取框中点而非那个可能靠边的点；大型框（整块面板）仍保留模型给的点。
- **验证失败后清缓存 + 重试用提示**：`Motor::note_ineffective/note_effective`；动作验证未通过（`Contradicted`/`Uncertain`）后清空 grounding 缓存并给该 query 记一次失败，同一 query 在 45 秒内重试时提示词追加“上次同位置点击无效果，重新确认边界与中心点”；验证成功则清除计数。
- **多候选歧义的模型回退**：`decide = local` 时本地标签无法区分多个候选（原来直接报 `Ambiguous motor target`）时，用 `verify` 的视觉角色（`RerankFallback`）看截图选一个；风险审批/唤醒词判定仍保持纯本地。`decide` 指向模型时不走此路径（沿用原 `CompositeDecider`）。本地标签匹配同时补充“整词包含”层级（`Save` ⊂ `Save as`）。

### 验证
- **裁剪帧随请求发送**：`VerifyFramesInput` 新增 `crop`（同区域前后帧，原生分辨率）、`target_roi`、`frame_note`；`Visual` 按 `target_roi`（或配置的 `verify_roi`）裁剪并外扩 16 px 上下文，与整屏前后帧一同发送（图 1/2 全屏、图 3/4 裁剪），提示词说明各图含义并以裁剪为主证据；`target_roi` 同时写入 typed 决策协议的 `state`。
- **验证断言带目标名**：点击/拖拽/滚动的 `expected_effect` 由固定文案改为带控件标签或坐标（`The control "Save" was clicked.` 等）。
- **自适应二次等待**：`Work::after` 先等 160 ms；若抓到的帧与动作前基线完全相同（`FrameCompare` 判 Unchanged），再等 160 ms 重抓一次，慢动画窗口不再被判定为“没变化”。只在视觉验证时生效，Stop/暂停/超时仍可中断。

### 原生动作
- **macOS 补 `list_windows` 与按 ID 激活**：此前 macOS 未实现窗口枚举，`focus_window` 走 `open -a`，无法选中已存在的具体窗口，只能按应用名启动、谓词必败（遥测 3/3 failed）。现用 `CGWindowListCopyWindowInfo` 列出 Frame 0 可见窗口，`focus_window_by_id` 先激活所属应用再用 AX `AXRaise` 抬升标题匹配的窗口。

### 规划（brain）
- **默认截图边长 1024 → 1280**（`DEFAULT_VISION_MAX_EDGE`）：2x 屏上 11–12 px 的小控件文字不再缩到不可辨；provider 仍可用 `vision_max_edge` 覆盖。
- **工具描述补操作规范**：`click`/`inspect` 描述写明“用控件的准确可见标签；标签在多个窗口重复时取当前窗口里的那个；点击后画面没变先 inspect 再决定，不要重复同一点击”。

### 测试
- 新增：`visual` 裁剪区域/裁剪对 2 项；grounding 落点取框心 2 项、重试清缓存/计数 1 项；`work` 自适应等待 1 项；`verify_settle_suite` 增加“未变化帧等两个 settle 窗口”1 项；`routing` 排除 aggregate 网关。

## v0.6.2 — 2026-12-27

减少 "Paused after three unsuccessful verifications" 的误触发，提高动作被验证为成功的比例。

### 验证预算只统计“画面能证明”的动作
- **`launch_app` / `open_url` / `focus_window` 不再计入三次验证失败预算**：视觉验证无从判断它们是否成功，模型只能答 `uncertain`，以前这类动作会把预算耗光导致误暂停。真正无效的循环仍由 `ProgressGuard`（三次操作无画面/焦点进展）拦截，安全模型不变。
- 计入预算的仅：`click`、`drag`、`scroll`、`key`、`text` 与语义 `click`。成功确认（`Confirmed`）仍会清零计数，即使该动作本身不计数。
- 新增 `gate::counts_for_verify`；`Completion::Submitted` 携带该标志，`VerifyBudget::exhausted` 按其决定是否累计。

### 动作后加 160 ms 稳定等待（仅视觉验证）
- `Work::after()` 在 **视觉验证**（`verify` 不是 `os`/`disabled`）时先等 160 ms 再抓“动作后”帧，让窗口切换/动画先落定；以前点完立刻抓帧，抓到还是旧画面，只能判 `uncertain`。
- 等待用 `self.wait()` 包裹，**Stop/暂停/命令超时立刻中断**，被中断时按「已执行未验证」返回，不会卡住。
- `verify = "os"` 本地谓词路径**完全不等待**，零开销。

### 测试
- 新增 `gate.rs` 单测（哪些动作计入、大小写变体）、`work.rs` `verify_budget_tests` 4 项（不计入不累计、第三次计入触发、确认清零、`Blocked`/`Failed` 不影响计数）。
- 新增 `tests/verify_settle_suite.rs`：`visual_verification=true` 时点击耗时 ≥160 ms，`false` 时 <160 ms。
- `cargo test` 全量通过：库 315 项（原 310 + 新增 5）。

## v0.6.1 — 2026-12-26

对照 DeskDive v0.4.2–v0.5.1 的核心能力，按 P0–P3 优化；**操作方式与界面不变**。

### P0 · MCP 能力与策略模型
- **`desktop_act.workflow`（最多 12 步）**：新 MCP 字段 `workflow: { steps, checkpoints }`，每一步单独过安全门控（准入、策略、确认），任何复核/拒绝/失败都终止后续步骤。`checkpoints` 最多 3 个、严格递增且必须在最后一步之前；到达检查点时返回 `status: "checkpoint"` 与 `completed_steps`、`next_step`，由调用方决定是否继续。
- **`desktop_act.return_observation`**：提交动作后把执行后的整屏帧放进同一回复（`move/click/drag/scroll/text/key/workflow`）；等待、`inspect`、标注类不可请求；裁剪观察后必须先做一次整屏 `desktop_observe`。
- **`[policy]` / `[privacy]` 配置**：`denied_apps`、`denied_actions`、`review_actions` 在任何复核之前生效（拒绝不会到达模型建议或 `Confirm` 卡片）；`excluded_apps` 同时阻断针对该 App 的动作与观察。App ID 精确匹配，不做子串/通配；`focus_window`/`launch_app` 按目标名检查，其余动作按前台 App 检查。
- **`[control] review_policy`**：`standard`（默认）/`reduced`（跳过常规编辑提示与可选的 decide 风险建议）/`unattended`（无内置提示）；`unattended` **写进配置文件会被拒绝**，只能用本机启动参数选择，避免改配置就静默关闭确认。

### P1 · 安全与诊断加固
- **macOS 未知文本焦点可配置**：`[control] unknown_text_focus = "block" | "confirm"`。`confirm` 只把「缺少焦点证据」转成一次本地 `Confirm`；安全输入、未授权辅助功能、`AXSecureTextField` 一律直接拦截。日志区分不支持属性（`-25205`）与无值（`-25212`）。
- **空帧检测**：新增 `frame::is_blank`，`doctor` 抓屏检查发现整屏单色即判失败；XWayland 下给出改用 `--session wayland` 的指引。
- **X11 运行时目录隔离**：同一账户多个 X 显示（`:1`、Xvfb、嵌套桌面）不再共用同一把锁与 IPC socket，按显示号落到 `run/x11-<N>/`。

### P2 · 抓屏与生图链路
- **原生降采样**：`CaptureRequest::max_size` 直接传给 ScreenCaptureKit 的 `SCStreamConfiguration`，5K 屏幕不再先分配全分辨率再缩放（`Driver::capture_scaled`，不支持的后端仍走共享缩放路径）。
- （常驻 `SCStream` 与 Vision OCR 辅助本轮未做，留待后续。）

### P3 · 工程体验
- **`run --transcript`**：把对话同步回显到 stderr；`run` 的 stdout/stderr 被关闭时不再中断正在进行的回合。
- 示例配置 `workdive.example.toml`、`docs/configuration.md`、`docs/macos.md` 同步更新。

### 测试
- 新增 MCP 用例：workflow 顺序与检查点、越界与检查点校验、`return_observation` 附帧、策略列表先行拦截。
- 全量 `cargo test` 通过（310 项库测试 + 各集成套件，`mcp_suite` 23 项 → 25 项）。

## v0.6.0 — 2026-12-26

**噪音环境下的语音门限改用 Silero VAD**，桌面与 Android 双端一致；模型随安装包内置，不再联网下载。

### 语音门限（macOS / Windows + Android）
- **Silero VAD 取代能量门**：`VoiceGate` 的「这一段有没有人声」由声学模型判定，原来的自适应 RMS 门限只作回退（模型加载失败时自动降级，语音采集不中断）。稳态噪音（风扇、空调、键盘）不再被当成说话触发误上传，嘈杂环境也不会在 15 s / 30 s 上限处硬切。
- **模型内置**：`assets/models/silero-vad/silero_vad.onnx`（1.8 MB，MIT，Silero Team）。Rust 端 `include_bytes!` 编进二进制、首次解压到 `~/.config/workdive/models/silero-vad/`；Android 端由 Gradle 同步进 APK `assets/vad/silero_vad.onnx`。两端均**不需要额外下载**。
- 新增 `[control] speech_vad = "silero" | "energy"`（默认 `silero`），可显式切回旧能量门；`speech_vad` 字段同时进入 `ControlConfig`。
- Android `VoiceInput` 用 sherpa-onnx 的 `Vad`（`isSpeechDetected()`）替换固定 RMS 阈值，失败回退；`VoiceVad` 为薄封装，仅在录音线程调用。
- Rust 新增 `src/models/speech/vad.rs`（`SileroVad`，`OnceLock` 串行安装模型，避免并发写同一临时文件）。
- 行为变化：原有基于合成测试信号的语音单测显式指定 `speech_vad = "energy"`；新增真实中文语音样本（`sample-zh.wav`）的 VAD 单测，验证检出/静音/`reset()` 三条。
- 第三方许可：`THIRD_PARTY_LICENSES/silero-vad-MIT.txt`，`NOTICE` 增加 Silero VAD 条目。

### 构建 / 打包
- `android/app/build.gradle.kts` 新增 `vadAssets` 同步任务（`preBuild` 依赖），APK 已实测包含 `assets/vad/silero_vad.onnx`（1,807,522 字节）。

## v0.5.9 — 2026-12-26

真机实测 v0.5.8 实时转写时的一处状态文案修正。

### Android 端
- `AgentSession.heard()` 在最终整句落定时把 `status` 重置为「正在查看屏幕…」：之前临时转写结束、`AgentSession.start()` 尚未调用的一小段时间里（`agent: returned to home before acting` 约 600ms），首页标题已是「正在执行」，副文案却残留「请说出你的指令…」。真机语音实测（vivo V2548A）可见该残留，现已修正。

## v0.5.8 — 2026-12-26

Android 端首页**说话过程中实时出字**：不再等停顿后才有文字。

### Android 端语音
- **边说话边显示转写文字**：SenseVoice 本身是非流式模型，`VoiceInput.listen()` 在录音线程之外加了一个后台解码线程，每约 500 ms 取最近 7 秒音频做一次识别（检测到说话后、录音满 350 ms 即触发首次，不用等停顿；静音房间不解码），通过新回调 `onPartial(text)` 实时上报；首页在 `正在听…` 状态下立刻显示「听到：…」，说完 900 ms 静音后由最终整句转写覆盖为「指令：…」并继续执行。
- **更早开口不出错**：识别器 228 MB 的加载改为与打开麦克风并行（以前要先同步加载完才开始录音，前面几个字常被吞掉）；`LocalAsr.recognizer()` / `transcribe()` 加锁串行，临时解码与最终解码不会互相踩踏。
- 首页听写时不再每帧做 55%→100% 的淡入闪烁（`show(Page.HOME, quiet = true)`），标题显示「正在听…」，副文案在有临时文字后变成「正在听…说完自动执行」；临时文字 20sp 突出显示，波形电平在临时文字刷新时不再归零。
- `AgentService` 把 `onPartial` 接到 `AgentSession.transcript()`，通知栏同步显示「正在识别：…（前 20 字）」。
- 单测新增 `interimDue` 四条（静音时不解码、首次 350 ms、之后 500 ms 间隔、解码忙时跳过），`VoiceEndpointTest` 共 9 项（原 5 项 + 新增 4 项），Android 单测全部通过（真机语音实测待手机接入后补验）。

## v0.5.7 — 2026-12-26

语音模型下载改用国内 CDN 优先（魔搭 ModelScope），并加入 4 路并发分段下载，macOS 与 Android 同步。

### 下载源（macOS + Android）
- **国内源优先**：SenseVoice 与 Whisper 都先走魔搭 ModelScope（`www.modelscope.cn`，国内 CDN），失败再依次回退 `hf-mirror.com` → `huggingface.co`（SenseVoice 最后再回退 GitHub release 压缩包）。各源文件字节一致，沿用同一份 SHA-256 / 大小校验。
  - macOS：`tools/stt/sensevoice.sh` 改为直接下载 `model.int8.onnx`（239,233,841 字节）+ `tokens.txt`（315,894 字节），不再必须解压 tar.bz2；`tools/stt/whisper.sh` 增加 ModelScope 源。
  - Android：`SpeechModel.SOURCES` 首项改为 ModelScope，后面保留 `hf-mirror.com`、`huggingface.co`；设置页说明同步。
- **4 路并发分段下载**：单连接被 CDN 限速，改为把模型按 4 段 HTTP Range 并行拉取（`WORKDIVE_STT_CONNS` / `CONNS`），全部到齐并校验通过才落盘；任一段失败自动退回单流断点续传。实测：macOS 从 ModelScope 下载完整 228 MB 并校验通过（SHA-256 `c71f0ce0…`）；Android 真机清空模型后自动重下，约 45 秒完成并显示「已下载」。
- `WORKDIVE_STT_MIRROR` 仍可覆盖 macOS 端的文件源前缀；`WORKDIVE_STT_URL`（Whisper）不变。

## v0.5.6 — 2026-12-26

Android 端语音模型改为**安装后自动下载**，不再把 228 MB 的 SenseVoice 打进 APK；设置中新增「语音识别」配置页显示下载状态。

### Android 端
- **APK 不再包含语音模型**：删除 `assets/asr/` 下的 SenseVoice 分片与 `assembleAsrModel` 构建任务，debug APK 从约 243 MB 降到 **17 MB**。
- **首次启动自动下载**：新增 `voice/SpeechModel.kt`，首次启动/进入应用时在后台从 `hf-mirror.com` 下载 `model.int8.onnx`（239,233,841 字节）与 `tokens.txt` 到 `files/asr/sherpa-onnx-sense-voice-.../`；失败自动切换 `huggingface.co`，`.part` 断点续传，校验大小与 SHA-256 后原子改名。下载在常驻协程里进行，与页面切换/进程退出解耦（`.part` 保留，下次继续）。
- **设置页新增「语音识别」**：主设置「使用偏好」下显示当前状态（已下载 / 未下载 / 下载中 xx% / 下载失败），点入后有说明、状态、进度条与已下载 MB/总 MB、`下载模型 / 重试下载 / 暂停下载 / 删除模型` 按钮；下载中自动刷新。诊断页「模型状态」同步显示下载状态，未下载时测试与语音按钮会提示并跳到该页。
- `LocalAsr` 改为从下载目录加载识别器（不再从 assets 复制），未就绪时提示「语音模型未下载（约 228 MB），请在设置 → 语音识别中下载」；`VoiceInput.prepare` 删除。
- 新增 `SpeechModelTest`（状态文案、百分比边界、镜像源一致性），Android 单测 25 项通过；真机验证：首次启动自动下载完成（239,233,841 字节）、设置显示「已下载」、删除后状态回到「未下载」并可重新下载、诊断页识别测试正常出字。

## v0.5.5 — 2026-12-26

Android 端去掉屏幕共享授权弹窗：截图改走无障碍服务 `takeScreenshot()`，点下即执行。

### Android 端
- **不再弹「使用 WorkDive 录制或共享屏幕 / 共享或录制的范围」系统授权框**，状态栏也不出现录屏提示条：`WorkDiveAccessibilityService.screenshot()` 调用 `AccessibilityService.takeScreenshot()`（API 31+），服务配置新增 `android:canTakeScreenshot="true"`。
- `ScreenCapture` 改为由无障碍截图取帧并缩放到 `Geometry.computeStreamSize` 的尺寸（长边 ≤1056），遇到系统限频（约 1 秒 1 张）先等 350ms 重试一次，仍失败则沿用上一帧；不再持有 `MediaProjection` / `VirtualDisplay` / `ImageReader`。
- `AgentService` 去掉 resultCode / data 令牌与 `mediaProjection` 前台服务类型，只声明 `microphone`；通知文案改为「正在按指令操作手机」。`MainActivity` 删除录屏授权请求、`onActivityResult`、共享范围设置与「屏幕共享已取消」状态（`Step.CANCELLED` 同步移除）。
- 启动链路简化为：校验麦克风与无障碍 → 首次请求通知权限 → 直接启动 `AgentService`（语音与文字一致）；诊断页「保存当前画面」不再要求会话运行，仅需无障碍已连接。
- 设置页删除「共享范围」一行；无障碍配置说明与 `android/README.md` 更新为无障碍截图方案（含系统限制：`FLAG_SECURE` 窗口截不到、截屏限频约 1 秒 1 张）。
- 已知限制：`FLAG_SECURE` 页面（银行/隐私页等）无法截取内容；系统约 1 秒限频一张，每步间隔数百毫秒到数秒，实际不受影响。

## v0.5.4 — 2026-12-26

Android 首页输入框与执行按钮合为一个整体。

### Android 端首页
- 「执行」按钮改为**嵌入输入框右侧的胶囊**，与输入框共用一块浅灰圆角背景（输入框背景透明、右侧留 80dp 内边距）；胶囊 38dp 高、最小 56dp 宽，垂直居中、右侧留 7dp。
- 点击输入框内任意空白（含胶囊左侧区域）聚焦并弹出键盘；运行中胶囊与输入框一起禁用，胶囊压暗为灰色（alpha 0.4）。
- 「语音指令 / 停止」仍为下方整宽按钮；键盘回车提交逻辑不变。

## v0.5.3 — 2026-12-26

Android 端首页精简交互：去掉模型展示，「执行」按钮挪到输入框后面。

### Android 端首页
- 删除首页控制区的「模型 / 模型信息」一行（首页不再显示当前模型；模型配置与首次引导页里的「当前模型」入口保留）。
- 删除独立的「执行输入指令」按钮，改为 **「执行」** 按钮，紧跟文字输入框右侧（同一行，按钮宽 72dp、高 52dp 与输入框等高）；输入框内回车同样触发执行。
- 「语音指令」按钮保持整宽一行在输入行下方；执行中「停止」按钮不变。
- `LinearLayout.put` 增加 `start` 参数，用于同排控件的左间距。

## v0.5.2 — 2026-12-26

本地语音模型的下载策略按引擎区分：**SenseVoice 自动、Whisper 手动**。

### 语音模型下载
- **SenseVoice（228 MB ONNX）首次使用自动后台下载**：绑定 `sensevoice` 路由而 `~/.config/workdive/models/sense-voice/` 缺权重时，后台运行 `tools/stt/sensevoice.sh`（不需要用户点按钮），完成后下一次转写直接生效；同一进程只发起一次下载，失败后下一次绑定可重试。
- **Whisper（539 MB GGUF）不再自动下载**：`tools/stt/whisper.sh` 在模型缺失时直接退出并提示，需在「设置 → 语音设置」点「下载」（或 `WORKDIVE_STT_DOWNLOAD=1 tools/stt/whisper.sh`）。
- 修复 `recognizer()` 的 `OnceLock` 把「模型未安装」错误永久缓存的问题：现在只缓存成功加载的识别器，模型下载完成后下一次语音即可识别（此前首次失败后必须重启进程）。
- 设置窗口的语音行在 SenseVoice 自动下载期间显示「正在下载…」。
- 向导与设置页文案更新：SenseVoice 说明改为「自动下载 228 MB（无需 Python）」，Whisper 说明改为「需手动下载 539 MB」。

## v0.5.1 — 2026-12-26

首个 Gitee 发行版。品牌由 DeskDive 更名为 **WorkDive**，桌面端语音改为进程内识别，Android 端重做为设备端智能体。

### 语音（STT）
- 桌面端 SenseVoice 改为**进程内识别**（sherpa-onnx），不再启动 18190 回环服务，也不依赖 Python 环境。
- 进程内识别复用 HTTP 路径的 VAD 分段器（`min_silence_ms` 默认 600ms），说完一句停顿即提交识别，不必等 30 秒缓冲上限（实测 0.71s 出 Final，原为 35s）。
- 新增随应用启停的本地语音服务链路（Whisper / SenseVoice 可切换），启动时预热识别器。

### 桌面端交互
- HUD 胶囊的 Stop 按钮改为 **Pause / Play** 图标按钮（无文字标签），图标原地切换、宽度不变；`Space` 快捷键同效。
- 语音转写文字在 HUD 胶囊内**靠左显示**，从语音图标右侧起排，超长截断尾部。
- 说话期间胶囊保留转写文字与跳动波形 5 秒，随后回落到 Listening。
- `Esc` 单按暂停、双按立即终止；模型传输/协议错误不再让会话进入 Paused。
- 胶囊与快照面板可**拖动到任意位置**；面板新增齿轮入口与图形化设置窗口。
- macOS 胶囊内支持输入法（IME）中文输入；首次启动提供图形化配置向导（先申请权限，再选语言/模型/本地语音/执行模式）。
- 新增 macOS DMG 打包脚本（`scripts/build-dmg.sh`）与应用图标。

### Android 端
- 重建为**设备端语音智能体**：`VoiceInput`（16kHz、900ms 静音断句）→ `LocalAsr`（内置 SenseVoice-Small int8，228 MB）→ `AgentService` → `ScreenCapture` → `PhoneAgent`（OpenAI 兼容工具循环，7 个工具）→ 无障碍服务注入。
- 首页显示识别文本；模型可配置（接口/模型 ID/密钥/代理）并支持「测试连接」；诊断页含听写自测与日志。
- 防自触守卫（前台是 WorkDive 时拒绝点击类动作）、重复动作第 3 次停止、无障碍未连接先等 3 秒。
- 清理历史遗留：移除未使用的 `stream-webrtc-android`、`androidx.browser` 依赖，删除 `app-links/`，修正无障碍服务描述中的旧品牌名。

### 其他
- 全仓品牌与文案由 DeskDive/Skyphone 统一为 **WorkDive**；重绘应用图标与启动图标（三竖条语音标识）。
- 重写中英文根 README 与 Android README（按系统功能与架构组织）。
- 清理 Gitee 仓库贡献者历史，统一为单一维护者身份。

### 已知限制
- Gitee 发行版附件（各平台预编译包）需另行上传；当前仅有源码与 tag。
- `doctor` 仍会对已不存在的 127.0.0.1:18190 做 TCP 探测并报连接被拒（误报），不影响进程内识别。

## v0.4.1 — 之前

见仓库历史提交（`9c2f06d` 及更早）。
