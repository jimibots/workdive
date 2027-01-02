# WorkDive 系统设计文档

> 依据：`WorkDive/` 源码（v0.6.0，HEAD `413e386`）、`Cargo.toml`、`build.rs`、`android/`、`docs/` 与 `README.zh-CN.md`。
> 日期：2026-12-26　取代 2026-12-22 的初版（v0.4.1）；覆盖 v0.4.x → v0.6.0 的全部变化：品牌统一为 WorkDive、桌面端进程内 SenseVoice + Silero VAD、Android 端重建为设备端语音智能体（无障碍截图、实时转写、安装后下载模型）。

---

## 1. 系统定位与设计目标

WorkDive 是一个原生 Rust 编写的跨平台桌面控制代理，并附带一个独立可安装的 Android 应用（Kotlin）。一句话概括：**把语音或文字指令交给任意模型规划，由本机执行截屏与键鼠/触控操作，并用独立于模型的本地安全门控兜底。**

v0.6.0 的形态：

- **桌面端**：单一 Rust 二进制（`workdive`），四平台后端（Linux X11 / Linux Wayland / macOS / Windows），自绘 HUD + 托盘 + TUI + CLI + MCP + ACP Uplink。语音识别在 macOS / Windows 上由进程内 `sherpa-onnx` + SenseVoice 完成，VAD 由内置 Silero 模型判定。
- **Android 端**：`com.workdive.overlay`（`minSdk 33` / `targetSdk 36`），不依赖桌面端。本机 SenseVoice 识别语音（模型安装后自动下载），截图走无障碍服务的 `takeScreenshot()`（无屏幕共享授权弹窗），无障碍服务注入手势与文字。
- **共享**：两端共享同一套 SenseVoice 权重约定与 Silero VAD 模型（`assets/models/silero-vad/silero_vad.onnx`，1.8 MB，MIT）。

| 目标 | 落地方式（代码事实） |
| --- | --- |
| 单二进制、无 Electron | 1 个 crate，Rust 2024 edition；界面全部用 tiny-skia + cosmic-text 自绘，平台窗口只做壳 |
| 任意模型可接入 | 五角色路由（Speech / Brain / Decide / Motor / Verify），15 种 provider kind，仅 Brain 必填 |
| 物理输入优先 | 鼠标移动超死区或任意按键 → 立即暂停并释放已按住的键鼠（`takeover_pauses`，默认开启，见 §6.4） |
| 高危操作人工确认 | 本地 `Confirm` 卡片，只有物理点击/快捷键可批准（`ReviewApproval` 仅 control 可铸造） |
| 多入口共享一套控制 | TUI / CLI / MCP / ACP Uplink / HUD 全部走同一 `ControlHandle` 或 daemon IPC v2 |
| 四平台一致契约 | `DesktopBackend` + `Overlay` 两组 trait，后端不支持的能力显式返回错误 |
| HUD 位置自由 | 胶囊与微伴侣可拖到工作区任意位置，落点按工作区钳位并持久化 `ui.hud_position` |
| 本地语音可用 | macOS / Windows 构建进程内 SenseVoice（sherpa-onnx，无 Python）；SenseVoice 权重首次绑定路由自动后台下载，Whisper 手动下载；VAD 默认 Silero（内置），失败回退能量门 |
| Android 独立可用 | 语音/文字 → 本机 SenseVoice → OpenAI 兼容工具调用循环 → 无障碍注入；`takeScreenshot()` 截图无系统授权弹窗；APK 约 17 MB，模型安装后下载 |

---

## 2. 总体架构

### 2.1 桌面端（四层 + 横切支撑）

```mermaid
flowchart TB
  subgraph L1["① 入口层 Entry Points"]
    UI["workdive ui<br/>向导 + 4 视图 TUI"]
    CLI["18 个通用 CLI 子命令<br/>+ Linux Wayland register（共 19）"]
    MCP["workdive mcp / connect<br/>6 个桌面工具"]
    ACP["本地 ACP Uplink<br/>claude/codex/qwen/gemini/qoder"]
    HUD["原生 HUD + 托盘<br/>Pill / Companion / Tray-only<br/>Confirm 卡片 / QuickPanel"]
  end

  subgraph L2["② 常驻服务与本地控制"]
    IPC["本地 IPC v2<br/>0700 Unix socket / SID 命名管道"]
    CLAIM["DesktopClaim<br/>runtime.lock 单写锁"]
    OWNER["Control Owner 状态机<br/>Authority · Gate · Motion · Review"]
  end

  subgraph L3["③ 五角色推理路由"]
    CAT["Catalog / RoutePlan<br/>workdive.toml v1 · 0600 凭证"]
    ROLES["Speech | Brain(必填) | Decide | Motor | Verify"]
    EX["受限 HTTP / 实时 WebSocket<br/>计费 · 预算 · 遥测"]
  end

  subgraph L4["④ 四平台桌面后端"]
    X11["Linux X11<br/>MIT-SHM · XTest · XI2"]
    WL["Linux Wayland<br/>ScreenShot2 / Portal · layer-shell"]
    MAC["macOS<br/>ScreenCaptureKit · CGEvent · AppKit"]
    WIN["Windows<br/>GDI BitBlt · SendInput · 分层 HUD"]
  end

  L1 --> IPC
  IPC --> CLAIM --> OWNER
  OWNER --> CAT --> ROLES --> EX
  OWNER --> L4
  HUD --> OWNER
```

**依赖方向**：入口层只依赖 `Host` trait（本地 `LocalHost` 或远程 `IpcHost`）；控制层依赖 `DesktopBackend`、`Overlay`、`ModelBundle` 三个抽象；模型层不接触桌面；桌面层不感知模型。跨层数据只有 `Observation`、`Update`、`ResultMsg` 等值类型。

### 2.2 Android 端（独立应用，与桌面端共享模型资产）

```mermaid
flowchart TB
  subgraph A1["输入"]
    MIC["麦克风 16 kHz<br/>VoiceInput + VoiceVad"]
    TXT["首页输入框<br/>执行胶囊 / 回车"]
  end

  subgraph A2["本机语音（voice/）"]
    VAD["VoiceVad<br/>Silero VAD · assets/vad/silero_vad.onnx"]
    ASR["LocalAsr<br/>SenseVoice-Small int8 · sherpa-onnx"]
    SM["SpeechModel<br/>安装后自动下载 228 MB"]
    PART["临时解码线程<br/>每 ~500 ms 最新 7 s"]
  end

  subgraph A3["会话与代理（service/ + agent/）"]
    SVC["AgentService 前台服务<br/>microphone 类型"]
    PA["PhoneAgent<br/>OpenAI 兼容工具循环 ≤12 步"]
    SESS["AgentSession<br/>StateFlow 首页状态"]
  end

  subgraph A4["设备能力（input/ + service/）"]
    SHOT["ScreenCapture<br/>无障碍 takeScreenshot()"]
    A11Y["WorkDiveAccessibilityService<br/>手势 / 全局动作 / 文字注入"]
  end

  DB["ModelConfigStore<br/>接口 / 模型 / 密钥 / 代理"] --> PA

  MIC --> VAD --> SVC
  TXT --> SVC
  SVC --> ASR --> SESS
  PART -.-> SESS
  SM --> ASR
  SVC --> PA
  PA --> SHOT
  PA --> A11Y
  PA --> SESS
```

**依赖方向**：`PhoneAgent` 只依赖抽象回调（`screenshot`、`backend`、`geometry`、`appLauncher`），不直接持有 Android 服务实例；`ScreenCapture` 与输入注入都经由 `WorkDiveAccessibilityService` 单实例；界面层（`MainActivity` + `ui/`）只读 `AgentSession.state` 与 `SpeechModel.state`。

---

## 3. 代码规模与模块划分

**桌面 Rust**（`src/` 197 个 `.rs` 文件 / 106,078 行，含内联测试；`tests/` 40 个集成测试文件）：

| 模块 | 文件 | 行数 | 职责 |
| --- | ---: | ---: | --- |
| `overlay/` | 35 | 26,411 | HUD 渲染（tiny-skia + cosmic-text）、面板/托盘交互、macOS AppKit 与 IME、图形向导、设置窗口、Companion 皮肤 |
| `models/` | 50 | 16,911 | 五角色适配器、15 provider kind、14 wire 协议、交换层准入与计费、speech（SenseVoice/Silero VAD/EOT） |
| `desktop/` | 24 | 14,563 | 四平台抓屏/注入/焦点/物理输入监控、观察池 |
| `control/` | 17 | 10,454 | Owner 状态机、Authority/Gate/Motion/Review、Instant 指令、动作块、单写锁 |
| `i18n/` | 3 | 8,463 | 7 语种文案（`MsgKey` 约 450 项）、宽度测量 |
| `tui/` | 5 | 5,288 | ratatui 四视图控制台与首次向导 |
| `daemon/` | 11 | 3,493 | IPC 服务（Unix/命名管道）、Watch、ACP Uplink、作业与生命周期 |
| `recording/` | 7 | 3,239 | 默认关闭的本地录屏（macOS/Linux/Windows 后端 + 混流 + 落盘） |
| `config/` | 6 | 2,478 | TOML v1 读写、凭证、记忆、迁移、持久化锁 |
| `audio/` | 8 | 2,086 | 原生采集与回放（macOS/Windows `cpal`，Linux `arecord/aplay`，WASAPI 环回，重采样） |
| `tray/` | 4 | 1,868 | 三平台原生托盘 |
| `cli/` | 2 | 1,120 | clap 命令定义、管理子命令分发 |
| `host/` | 4 | 839 | `Host` trait、`LocalHost`、`IpcHost`、观察令牌 |
| `telemetry/` | 5 | 756 | 按日切分 JSONL 账本、usage/history/pricing |
| `bench/` | 2 | 278 | 基准数据与 CUDA 检测 |
| `connect/` | 1 | 261 | 宿主 MCP 注册（Claude Code / Codex / OpenCode / Cursor / Antigravity） |
| 顶层（`src/*.rs`） | 13 | 7,570 | `main.rs`、`session.rs`、`bench.rs`、`doctor.rs`、`mcp.rs`、`local_stt.rs`、`frame.rs`、`diagnostics.rs`、`permissions.rs`、`interactive.rs`、`headless.rs`、`lib.rs`、`ui_copy.rs` |

**Android Kotlin**（`android/app/src/main/java/` 23 个 `.kt` 文件 / 4,150 行；`src/test/` 6 个文件 / 29 个 `@Test`）：

| 目录 | 文件 | 职责 |
| --- | --- | --- |
| （根） | `MainActivity.kt`、`OverlayLog.kt` | 单 Activity 的 8 个页面路由（HOME / GUIDE / SETTINGS / MODEL / SPEECH / NETWORK / TOOLS / LOG）、权限与启动流程、持久日志 |
| `voice/` | `VoiceInput.kt`、`VoiceVad.kt`、`LocalAsr.kt`、`SpeechModel.kt`、`VoiceTest.kt` | 录音断句、Silero VAD 封装、SenseVoice 识别器、模型下载与状态机、诊断自测 |
| `agent/` | `PhoneAgent.kt`、`AgentSession.kt` | 函数调用循环（7 工具，≤12 步）、防自触守卫、`StateFlow` 会话快照 |
| `service/` | `AgentService.kt`、`ScreenCapture.kt` | 前台服务（`microphone` 类型）、录音编排、无障碍截图取帧与缩放 |
| `input/` | `WorkDiveAccessibilityService.kt`、`InputBackend.kt`、`AppLauncher.kt` | 手势/文字注入、截图 API、应用启动解析 |
| `model/` | `ModelConfig.kt`、`ChatClient.kt` | 接口/模型/密钥/代理配置与校验、OpenAI 兼容 Chat Completions 客户端 |
| `capture/` | `Geometry.kt` | 截图尺寸预算（长边 ≤1056、16 像素对齐）与物理/视频坐标换算 |
| `ui/` | `Design.kt`、`HomeState.kt`、`Guide.kt`、`SettingsPage.kt`、`Brand.kt`、`SecureTestActivity.kt` | 原生 View 设计系统、首页状态推导、引导、设置与诊断页、防截屏测试页 |

---

## 4. 界面框架与技术栈

### 4.1 桌面界面：Rust 自绘，不是 Electron / Qt / egui

| 界面部分 | 技术方案 | 代码位置 |
| --- | --- | --- |
| 胶囊（Pill）、Companion 伴侣、设置面板（Popover）、Confirm 卡片 | **tiny-skia 0.12**（2D 矢量光栅化，输出预乘 RGBA `Pixmap`）+ **cosmic-text 0.19**（文字整形、换行、`SwashCache` 字形缓存） | `src/overlay/render.rs`、`src/overlay/panel/render.rs` |
| macOS 窗口承载 | **AppKit `NSPanel`**，经 objc runtime 直接调用 `objc_msgSend`；三面板（Pill / Popover / Confirm·ACP 卡片）跑在 AppKit 主 run loop | `src/overlay/macos/appkit.rs`、`src/overlay/macos/viewport.rs` |
| macOS 输入法 | 自建 `NSTextInputClient` 桥接（`input.m`），胶囊内可调起中文 IME | `src/overlay/macos/input.m`、`src/overlay/native.rs` |
| 命中测试与交互 | 手写矩形命中表 `PanelView.hits` 与 `Popover` 状态机（滚动条拖拽、两级 picker、hover） | `src/overlay/panel/mod.rs` |
| 图形向导与设置窗口 | 同一套 tiny-skia 渲染 + AppKit 宿主：首次启动向导（权限 → 语言/模型/语音/模式）与 820×640 设置窗口（模型/语音/权限） | `src/overlay/wizard.rs`、`src/overlay/settings.rs`、`src/overlay/macos/wizard.rs`、`src/overlay/macos/settings.rs` |
| 托盘 | macOS `NSStatusBar` + 自建 `NSMenu`；Windows `Shell_NotifyIcon` + `TaskbarCreated` 恢复；Linux `zbus` StatusNotifierItem | `src/tray/` |
| 终端控制台 / 向导（`workdive ui`） | **ratatui 0.30 + crossterm 0.29**，四视图 Live / Models / Activity / System | `src/tui/` |
| 屏幕捕获 / 输入注入 | 平台原生 API（见 §8） | `src/desktop/` |
| 录屏 | macOS `AVAssetWriter`（MP4 + M4A 混流）；Linux `ffmpeg x11grab`；Windows Media Foundation Sink Writer | `src/recording/` |

**自绘管线**：`render()` 把场景画成 `Pixmap` → `PanelView { pixels, bounds, radius_px, hits, scroll }` → 由 `Overlay` trait 贴到原生窗口；测试用 `overlay/fake.rs` 做内存预览，`overlay/hud_snapshot.rs` 提供无窗口快照用于断言。

**声音与视觉标识（v0.5.x 统一）**：三竖线语音图标（两侧短竖线 + 中间橙色长竖线 `#FF9500`）同时用于桌面 HUD（`overlay::render::voice_bars`）、暂停态/编辑态语音按钮、QuickPanel Listening 行、Android 首页听写波形（`voiceBars`）与应用图标。HUD 配色：黑底、米白文字、朱红强调 `rgb(217,78,40)`。

### 4.2 Android 界面：原生 Android View（无 Compose）

单 Activity，`Design.kt` 提供 `dp/label/button/icon/stack/put/shape/voiceBars` 设计系统，自动跟随系统深浅色；设置页为纯函数 `settingsPage(page)`。首页结构：

- 顶部：`WorkDive` 标题 + 设置图标；中间：品牌标记（三竖线）+ 大号状态标题 + 副文案 + 听写波形 + 识别文字 + 结果；
- 底部控制区：**一体式输入框**（浅灰圆角容器，`EditText` 背景透明、右侧 80dp 内边距，内嵌黑色「执行」胶囊 38dp 高、最小 56dp 宽、右距 7dp；点击空白可聚焦弹键盘），下方整宽「语音指令 / 停止」按钮。
- 实时听写：标题变「正在听…」，副文案「正在听…说完自动执行」，临时文字以 20sp「听到：…」实时刷新；终稿落定后切「指令：…」并进入执行。听写期间重绘走 `show(Page.HOME, quiet = true)`，不做 55%→100% 淡入，避免闪烁。

### 4.3 桌面 Rust 依赖分组

| 分组 | crate | 用途 |
| --- | --- | --- |
| CLI | `clap 4`（derive） | 19 个子命令 + 全局参数 |
| TUI | `ratatui 0.30`、`crossterm 0.29` | 四视图终端控制台 |
| 图形渲染 | `tiny-skia 0.12`（simd）、`cosmic-text 0.19`、`image 0.25`（png/jpeg） | HUD / 面板 / 标注绘制、文字排版、截图编解码 |
| 网络 | `reqwest 0.12`（rustls-tls，含 `socks`）、`tokio-tungstenite 0.30` | 模型 HTTP/SSE 与实时 WebSocket |
| 序列化 | `serde`、`serde_json`、`toml 1`、`toml_edit 0.25`、`rmp-serde 1`、`csv 1` | 配置、IPC 二进制帧（MessagePack）、dexter 协议、bench 报表 |
| 编码/工具 | `base64`、`xxhash-rust`、`uuid`、`url`、`unicode-segmentation`、`unicode-width` | 图像 data URL、帧签名、实例 ID、宽度测量 |
| 错误/日志 | `thiserror 2`、`tracing` + `tracing-subscriber` | 结构化错误与日志 |
| 并发 | `futures`、`tokio-util`（`CancellationToken`） | 流式动作与取消 |
| 系统 | `sys-locale`、`libc 0.2`（macOS） | 语言自动探测；kqueue 回收本地子进程 |
| 音频 | `cpal 0.18`（macOS/Windows） | 原生麦克风采集与扬声器播放 |
| 本地语音（macOS/Windows） | `sherpa-onnx 2.0.4`（static、default-features=false） | 进程内 SenseVoice 识别 + Silero VAD + 语音门控 |
| 开发/测试 | `tempfile`、`tokio-rustls`（ring） | 临时目录夹具、自签 CA 信任测试 |

- 依赖总量：`Cargo.lock` 421 个包，`--locked` 构建。
- release 配置：`lto="fat"`、`codegen-units=1`、`opt-level="s"`、`strip="symbols"`、`panic="unwind"`，对 `image` 与 `tiny-skia` 单独提升到 `opt-level=3`。
- macOS 原生桥接（`build.rs` + `cc`，`-fobjc-arc -fblocks`，部署目标默认 11.0）：`src/desktop/macos/screenshot.m`（ScreenCaptureKit，弱链接）、`src/recording/macos_recorder.m`、`src/overlay/macos/input.m`、`src/overlay/macos/wizard.m`、`src/permissions.m`，以及两份测试夹具 `tests/fixtures/screencapturekit.m`、`tests/fixtures/ime_input.m`；链接 AVFoundation / VideoToolbox / CoreMedia / CoreVideo / AudioToolbox / CoreGraphics / Foundation。

### 4.4 Android 依赖与构建（`android/app/build.gradle.kts`）

| 项 | 版本 / 值 | 说明 |
| --- | --- | --- |
| 编译环境 | JDK 21、`compileSdk 36`、`minSdk 33`、`targetSdk 36` | `versionCode 2`、`versionName 0.6.0`、`applicationId com.workdive.overlay`（debug 后缀 `.debug`） |
| `android/app/libs/sherpa-onnx-arm64.aar` | 本地 aar（按 1.11.2 API 使用） | SenseVoice 识别 + Silero `Vad` 的 JNI |
| `androidx.core:core-ktx` | 1.15.0 | — |
| `kotlinx-coroutines-android` | 1.9.0 | 协程与 `StateFlow` |
| `okhttp` | 4.12.0 | 模型 HTTP 与模型下载（4 路 Range） |
| 测试 | `junit 4.13.2`、`org.json`、`mockwebserver 4.12.0` | 29 个 JVM 单测 |
| Gradle 任务 | `licenseAssets`、`vadAssets`（`preBuild` 依赖） | 从仓库根 `assets/models/silero-vad/silero_vad.onnx` 同步到 APK `assets/vad/`；许可证同步到 `assets/licenses/` |

内置默认模型为 DeepSeek 官方接口 `https://api.deepseek.com/chat/completions` · `deepseek-chat`，**API 密钥为空**；本机可用不入库的 `android/secrets.properties`（`DEFAULT_MODEL_ENDPOINT` / `DEFAULT_MODEL_ID` / `DEFAULT_MODEL_API_KEY`，留空或缺省即用内置默认）覆盖。

---

## 5. 入口层（桌面）

| 入口 | 代码位置 | 说明 |
| --- | --- | --- |
| CLI | `src/cli/`、`src/main.rs` | clap 定义；全局参数 `--json --config --locale --hud-style --hud-anchor --hud-scale --skin --hud-top-offset`；Linux 另有 `--session x11\|wayland`、`--forget-session` |
| TUI 控制台 | `src/tui/` | `ui` 子命令；首次向导两阶段：① 系统权限（`src/permissions.rs`，macOS 屏幕录制 / 辅助功能 / 输入监控）→ ② 模型配置（语言 → provider / 本地 ACP → 模式与节奏）；四视图 Live / Models / Activity / System |
| MCP 服务 | `src/mcp.rs` | 行分隔 JSON-RPC（stdio），6 个工具；stdout 只由传输层写 |
| 宿主接入 | `src/connect/mod.rs` | 只增删 WorkDive 自己的 MCP 条目：Claude Code（`~/.claude.json`）、Codex（`~/.codex/config.toml`）、OpenCode（`~/.config/opencode/opencode.json`）、Cursor（`~/.cursor/mcp.json`）、Antigravity（`~/.gemini/config/mcp_config.json`）；`claude-code` 别名 `claude`、`opencode` 别名 `open-code`、`antigravity` 别名 `agy` |
| ACP Uplink | `src/daemon/acp.rs`、`uplink.rs` | stdin/stdout JSON-RPC 驱动本机 CLI agent（`claude-agent-acp`、`codex-acp`、`qwen --acp`、`gemini --acp`、`qodercli --acp`）；权限请求转原生确认卡片 |
| HUD / 托盘 | `src/overlay/`、`src/tray/` | 渲染与托盘两套独立 trait，共用 `QuickPanel` 只读视图 |

### 5.1 19 个 CLI 子命令

`config`（show / migrate）、`provider`（list / add / edit / remove / route / test）、`credential`（list / set / remove）、`ui`、`daemon`（run / start / stop / status / logs）、`memory`（list / add / forget / edit / reload）、`session`（status / pause / resume / stop / reset）、`record`（start / stop / status）、`uplink`（list / prompt / cancel / steer / progress）、`connect`、`disconnect`、`usage`、`history`、`self-check`、`run`、`doctor`、`bench`、`mcp`，以及 Linux + `wayland` 特性下的 `register`（KDE 桌面项）。全部支持 `--json`。

### 5.2 MCP 六个工具

| 工具 | 作用 |
| --- | --- |
| `desktop_observe` | 截取排除 HUD 的 JPEG + 显示器几何，可带 `monitor_id`、`max_size`、`roi` |
| `desktop_act` | 提交一个动作或 Update（带观察 envelope）；Guide 阻挡桌面输入，DryRun 返回计划，StepConfirm 与破坏性动作要求本地确认 |
| `overlay_annotate` | 追加 circle/ellipse/box/arrow/line/curve/label（支持多行文字）/formula（LaTeX 数学公式，本地 RaTeX 排版）标注（可带 `color` 与 `fill`，单次最多 64 个）；空列表清空画布；仅 Guide 下可用 |
| `session_status` | 读当前状态与 revision 计数 |
| `session_resume` | 只读检查是否已恢复；不能清除暂停/停止/编辑/待复核 |
| `session_stop` | 停止自动化、释放按住的键鼠、冲刷音频 |

### 5.3 入口层与 daemon 的关系

`main.rs` 先探测本地 IPC：若已有 daemon 在监听则用 `IpcHost` 附着；否则创建进程内 `ControlHandle` 与 `DaemonServer`（不绑定 socket、不托管 uplink）。`workdive daemon run` 是常驻形态；`mcp --headless`、`run --headless`、`mcp --print-config` 跳过 AppKit 初始化（`needs_appkit()`）。

---

## 6. 常驻服务与本地控制层

### 6.1 单写锁与进程模型

- `DesktopClaim::try_acquire(~/.config/workdive/run/runtime.lock)`：进程级建议锁（`try_lock`），同一时刻只允许一个真正操作桌面的进程；锁文件不 unlink，保证 inode 稳定。`dry_run` 及以上模式不抢锁。
- `DaemonServer` 持有 `Resident`：`LocalHost`、`Overlay`、`JsonlLedger`、`watch::Sender<RuntimeSettings>`、`Option<DesktopClaim>`、uplink 路由表、唯一活动 `Job`、托盘句柄、`Watcher`（watch 条件监视）。
- 每个 IPC 请求对应一个 `GrantGuard`，Drop 时自动释放执行授权。

### 6.2 本地 IPC v2

| 项 | 设计 |
| --- | --- |
| 协议版本 | `IPC_PROTOCOL_VERSION = 2`；`#[serde(deny_unknown_fields)]`，请求集合封闭 |
| Unix | `~/.config/workdive/run/workdive.sock`，目录 0700；路径超过 `SUN_LEN`（macOS 100 / Linux 104 字节）时回退到 `$XDG_RUNTIME_DIR/workdive-<hash>/` 或 `/tmp/workdive-<uid>-<hash>/`；连接后校验 `peer_cred().uid()` |
| Windows | 当前 SID 限定的命名管道 `\\.\pipe\workdive-ipc-<sid>` |
| 编码 | 长度前缀 + 一帧 MessagePack 对象，请求上限 1 MiB、响应上限 64 MiB |
| 请求 | `Status`、`StatusCurrent`、`Prompt`、`Observe`、`ObserveRoi`、`ObserveSince`、`Submit`、`Pause`、`Resume`、`Stop`、`ResetSession`、`UpdateSettings(RuntimeSettingsPatch)`、`ReplayHistory`、`MemoryRead/Append/Forget/Reload`、`UplinkList/Prompt/Cancel/Steer/Progress`、`RecordStart/Stop/Status`、`Shutdown` |
| 边界 | 批准与凭证访问永不过 IPC；客户端超时 15 秒，超时返回「结果未知，先查状态」 |

`Host` trait 是入口层看到的统一门面：`status / observe / submit / pause / resume / stop / reset_session`，`LocalHost` 与 `IpcHost` 各自实现。

### 6.3 Control Owner：唯一会话状态写入者

`src/control/owner.rs` 是一个 actor 循环：通过 `Control` 消息通道接收请求，内部用 `Job`（`BoxFuture`）承载慢操作，与输入事件、HUD 事件、IPC 请求并行轮询，前一操作未排空前不接受第二个。

**会话状态机**（`SessionState`，7 个状态）：`Ready → Listening → Running → Paused / Editing / Reviewing / Terminated`。`Editing` 为胶囊内文字输入态（Stop 转为文本编辑接管）；`Reviewing` 为等待本地确认态。
`blocked(state)` 定义为 `Paused | Terminated | Editing | Reviewing` 四种会阻断动作的状态。

**核心子模块**：

| 子模块 | 职责 |
| --- | --- |
| `owner/admission.rs` | 准入判定：坐标是否来自当前帧、是否需要复核、是否触发重复守卫，输出 `Allow / Plan / Review / Block / RepeatBlocked` |
| `owner/authority.rs` | `ExecutionEpoch`（单调递增纪元）+ `GrantOwner`（Voice/Cli/Tui/Mcp/Uplink）+ `GrantLease`；`ProposalOrigin` 绑定 session/epoch/generation/turn，过期授权一律 Nack |
| `owner/dialogue.rs` | Brain 流跨工具调用保持开启；队列上限：`MAX_QUEUED_UPDATES=8`、`MAX_TOTAL_QUEUED=32`、`MAX_PENDING_FEEDBACK=64` |
| `owner/review.rs` | 待复核卡片 `Pending`；`ReviewApproval` 只能由 control 在核实物理 HUD 点击或独占快捷键后铸造 |
| `owner/session.rs` | 回合记录、`require_monitor()`（无物理输入监控则拒绝执行）、历史步骤落账 |
| `owner/feedback.rs` | 动作反馈（Done/失败）回流给发起方与确认者 |
| `gate.rs` | `RepeatGuard`、`ProgressGuard`（连续 3 次无屏幕/焦点进展则暂停）、`destructive()`、`requires_review()`、`recheck()`、`restrict_execution_mode()`（只允许收紧） |
| `motion.rs` | 把已定位目标翻译成后端原语；点击间隔上限；轨迹回放 |
| `instant.rs` | 本地即时命令（不走模型、仍过准入与审查）：`clear` / 滚动（`scroll up\|down [N]`、`page up\|down`、`a page`、`half a page`、`a little`）/ `open <url 或裸域名>` / 浏览器快捷键（`next\|previous tab`、`select all`、`reload`、`back`、`forward`、`find`、`new tab`，仅当前台窗口为浏览器）/ `zoom in\|out` / `press <组合键>` / `type <文本>` / `again`、`a little more`、`another page`（15 s 内重复上次滚动）。`parse_with(text, active_window, last_scroll, now)` 为统一入口；读起来像任务的句子（含连接词、冠词开头、超长）返回 `None` 退回模型 |
| `block.rs` / `work.rs` | 动作块（`Update::Block`，1~16 步，一次提交、连续执行，无需每步模型往返）：仅输入步骤的 fast 块跳过每步截图/校验、只在收尾取一帧；含点按/滚动/拖动的 guarded 块保持逐步截图与校验 |
| `validation.rs` | `Update` 结构校验与归一化 |
| `claim.rs` | `DesktopClaim` 单写锁 |
| `native.rs` / `canvas.rs` | 原生输入原语与标注画布 |

**一次动作的准入链路**（`submit` → `admit` → `execute` → `finish_step`）：

1. `reject()` 校验 `Envelope`（session_id、generation_id、seq、scene_revision、observation_id），过期坐标被拒。
2. 校验动作合法性、`action_block_enabled`（默认开启）、桌面 `capture` / `input_injection` 能力。
3. MCP 调用若无 grant 且动作作用于桌面、而当前有其他 owner 持有 → `Busy(owner)`。
4. `Stop`/`Cancelled` 直接 `interrupt()`；非桌面动作直接执行。
5. 桌面动作经 `SafetyAdmission::decide`：可能返回 `Plan`（dry_run）、`Review`（等本地确认）、`Block`（重复/无进展）。
6. 执行由 `motion` 驱动后端原语，结果经 `gate::recheck` 与 `verify` 角色判定，写入 `ResultMsg` 并记账。

### 6.4 安全门控要点（纵深防御）

| 机制 | 实现位置 | 说明 |
| --- | --- | --- |
| 物理输入接管暂停 | `owner.rs` 输入事件处理 + `MonitorState` | `takeover_pauses` 默认开启（指针属于用户，主动接管立即暂停；死区内的轻微抖动不计，Resume 可恢复）；开启后指针移动超死区或按键立即暂停并释放已按键鼠；`require_monitor()` 在监控不可用时拒绝执行 |
| 急停 | `Stop` / `Update::Ready(Action::Stop)` / 双击 Esc | `interrupt()` 立即终止并回 `Stop` ack；`Esc` 单按暂停、双按终止 |
| 本机确认 | `overlay` 的 `TrustedPresentation` + `owner/review.rs` | 合成输入、MCP、模型都无法铸造 `ReviewApproval`；Wayland 无法确认输入来源时直接 `Unavailable` |
| 执行模式单调收紧 | `ControlConfig::restrict_execution_mode` | 只允许向更严格方向调整，模型更新或客户端 envelope 改不了底线 |
| 重复动作守卫 | `gate::RepeatGuard` | 相同动作连续重复会被 `RepeatBlocked` |
| 无进展守卫 | `gate::ProgressGuard` | 连续 3 次抓屏/焦点无变化 → 暂停 |
| Calm 护栏 | `desktop/driver.rs` + `motion.rs` | Calm 节奏下悬停 300 ms，按下前指针偏移 ≥ 3.0 px 则 `Err(Cancelled)` |
| 预算守卫 | `BudgetGuard` / `SessionMeter` | 每次付费请求前检查累计成本，超限返回 `Unavailable` |
| 凭证隔离 | `config/credentials.rs`、`config/mod.rs` | 配置只存引用（`api_key_env` / `credential_name`），字面量密钥被 `looks_secret()` 拒绝；密钥存 `~/.config/workdive/env`（0600），只从 stdin 写入 |
| 悬浮窗排除 | 各平台抓屏实现 | 截屏时排除 WorkDive 自己的 HUD 窗口 |

**执行模式与节奏**（`src/control/mod.rs`，serde `snake_case`）：

| 枚举 | 取值 | 语义 |
| --- | --- | --- |
| `ExecutionMode` | `standard` / `step_confirm`（别名 `step-confirm`） / `dry_run`（别名 `dry-run`） / `guide` | 标准 / 步步确认 / 空跑预演 / 仅标注不操作 |
| `ActionPacing` | `calm` / `standard` / `fast` | 点击悬停与按住时长：`(300,32)` / `(24,16)` / `(4,4)` ms |

### 6.5 被动条件监视（watch）

`src/daemon/watch.rs`：常驻 worker 持有独立基线，按 `WatchConfig` 周期抓帧比较，送 `decide` 角色判定条件是否成立。配置位于 `[watch]`（`enabled` 默认 `false`、`interval_ms` 默认 2000、`allow_remote` 默认 `false`、`max_calls`、`condition`）。状态 `WatchState`：`Idle / Watching / Matched / LocalOnly / Unavailable`，通过 `DaemonStatus.watch` 暴露给 `session status` 与 HUD。

---

## 7. 五角色推理路由层

### 7.1 角色划分

| 角色 | 职责 | 默认值（零模型可用） | 适配器位置 |
| --- | --- | --- | --- |
| `speech` | 语音转文字或透传实时音频；EOT 静音判定；实时语音模型（Gemini Live / Qwen Omni）走 `passthrough` | `disabled` | `models/speech/`：`openai`（whisper/SenseVoice 转写 + 语音门控）、`local`（进程内 SenseVoice）、`vad`（Silero）、`eot`（EOT 侧车）、`keyword` |
| `brain` | 读目标与截图，规划下一步 | 独立 `run` 必填 | `models/brain/`：openai_compat、anthropic、deepseek、gemini_http、gemini_live、qwen_omni_realtime、ollama、responses、echo |
| `decide` | 快速是/否/选择守卫（可寻址性、风险升级、重排、watch 条件） | `local`（确定性规则） | `models/decider/`：local、openai、ollama、vlx、composite |
| `motor` | 目标 → 指针坐标 | `direct`（直传坐标，零 CUDA） | `models/motor/`：grounding（`openai-grounding`）、dexter（VLA msgpack） |
| `verify` | 动作是否改变了预期屏幕/窗口状态 | `os`（OS 谓词） | `models/verify/`：visual、`os_then_vlx` |

`Brain`、`Motor`、`Verify`、`Speech`、`Decider` 均为 trait；`Motor::run` 是流式的（`Output<MotorEvent>`），不直接注入输入，只产出目标/轨迹，由 `motion.rs` 执行。

### 7.2 配置解析到运行时

```
workdive.toml (version = 1)
   │ AppConfig::from_file            src/config/mod.rs
   ▼
RoutePlan::resolve(app, Catalog::builtin())    src/models/catalog.rs
   │ 每个角色解析成 SpeechPlan / BrainPlan / DecisionPlan / MotorPlan / VerificationPlan
   ▼
RoutePlan::bind(app, CredentialsStore, SessionMeter)   src/models/routing.rs
   │ 注入凭证（env 或 ~/.config/workdive/env）、计费账本、聚合网关
   ▼
ModelBundle  ──►  ControlHandle / DaemonServer
```

- **15 种 provider kind**（`PROVIDER_KINDS`）：`openai-compat`、`openai-responses`、`anthropic`、`deepseek-chat`、`gemini-live`、`gemini-http`、`qwen-omni-realtime`、`ollama`、`sglang-omni`、`systemone`、`openai-decisions`、`openai-transcribe`、`openai-grounding`、`vla-msgpack`、`aggregate`。
- **14 种 wire 协议**（`WireProtocol`）：OpenAiChat、OpenAiResponses、OpenAiRealtime、OpenAiDecisions、OpenAiTranscribe、AnthropicMessages、GeminiHttp、GeminiLive、DashScopeRealtime、OllamaChat、SystemOne、LegacyVlx、VlaMsgpack、Aggregate。
- **20 种引擎预设**（`EnginePresetId`）：OpenAi、OpenAiCompat、Anthropic、DeepSeek、Cerebras、Gemini、Qwen、Ollama、Vllm、VllmOmni、Sglang、SglangOmni、Seppia、Strata、LlamaCpp、OpenCodeSystemOne、LegacyVlx、Dexter、Aggregate、Custom。
- **显式模型 ID**：通用/本地 kind 未写 `model` 直接报配置错误；仅 `deepseek-chat`、`gemini-live`、`qwen-omni-realtime` 保留对齐默认。
- **角色路由**：`RoleRoute::Named(provider)` 或 `WithModel { provider, model }`，一个 provider 可被多个角色复用并各自覆盖模型。
- **v0.3 兼容**：`config/legacy.rs` 自动归一化 `[profiles.*]`；`config/migrate.rs` 提供 diff 预览与 `--apply`（先备份）。

### 7.3 交换层与计费

- `models/exchange/bounded.rs`：短连接 HTTP 共享准入、用量结算、记录分帧；同一账号跨角色共享一个 `Mutex` 串行化计费请求。
- `models/exchange/interactive.rs`：实时 WebSocket（Gemini Live / Qwen Omni）全双工流。
- `models/wire/turn.rs`：EOT 侧车用的音频回合封包与概率解析（`SpeechEotConfig`：`enabled / endpoint / timeout_ms / threshold`）。
- `SessionMeter` + `SpendReservation`：按 provider `Tariff` 估算 micro-USD；`BudgetGuard` 在每次付费尝试前查询。
- 用量/历史写入 `~/.config/workdive/telemetry/usage-YYYY-MM-DD.jsonl` 与 `history-YYYY-MM-DD.jsonl`，由 `workdive usage` / `history` 汇总。

### 7.4 桌面语音与 VAD（v0.6.0 重点）

```
麦克风（cpal / arecord，16 kHz 单声道有符号 PCM）
   │
   ▼
openai.rs 采集管线（Speech::open）
   ├─ VoiceGate::new(use_vad)：speech_vad = "silero"（默认）时尝试 SileroVad::create()，失败回退能量门
   ├─ vad.rs：Silero VAD（sherpa-onnx VoiceActivityDetector，window 512、threshold 0.5、min_speech 0.05 s）
   │    模型 include_bytes! 自 assets/models/silero-vad/silero_vad.onnx（1.8 MB，MIT）
   │    首次解压到 ~/.config/workdive/models/silero-vad/（OnceLock 串行安装）
   ├─ VAD_PREROLL = 400 ms 预卷：保留起始音节；门控只回答「这一块有没有人声」
   ├─ 分段器：early_asr_ms（默认 250）/ min_silence_ms（默认 600）/ min_speech_ms 决定提交时机
   └─ 说话期间每累计 0.5 s 新语音（TALK_PREVIEW_SAMPLES）发 Segment::Preview → SpeechEvent::Partial
        → 胶囊/面板/托盘 tooltip 实时显示；停顿后提交 SpeechEvent::Final
```

- **本地识别引擎选择**（`src/models/speech/mod.rs::bind`）：`speech` 指向回环端点、模型名 `sensevoice` 且本机构建链接 sherpa-onnx（macOS / Windows）时，直接使用 `local::SenseVoice` 进程内识别，不启动 18190 服务、不需要 Python；否则走 `openai::Transcriber` 的 `/audio/transcriptions`（OpenAI 兼容转写接口或 `tools/stt` 脚本）。
- **模型下载策略**（`src/local_stt.rs`）：SenseVoice（228 MB ONNX）首次绑定路由且 `~/.config/workdive/models/sense-voice/` 缺权重时后台自动下载（`auto_download`，单进程一次，失败可重试）；Whisper（539 MB GGUF）只在设置窗口点「下载」或 `WORKDIVE_STT_DOWNLOAD=1 tools/stt/whisper.sh` 时下载。`tools/stt/sensevoice.sh` 与 `whisper.sh` 均优先 ModelScope（国内 CDN），回退 `hf-mirror.com` → `huggingface.co`，4 路并行 Range 下载 + SHA-256 校验。
- **VAD 参数**：`[control] speech_vad = "silero" | "energy"`（默认 `silero`）；`"energy"` 保留原自适应 RMS 门（便于对比与故障排查）。稳态噪声（风扇、空调、键盘）不再触发说话；模型加载失败自动降级，不中断采集。
- 语音预览文本由 `preview()` 截断到 512 字符；`CommandOrigin::ProvisionalSpeech` 不可写入记忆。

---

## 8. 四平台桌面后端

### 8.1 统一契约

`src/desktop/driver.rs` 内部 `Driver` trait 规定后端原语：`monitors / capture / active_window / pointer / move_to / button / wheel / key / type_text / input_events / caps`。
`DesktopCore` 统一负责：观察历史、`observation_id` 递增、合成输入的持有与释放、动作串行化、中断令牌。
`DesktopBackend` 对外暴露观察与执行能力，`Capabilities`（`src/desktop/mod.rs`）显式声明：

```rust
pub struct Capabilities {
    pub capture: bool,
    pub capture_exclusion: bool,
    pub input_injection: bool,
    pub physical_input_monitoring: bool,
    /// Requires proof of physical origin and exclusive chord consumption.
    pub keyboard_confirmation: bool,
    pub intervention: Option<InterventionCapability>,
}
```

### 8.2 各平台实现

| 平台 | 文件 | 采集 | 输入 | 叠加层 |
| --- | --- | --- | --- | --- |
| Linux X11 | `desktop/x11.rs`、`x11/{capture,events,keyboard}` | MIT-SHM（合成回退） | XTest + XI2 监听 | 原生窗口 `overlay/x11.rs` |
| Linux Wayland | `desktop/wayland.rs`、`kwin.rs` | KWin `ScreenShot2` / xdg-desktop-portal ScreenCast / wlroots `grim` | portal RemoteDesktop 虚拟指针 + 物理来源校验 | `overlay/wayland/`（wlr-layer-shell，shm 表面） |
| macOS | `desktop/macos.rs`、`macos/{screen,filter,monitor,objc,protected}` | `ScreenCaptureKit`（`screenshot.m` ObjC 桥），旧系统回退 Quartz | `CGEvent` 注入；`CGPreflight*EventAccess` 权限检查；`IsSecureEventInputEnabled` 检测 | `overlay/macos/`：AppKit 主线程，三面板 + 设置窗口 + 向导，`NSScreen.safeAreaInsets` 安全区 |
| Windows | `desktop/win32.rs`、`win32/{gdi,input,focus,launcher,plan}` | GDI BitBlt | SendInput 类原语，剪贴板输入 CJK | `overlay/win32.rs` 分层窗口（DWM + 每屏 DPI），`tray/win32.rs` 监听 `TaskbarCreated` 恢复 |

`desktop/focus.rs` 与 `win32/focus.rs` 负责动作后的焦点/前台窗口确认，供 `verify` 的 OS 谓词使用。Linux 显示服务器选择由 `src/session.rs` 统一裁决（`resolve / ask / remember`），`platform_desktop`、`doctor`、`platform_overlay` 共用同一结论。`desktop/geometry.rs` 统一物理/归一化坐标换算；`frame.rs` 提供 256×160 亮度签名帧门控、`OsDelta` 与 ROI 对比。

### 8.3 macOS 特别说明

- `build.rs` 仅在 macOS 编译 ObjC 桥（见 §4.3）；链接 AVFoundation / VideoToolbox / CoreMedia / CoreVideo / AudioToolbox / CoreGraphics / Foundation，弱链接 ScreenCaptureKit（部署目标默认 11.0）。
- 权限分三项：屏幕录制（采集）、辅助功能（注入）、输入监控（物理接管暂停依据）；`doctor` 的 `Physical input monitoring` / `Input injection` 对应 `CGPreflightListenEventAccess` / `CGPreflightPostEventAccess`。首次启动由图形向导（`src/overlay/wizard.rs` + `macos/wizard.m`）申请，终端回退路径由 `src/permissions.rs` 申请。
- `needs_appkit()` 决定是否初始化 AppKit：`mcp --print-config`、`mcp --headless`、`run --headless` 不初始化。
- HUD 采用 AppKit 主 run loop 上的三个面板（Pill、Popover、Confirm/ACP 卡片）+ `NSStatusBar` 模板图标托盘；`overlay/macos/wake.rs` 处理唤醒后的重绘；设置窗口 820×640 由 `src/overlay/macos/settings.rs` 托管。
- 胶囊输入法：`input.m` 实现输入法客户端协议，`native.rs` 按渲染出的光标位置定位候选窗，`Editing` 状态下 Esc 交由输入法先消费。
- 胶囊尾部是 Pause/Play 图标按钮（无文字、原地切换、宽度不变），`Space` 同效；说话期间及最后语音后 5 秒显示转写文字与跳动三竖线图标，超时回落 Listening；模型传输/协议错误只结束当前回合并上报错误，不让会话进入 Paused。

---

## 9. 关键数据流

### 9.1 一次用户命令（桌面，文本 / MCP 同构）

```mermaid
sequenceDiagram
  participant U as 用户 / MCP 客户端
  participant O as Control Owner
  participant D as DesktopBackend
  participant B as Brain
  participant M as Motor
  participant V as Verify
  participant H as Overlay

  U->>O: command(text) 或 submit(envelope, update)
  O->>D: observe() 抓帧（排除 HUD）
  D-->>O: Observation(id, 帧, 指针, 窗口)
  O->>H: present_hud(场景/状态)
  O->>B: open(ctx, BrainInput{目标, 截图})
  B-->>O: BrainEvent（工具调用 / 文本）
  O->>O: gate::admission 判定（重复/破坏性/模式）
  alt 需要确认
    O->>H: present_trusted(Confirm 卡片)
    H-->>O: 物理点击 → ReviewApproval
  end
  O->>M: run(goal, 观察流)
  M-->>O: MotorEvent(目标点/轨迹)
  O->>D: 原语执行（move/click/key…，Calm 护栏）
  D-->>O: Receipt
  O->>V: assess(check)
  V-->>O: Verdict
  O-->>U: ResultMsg + 遥测记账
```

### 9.2 桌面语音路径（v0.6.0：Silero VAD 门控）

`workdive run`（或 daemon）→ `speech` 角色打开麦克风采集流 → `VoiceGate` 按 20 ms 分块（`BLOCK = RATE/50 = 320` samples）喂给 Silero VAD 判定是否有声（内部窗长 512、阈值 0.5；模型不可用回退自适应 RMS 能量门；400 ms 预卷保留起始音节）→ 分段器按 `early_asr_ms` / `min_silence_ms`（默认 250 / 600 ms，`min_speech_ms` 默认 100）判定停顿后提交，或达到 30 秒上限强切 → 进程内 SenseVoice 转写为 `SpeechEvent::Partial`（说话期间每 0.5 s 预览，只更新不提交）与 `SpeechEvent::Final`（提交给 Brain）→ `ControlOwner` 派发 Brain 规划、执行；`min_silence_ms` 默认 600 ms，实测一句 1.2 s 语音停顿后约 0.7 s 出 Final。语音预览文字在胶囊/面板/托盘 tooltip 回显。云端转写（`routing.speech` 指向远端 `/audio/transcriptions`）与进程内 SenseVoice 共用同一套 `segments()` / `VoiceGate`（同样受 `speech_vad` 控制）；只有 `passthrough` 实时模型（Gemini Live / Qwen Omni）不经过分段与 VAD，直接转发原始音频。

### 9.3 ACP Uplink 权限流

`workdive uplink prompt <name>` → daemon 为本次作业申请 `GrantOwner::Uplink` 授权（同时只允许一个 `Job`）→ 启动子进程 → 子进程发权限请求 → `AgentPermissionRequest` 交给 `TrustedPresentation::AgentPermission` 卡片 → 只有本地物理操作能批准 → 结果回写 JSON-RPC。

### 9.4 面板内切换模型绑定

面板 Models 行 → 两级 picker（先选角色，再选候选绑定：内置路由或支持该角色的 provider，当前项打勾）→ `PanelAction::SetModel(role, option)` → daemon `save_model_edit` 持久化 → `Control::RebindModels` 让 Owner 原地重建 `ModelBundle`。新绑定缺凭证、处于阻断态或不可路由时自动回滚配置文件；`speech` 通过重绑可启用或关闭，并重新打开/关闭麦克风。`decide` 角色不在面板内，仍由 CLI/TUI 配置。

---

## 10. Android 端设计（v0.6.0）

### 10.1 启动与会话生命周期

- `MainActivity` 单 Activity，8 页：`HOME / GUIDE / SETTINGS / MODEL / SPEECH / NETWORK / TOOLS / LOG`。启动时 `SpeechModel.refresh`，模型未就绪则后台 `SpeechModel.start` 自动下载；显示 `GUIDE` 直到用户完成首次引导（`voice_guided`）。
- 会话入口统一为 `startAgent()`：校验麦克风与无障碍 → 首次请求 `POST_NOTIFICATIONS`（Android 13+）→ `launchAgent()` → `AgentSession.idle(model)` → `AgentService.start(text, voice)`。
- `AgentService` 是前台服务（`foregroundServiceType="microphone"`，通知频道「语音控制」，带「停止」动作）。`onStartCommand` 校正前台类型失败时回退无类型启动；`begin()` 里 `ScreenCapture.start()` 仅检查无障碍绑定，不持任何 projection 令牌。
- 会话协程：文字指令直接 `AgentSession.heard`；语音则 `listenLocally()` → 录像/转写 → 失败给出具体原因（「没有听到说话」「没有听清，请再说一遍」「语音模型未下载…」等）并 `AgentSession.fail`；成功后 `AgentSession.heard(instruction)`（同时把 `status` 复位为「正在查看屏幕…」，避免标题「正在执行」而副文案残留「请说出你的指令…」的 600 ms 窗口）→ 若前台是自身先 `globalHome()` 回到桌面 → `AgentSession.start(model, 8)` + `PhoneAgent(maxSteps=12)` → `finish` 后通知「已完成」并停服务。
- 停止：首页「停止」、通知「停止」或 `AgentService.ACTION_STOP` → 取消协程、`capture.stop()`、`AgentSession.idle()`、移除通知。

### 10.2 语音管线（录音 → VAD → 识别 → 实时转写）

```
AudioRecord(VOICE_RECOGNITION, 16 kHz, mono, PCM16)   VoiceInput.listen()
  │  每块 2048 samples（约 128 ms）
  ├─ 能量：RMS 映射 0..1 驱动波形（voiceBars）
  ├─ 语音判定：VoiceVad.isSpeech(pcm, read)（Silero VAD，assets/vad/silero_vad.onnx）
  │     失败/不可用时回退 rms > SILENCE_RMS(0.012)
  ├─ 断句（stopReason）：
  │     起始静音 > 6 s（START_TIMEOUT_MS）→「没有听到说话」
  │     说话后静音 > 900 ms（END_SILENCE_MS）→ 结束
  │     单句 > 15 s（MAX_UTTERANCE_MS）→ 硬停
  ├─ 前补 200 ms 静音、尾补 300 ms 静音
  ├─ 临时字幕（后台线程 wd-partial-asr）：
  │     检测到说话且录音满 350 ms 首次，之后每 500 ms 一次；
  │     取最近 7 s 音频（PARTIAL_WINDOW_MS）交 LocalAsr.transcribe；
  │     解码忙则跳过本次；文字未变化不重复回调；
  │     结果经 onPartial → AgentSession.transcript() → 首页「听到：…」+ 通知「正在识别：…」
  └─ 终稿：整段 collected 交 LocalAsr.transcribe → Result → AgentSession.heard → 「指令：…」
```

- **识别器加载与打开麦克风并行**：`LocalAsr.isReady()` 为真但识别器未加载时，先起 `wd-asr-load` 线程加载（228 MB 读取约 2–3 s），录音立即开始，开头几个字不被吞；`LocalAsr.recognizer()` 为 `@Synchronized`，`transcribe()` 用 `decodeLock` 串行，临时解码与终稿解码不互相踩踏；`VoiceInput` 用 `Scheduled` 解码线程与 `AtomicBoolean busy/closed` 控制并发与退出。
- **状态机衔接**：`AgentSession` 的 `running/listening/transcript/instruction/level/status/result/error` 通过 `StateFlow` 驱动首页重绘；听写期间 `MainActivity` 以 300 ms 节流做 `quiet` 重绘，不播放淡入动画；`transcript()` 不再把电平归零，波形不闪。
- **模型下载**（`SpeechModel.kt`）：`Missing / Downloading(done,total) / Ready / Failed(reason)`；`SOURCES` 依次为 ModelScope（`pengzhendong/sherpa-onnx-sense-voice-zh-en-ja-ko-yue`，国内 CDN）、`hf-mirror.com`、`huggingface.co`；`model.int8.onnx`（239,233,841 B）用 4 路并发 HTTP Range（每段 59,808,461 B）下到 `.part`，任一失败回退单流断点续传；`tokens.txt`（315,894 B）单流；大小与 SHA-256（`c71f0ce0…` / `f449eb28…`）校验通过后原子改名到 `files/asr/sherpa-onnx-sense-voice-…/`。可暂停（保留 `.part`）、删除、重试。
- **诊断**（`VoiceTest.kt`）：内置 `assets/asr/sample-zh.wav` 直接送入 `LocalAsr.transcribe`，把「模型/引擎问题」与「麦克风没收到声音」分开；设置页 TOOLS 还提供模拟听写（驱动首页听写界面）、「保存当前画面」、「防截屏测试」（`SecureTestActivity`）、中文输入测试与最近日志。

### 10.3 截图：无障碍 `takeScreenshot()`，无授权弹窗

- 服务配置 `res/xml/accessibility_service_config.xml` 声明 `android:canTakeScreenshot="true"`；`WorkDiveAccessibilityService.screenshot()`（API 31+，本项目 minSdk 33）调用 `takeScreenshot(Display.DEFAULT_DISPLAY, executor, TakeScreenshotCallback)`，把 `ScreenshotResult.hardwareBuffer` wrap 成 ARGB_8888 Bitmap 并关闭 buffer，`CountDownLatch` 等 4 s；`executor` 用单线程 `wd-screenshot` 并在返回时 `shutdown`。
- `ScreenCapture.capture()`：先取整屏，失败时等 350 ms 重试一次（系统限频约 1 s 1 张），仍失败沿用上一帧 `last`；按 `Geometry.current(context)`（`videoW/videoH` 长边 ≤1056、16 像素对齐）缩放到模型预算尺寸；`stop()` 清空缓存。`saveSnapshot(context)` 静态方法保存 JPEG 到 `Android/data/<包名>/files/captures/workdive_<ts>.jpg`，仅诊断页使用。
- 已移除：`MediaProjection` / `VirtualDisplay` / `ImageReader`、`onActivityResult` 录屏授权、`mediaProjection` 前台服务类型、`FOREGROUND_SERVICE_MEDIA_PROJECTION` / `CAPTURE_VIDEO_OUTPUT` 权限、`single_app`「共享范围」设置项与 `Step.CANCELLED`。
- 系统边界：`FLAG_SECURE` 窗口（支付、隐私、锁屏）截不到内容；屏幕关闭时截不到；`takeScreenshot` 限频约 1 秒 1 张（已有 350 ms 重试）。

### 10.4 PhoneAgent：截图 + 函数调用循环

- 请求：`POST <endpoint>`，OpenAI 兼容 `chat/completions`，`temperature=0.2`、`max_tokens=1024`、`stream=false`，附带 `tools` 与 `tool_choice="auto"`；`ChatClient` 用 OkHttp，UA `workdive/0.6.0-android`，支持可选 HTTP 代理（`http_proxy` 预置项，默认无）。
- 循环结构：首条用户消息带截图；每轮模型回复若含 `tool_calls`，逐个执行（每步 `onStep(step, "执行：<name>")` 回调首页与通知）并追加 `role=tool` 结果；一批工具后追加新截图与「当前屏幕：」和「前台应用：<包名>」提示；同一批次签名重复 2 次（即第 3 次出现）直接停止并返回已有文本或「界面没有响应，已停止」；最多 12 步（`AgentService` 传 `maxSteps=12`；默认 8），到达上限返回已有文本或「达到最大步数」。
- **7 个工具**（坐标一律为截图像素，左上 0,0，经 `Geometry.toPhysicalX/Y` 换算并夹取）：

| 工具 | 参数 | 行为 |
| --- | --- | --- |
| `tap` | `x, y` | 点按，注入时长 60 ms |
| `long_press` | `x, y, ms` | 长按 300–3000 ms（默认 650） |
| `swipe` | `x1, y1, x2, y2, ms` | 80–2000 ms（默认 300），10 段插值 |
| `input_text` | `text` | 输入法连接 `commitText` 优先，节点 `ACTION_SET_TEXT` / `ACTION_PASTE` 回退 |
| `press_key` | `key` | `back/esc/escape`、`home`、`recents/recent/overview`、`notifications`、`enter/return`、`backspace/delete` |
| `open_app` | `app`（或 `name`/`package`） | 包名 / 精确名称 / 唯一部分匹配 / 内置常用映射（设置、相机等） |
| `scroll` | `direction=up\|down`、`distance` | 沿屏幕中线滑动，默认距离 = 截图高度 35%，260 ms |

- **安全与守卫**：自身界面在前台时，`tap/long_press/swipe/scroll/press_key` 一律拒绝并返回 `error=own_screen` 的说明（防止模型点到应用内停止按钮），`input_text`、`open_app` 不受限；指令提到 WorkDive 时，执行后回到自身前台即结束本轮；开始前若前台是自身先 `globalHome()`；无障碍服务未绑定时最多等 3 s 再判定失败。
- 截图编码：`userMessage` 以 `data:image/jpeg;base64` 内联图片，`encodeJpeg` 缩到长边 ≤1024、质量 70。

### 10.5 权限、配置与界面

- 权限：`RECORD_AUDIO`（语音）、`POST_NOTIFICATIONS`（前台服务通知）、无障碍服务（注入 + 截图 + 服务绑定）、`INTERNET`、`ACCESS_NETWORK_STATE`、`WAKE_LOCK`。无需悬浮窗权限，不再申请 `MediaProjection`。
- 模型配置（`ModelConfigStore` / `ModelConfig`）：接口地址须为 http/https 且不许内嵌凭据/查询串；模型 ID ≤120；API 密钥 ≤512 且不含空白/控制字符；密钥只存应用私有 `SharedPreferences`、不回显、不写日志；「测试连接」用 `max_tokens=8` 最小请求；错误提示区分 401 / 403 / 404 / 429 / 超时 / 网络。
- 界面页：首页（状态标题、品牌标记、实时文字、结果、一体式输入框+执行胶囊、语音指令/停止）；首次引导（说明 + 当前模型 + 修改入口 + 开启语音控制）；设置（使用偏好：模型配置、语音识别、语音控制、重看新手引导；系统权限：麦克风、无障碍服务、通知；高级：网络、诊断与测试）；模型配置；语音识别（状态、进度条、MB 数、下载/重试/暂停/删除）；网络（可选 HTTP 代理）；诊断与测试；最近日志。
- 日志与隐私：`OverlayLog` 写 `files/logs/session.log`，脱敏 `lastRedactedSecret`；`files/` 为应用私有目录，模型与日志不离开本机；截图仅内存送模型，只有手动「保存当前画面」才落盘。

---

## 11. 数据与文件布局

```
~/.config/workdive/            (0700)
├── workdive.toml              配置 v1
├── workdive.toml.lock         写回锁
├── env                        (0600) 凭证存储，key=value
├── run/
│   ├── runtime.lock           单写桌面锁 DesktopClaim
│   ├── workdive.sock          Unix IPC v2（超长路径时落到 XDG_RUNTIME_DIR 或 /tmp）
│   └── daemon.log
├── models/
│   ├── silero-vad/silero_vad.onnx   （1.8 MB，首次使用从二进制内置字节解出）
│   └── sense-voice/            model.int8.onnx + tokens.txt（228 MB，自动下载）
├── recordings/                本地录屏输出（默认，可在 recording.output_dir 覆盖）
├── skins/                     伴侣皮肤清单与素材
├── telemetry/
│   ├── usage-YYYY-MM-DD.jsonl
│   └── history-YYYY-MM-DD.jsonl
└── memory/                    私有 profile 记忆
```

Agent 自身目录（`~/.workdive/`，与配置目录分开；首次运行时把仓库模板复制进来，之后以操作者修改为准）：

```
~/.workdive/                   (0700)
├── AGENTS.md                  「在这个项目里怎么工作」——身份/工作方式/边界/记忆/协作/何时用 skill
├── PROMPT.md                  角色、任务理解、输出格式（结论 → 依据 → 下一步）
├── TOOLS.md                   工具清单（brain 22 / MCP 6 / 内部角色 / 即时命令），与代码对齐由测试守住
├── skills/
│   └── <name>/SKILL.md        front matter: name + description（触发条件），正文为执行步骤
└── workspace/
    └── YYYY/MM/DD/HHMM-<短名>/  每次有实际任务建一个（一次性即时命令不建）
        ├── session.jsonl      对话与动作流水（user / assistant / tool）
        ├── run.md             可读摘要（由 session.jsonl 重建）
        └── artifacts/         产物目录
```

`AGENTS.md` / `PROMPT.md` 在系统提示里叠加到既有参考行之前（不替换原有 memory / 会话摘要），`TOOLS.md` 只发指针（工具 schema 仍随请求下发）。

**配置结构**（`[ui]`、`[recording]`、`[watch]`、`[control].speech_eot` 与 `speech_vad` 为当前需要关注的段落）：

```toml
[ui]
locale = "zh-CN"          # en / zh-cn / ja / ko / es / pt-br / ru
skin = "default"
motion_trail = false
hud_anchor = "top-right"  # top-left | top-right | middle-left | middle-right | bottom-left | bottom-right
# 可选：鼠标拖动胶囊或微伴侣后的自由位置（物理像素，相对工作区原点）
# hud_position = { x = 312, y = 228 }
hud_style = "pill"        # pill | companion | tray-only
onboarding_completed = true

[control]
execution_mode = "standard"   # standard | step_confirm | dry_run | guide
pacing = "standard"           # calm | standard | fast
speech_vad = "silero"         # silero | energy
min_silence_ms = 600
early_asr_ms = 250
takeover_pauses = true

[recording]
include_hud = true        # 可选 output_dir / max_disk_mb
```

Android 端数据目录（`filesDir`，应用私有）：

```
files/
├── asr/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17/
│   ├── model.int8.onnx         239,233,841 B（安装后自动下载）
│   └── tokens.txt              315,894 B
├── logs/session.log            持久会话日志
└── profileInstalled
Android/data/com.workdive.overlay/files/captures/   仅诊断页手动保存的截图
```

---

## 12. 扩展点

| 需求 | 落点 |
| --- | --- |
| 新增模型协议 | `src/models/catalog.rs`（`WireProtocol` / `EnginePresetId`）、`models/brain/`、`models/exchange/` |
| 新增 Decide / Verify 后端 | `models/decider/`、`models/verify/` |
| 新增 Motor / Grounding | `models/motor/`（`grounding/`、`dexter/`） |
| 新增或调整语音 VAD / 语音门控 | `models/speech/vad.rs`、`models/speech/openai.rs`（`VoiceGate`）、`models/speech/local.rs` |
| 新增桌面后端 | 实现 `desktop/driver.rs` 的 `Driver` + `desktop/mod.rs` 的 `DesktopBackend` |
| 新增 HUD 平台 | 实现 `overlay/mod.rs` 的 `Overlay` trait（含 `set_hud_position`） |
| 改安全门控 | `control/owner.rs`、`owner/admission.rs`、`gate.rs`、`motion.rs` |
| 新增 CLI / TUI 视图 | `src/cli/`、`src/tui/`（`Tab` 枚举） |
| 新增接入宿主 | `src/connect/mod.rs` 的 `HostKind` |
| 新增语言 | `src/i18n/catalog.rs` 的 `Locale` 与 `MsgKey` 各语种列（7 语种） |
| 新增录屏后端 | 实现 `recording/mod.rs` 的 `RecordingBackend` / `ActiveRecordingSession` |
| 新增 Android 代理工具 | `PhoneAgent.kt` 的 `tools` 声明 + `execute()` +（必要时）`InputBackend.kt` 新原语 |
| 新增 Android 页面 | `MainActivity.kt` 的 `Page` 枚举 + `show()` 路由 + `ui/SettingsPage.kt` |
| 调整 Android 截图/语音 | `service/ScreenCapture.kt`、`input/WorkDiveAccessibilityService.screenshot()`、`voice/VoiceInput.kt`、`voice/VoiceVad.kt` |

---

## 13. 质量保障

| 维度 | 数据 |
| --- | --- |
| 代码规模 | 桌面 `src/` 197 个 `.rs` 文件 / 106,078 行（含内联测试）；Android `src/main/java` 23 个 `.kt` 文件 / 4,150 行 |
| 测试 | Rust：`tests/` 40 个集成测试文件 + `src/` 内联，测试函数合计 1,427 个（`tests/` 943 + `src/` 484）；Android JVM 单测 6 个文件 / 29 个 `@Test` |
| 依赖 | `Cargo.lock` 421 个包，`--locked` 构建 |
| 原生夹具 | macOS 用 `tests/fixtures/screencapturekit.m`、`ime_input.m` 假桥接做无权限单测；`tests/fixtures/tls/` 自签 CA 信任夹具 |
| 实机验证 | 桌面：Linux X11（i9-14900KF + RTX 4090）、Linux KWin Wayland、macOS Apple M4、Windows 10/11；Android：vivo V2548A（Android 16）验证过 0.5.5（无障碍截图无弹窗）、0.5.6（安装后自动下载模型）、0.5.8/0.5.9（实时转写 + Silero/RMS 回退） |
| 最近验证点 | 实时转写：说话中约每 0.4 s 更新「听到：…」，停顿 900 ms 后「指令：…」并执行；静音超时提示「没有听到说话」且不产生临时解码；Silero VAD 单测覆盖真实中文样本（`sample-zh.wav`）的检出/静音/`reset()` |

---

## 14. 文档与代码差异说明

2026-12-22 初版列出的 5 条差异（执行模式写成三种、节奏 `quick`、HUD 枚举下划线写法、「6 语种」、`register` 被写成通用子命令）在本版已逐条按代码修正：

- 执行模式为 `standard / step_confirm / dry_run / guide` 四种；节奏为 `calm / standard / fast` 三种；
- `[ui]` 的 `hud_style` / `hud_anchor` 及 `[control].speech_vad` 均为 serde 转换后的 `kebab-case` / `snake_case` 字面量（`tray-only`、`top-right`、`silero`）；
- 语种为 7 种（en / zh-cn / ja / ko / es / pt-br / ru）；
- `register` 仅 `cfg(all(target_os="linux", feature="wayland"))` 编译；
- 早期的 Python GPU worker 目录 `engine/` 已并入 `src/models/`（`models/motor/dexter`、`models/motor/grounding`、`models/decider/vlx.rs`），仓库内不再有独立 `engine/` 目录；`docs/benchmarks.md` 与 `docs/architecture.md` 中的旧引用已同步。

其余需要读者知道的运行期注意事项：

- `doctor` 对 provider 的连通探测发无鉴权 `GET <endpoint>`（`src/diagnostics.rs`），对只接受 POST 的网关会返回 HTTP 404/500，即使实际 POST 调用正常；判断 provider 是否可用应以实际会话、`provider test` 或 POST 探测为准。
- Android 的 `takeScreenshot()` 被系统限频（约 1 秒 1 张），`FLAG_SECURE` 页面与锁屏不可截取；这是系统边界，应用侧不绕过。
- `docs/i18n/README.*.md` 与 `README.zh-CN.md` 同 `README.md` 保持同步（日/韩/西/葡/俄），由 `tests/readme_i18n_suite.rs` 校验结构、版本与链接一致。

---

## 15. 一句话总结

WorkDive 的架构核心是**把「决策」和「执行权」彻底分开**：模型（Brain/Decide/Motor/Verify/Speech）只产出建议、文本与坐标，真正碰桌面的只有 `Control Owner` 一个写入者，受 `DesktopClaim`、`ExecutionEpoch/Grant`、物理输入监控、本地 Confirm 卡片和 `Calm` 护栏五道锁约束。界面全部用 Rust 自绘（tiny-skia + cosmic-text 画像素，AppKit `NSPanel` / X11 / Win32 / layer-shell 只做窗口壳，ratatui 承担终端控制台），四平台差异由 `DesktopBackend` 与 `Overlay` 两组 trait 吸收，入口差异由 `Host` trait 吸收；v0.5–v0.6 把进程内 SenseVoice + Silero VAD、自动化模型下载、无弹窗无障碍截图与边说边出字的实时转写收进了同一套设计与同一条语音链路，Android 端以独立 Kotlin 应用复刻了同一套「输入 → 规划 → 操作 → 守卫」思想。
