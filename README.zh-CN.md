<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/workdive-logo-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/workdive-logo-light.png">
  <img alt="WorkDive" src="assets/workdive-logo-light.png" width="300">
</picture>

# WorkDive

**原生 Rust 跨平台桌面控制代理 + Android 端应用。**
**语音或文字下达指令，任意模型规划，本机安全门控兜底；物理键鼠即时接管，高危操作本地确认。**

<p>
  <a href="README.md">English</a> |
  简体中文 |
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
  <a href="skills/workdive/SKILL.md"><img alt="支持 WorkBuddy、DeepSeek Harness、OpenCode" src="https://img.shields.io/badge/works%20with-WorkBuddy%20|%20DeepSeek%20Harness%20|%20OpenCode-111214?style=flat-square"></a>
</p>

<img alt="WorkDive v0.7.32 概览：桌面代理与 Android 端共用一个引擎" src="assets/workdive-overview.png" width="880">

<img alt="WorkDive v0.7.32 架构：桌面运行时与 Android 端代理路径" src="assets/workdive-architecture.png" width="880">

<sub>上图：桌面代理与 Android 端共用一个引擎（v0.7.32）。下图：三层信任边界——入口层、带 Confirm 门控的本地单写者运行时，以及各平台后端；Android 端以无障碍截图替代屏幕共享授权弹窗。</sub>

</div>

WorkDive 是一个本地运行的桌面控制代理：把语音或文字指令交给任意大模型规划，由本机执行截屏、键鼠操作与屏幕标注，并用一层独立于模型的本地安全门控兜底——不依赖 Electron，零 CUDA 也能跑通默认路径。除 Linux / macOS / Windows 桌面端外，仓库还包含独立的 **Android 端**（Kotlin，进程内语音识别 + 无障碍注入）。

---

## 目录

- [核心能力](#核心能力)
- [系统架构](#系统架构)
- [功能详解](#功能详解)
- [Android 端](#android-端)
- [快速开始](#快速开始)
- [配置](#配置)
- [安全与数据边界](#安全与数据边界)
- [目录结构](#目录结构)
- [构建与测试](#构建与测试)
- [界面截图](#界面截图)
- [任务执行时间实测](#任务执行时间实测)
- [平台实测](#平台实测)
- [对比 OpenAI Skydive](#对比-openai-skydive)
- [文档与社区](#文档与社区)

---

## 核心能力

| 能力 | 说明 |
| --- | --- |
| **多模型、五角色可换** | `Speech / Brain / Decide / Motor / Verify` 五个角色独立配置；仅 `Brain` 必填，默认 `decide=local`、`motor=direct`、`verify=os` 零 CUDA 运行。 |
| **单二进制、无 Electron** | 全部界面用 Rust 自绘（tiny-skia + cosmic-text），平台原生窗口只做壳；当前 macOS release 单文件约 30 MB（含进程内 SenseVoice 运行库，模型权重另行下载）。 |
| **本地安全门控** | 执行模式（`standard` / `step_confirm` / `dry_run` / `guide`）、动作节奏（`calm` / `standard` / `fast`）、本地 `Confirm` 卡片、重复动作与无进展守卫、会话预算上限。 |
| **语音交互** | 本地语音识别：macOS / Windows 构建接入进程内 SenseVoice（sherpa-onnx，不依赖 Python，按停顿分段提交）；Linux 或未安装模型时回退到 `tools/stt` 本地识别脚本（whisper.cpp / SenseVoice），也可直接用任意 OpenAI 兼容转写接口；实时语音模型（Gemini Live / Qwen Omni）走 `passthrough`。 |
| **多入口共享一套控制** | `workdive ui` 终端控制台、18 个桌面端 CLI 子命令 + Linux Wayland 的 `register`（全部支持 `--json`）、MCP 服务（6 个桌面工具）、本地 ACP Uplink、原生 HUD 与托盘，全部通过同一 `Host` / daemon IPC 操作。 |
| **四平台桌面后端** | Linux X11、Linux Wayland（KWin / wlroots）、macOS（ScreenCaptureKit + CGEvent + AppKit）、Windows（GDI + SendInput + 分层 HUD）。 |
| **Android 端** | 手机上独立运行：本地 SenseVoice 识别指令 → 截图 + 工具调用循环 → 无障碍服务注入触控/文字。 |

---

## 系统架构

<img alt="WorkDive 系统架构：一条指令，三层信任边界（桌面运行时与 Android 端）" src="assets/workdive-architecture.png" width="880">

<sub>一条指令、三层信任边界——入口不碰键盘，模型不碰桌面，只有本地运行时操作设备，且随时可以手动停下。左侧为桌面运行时（单一 Rust 二进制：daemon + HUD + CLI），右侧为 Android 端（Kotlin：前台服务 + 无障碍注入，无屏幕共享弹窗）。</sub>

---

## 功能详解

### 1. 入口与使用方式

| 入口 | 启动方式 | 功能 |
| --- | --- | --- |
| **终端控制台** | `workdive ui` | 首次两阶段向导（系统权限 → 模型配置）；四视图 `Live` / `Models` / `Activity` / `System`；7 语种。 |
| **直接会话** | `workdive run [--prompt TEXT] [--text-only] [--headless]` | 文本或语音控制桌面；自动预热本地语音识别；`quit` 退出。 |
| **Coding Agent (MCP)** | `workdive connect claude-code`（`codex` / `opencode` / `cursor` / `antigravity`） | 只增删 WorkDive 自己的 MCP 条目，不改动现有 provider 配置；注册后暴露 6 个工具。 |
| **本地 ACP Uplink** | `workdive uplink list / prompt / cancel / steer / progress` | 驱动本机 CLI agent（`claude-agent-acp`、`codex-acp`、`qwen --acp`、`gemini --acp`、`qodercli --acp`），权限请求转本地确认卡片。 |
| **常驻守护** | `workdive daemon run / start / stop / status / logs` | 单写后台进程，占住桌面会话与 IPC；多入口附着到同一控制权。 |
| **原生 HUD / 托盘** | 打开 `WorkDive.app` 或 `daemon run` | 胶囊（Pill）/ 伴侣（Companion）/ 仅托盘（Tray-only）三种样式；面板内可切模型、切样式、暂停/恢复、录屏、退出。 |

**18 个通用 CLI 子命令**：`config`、`provider`、`credential`、`ui`、`daemon`、`memory`、`session`、`record`、`uplink`、`connect`、`disconnect`、`usage`、`history`、`self-check`、`run`、`doctor`、`bench`、`mcp`；Linux + `wayland` 特性下另有 `register`（共 19 个）。全部支持 `--json`。

**MCP 六个工具**：

| 工具 | 作用 |
| --- | --- |
| `desktop_observe` | 截取排除 HUD 的 JPEG + 显示器几何；支持 `monitor_id`、`max_size`、`roi`、`since_observation_id`。 |
| `desktop_act` | 提交一个动作、Update 或受门控的 `workflow`（1–12 步，每步单独准入，可选 `checkpoints` 检查点）；`return_observation` 附带执行后的整屏帧。`guide` 阻断桌面输入，`dry_run` 只返回计划，`step_confirm` 与破坏性动作要求本地确认。 |
| `overlay_annotate` | 追加最多 64 个图形：`circle`、`ellipse`、`box`、`arrow`、`line`、`curve`（2–64 个点的平滑样条曲线）、`label`（多行文字）、`formula`（LaTeX 数学公式，本地用 RaTeX 排版），每个可带可选 `color`（`ink`/`red`/`orange`/`yellow`/`green`/`blue`/`purple`/`pink`/`brown`/`white`/`black`/`grey`/`cyan`）与 `fill` 半透明填充；空列表清空画布；仅 `guide` 下可用。 |
| `session_status` | 读取当前会话状态与版本计数。 |
| `session_resume` | 只读检查是否已恢复；不能清除暂停、停止、编辑或待复核。 |
| `session_stop` | 停止自动化、释放按住的键鼠、冲刷音频。 |

### 2. 控制核心与安全门控

- **单写者**：`DesktopClaim` 对 `~/.config/workdive/run/runtime.lock` 加进程级建议锁，同一时刻只有一个进程真正操作桌面；`Control Owner` 是会话状态的唯一写入者，其他入口只发消息。
- **会话状态机**：`Ready → Listening → Running → Paused / Editing / Reviewing / Terminated`。`Editing` 为 HUD 内文字输入态，`Reviewing` 为等待本地确认态。
- **执行模式**（`[control].execution_mode`）：
  - `standard`（默认）：常规动作直接执行，高危动作停在本地 `Confirm` 卡片。
  - `step_confirm`：每个动作执行前都需本地确认。
  - `dry_run`：只生成执行计划，不实际注入输入。
  - `guide`：只允许屏幕标注，阻断一切桌面输入。
- **动作节奏**（`[control].pacing`）：`calm`（悬停 300 ms，按下前指针偏移 ≥ 3 px 则取消）/ `standard` / `fast`。
- **物理输入接管**（`[control].takeover_pauses = true`，默认开启）：指针属于用户，鼠标移动超死区或任意按键立即暂停会话并释放已按住的输入；死区内的轻微抖动不计，Resume 可恢复。设为 `false` 时偶发输入不打断；`Esc` 与 Stop 按钮始终有效。
- **即时停止**：单击 `Esc` 暂停，双击 `Esc` 立即终止（`Terminated`）；HUD 尾部暂停/播放按钮或 `Space` 切换暂停/恢复。
- **本地确认**：高危操作停在 `Confirm` 卡片，只有物理点击或独占快捷键能批准；MCP、合成事件与模型自身都无法代批。Wayland 下后端无法验证输入来源时直接返回 `Unavailable`（fail-closed）。
- **守卫**：`RepeatGuard` 拦截连续重复动作，`ProgressGuard` 在连续 3 次无画面/焦点进展时暂停，`SessionMeter` + `BudgetGuard` 在付费调用前拦截超额会话。
- **悬浮窗排除**：抓屏时排除 WorkDive 自身的 HUD 窗口。

### 3. 五角色推理路由

| 角色 | 职责 | 默认值（零模型可用） |
| --- | --- | --- |
| `speech` | 语音转文字，或实时语音模型的音频透传 | `disabled`（实时模型用 `passthrough`） |
| `brain` | 读目标与截图，规划下一步 | 无配置时默认 **DeepSeek 官方 API**（`deepseek-chat`，密钥读 `DEEPSEEK_API_KEY`） |
| `decide` | 快速是/否/选择守卫（可寻址性、风险升级、watch 条件） | `local`（内置确定性规则） |
| `motor` | 目标 → 指针坐标 | `direct`（直传坐标，零 CUDA） |
| `verify` | 动作是否改变预期画面/窗口状态 | `os`（即时 OS 谓词，零 CUDA） |

- **15 种 provider kind**：`openai-compat`、`openai-responses`、`anthropic`、`deepseek-chat`、`gemini-live`、`gemini-http`、`qwen-omni-realtime`、`ollama`、`sglang-omni`、`systemone`、`openai-decisions`、`openai-transcribe`、`openai-grounding`、`vla-msgpack`、`aggregate`。
- **显式模型 ID**：通用/本地 kind 未写 `model` 直接报配置错误；仅 `deepseek-chat`、`gemini-live`、`qwen-omni-realtime` 保留对齐默认。
- **角色复用**：一个 provider 可被多个角色共用，角色内可覆盖 `model`。
- **凭证隔离**：配置只存引用（`api_key_env` / `credential_name`），字面量密钥会被拒绝；密钥存 `~/.config/workdive/env`（0600），仅经 stdin 写入。
- **计费与遥测**：按 provider 单价估算 micro-USD，写入按日切分的 `usage-*.jsonl` / `history-*.jsonl`。

### 4. 四平台桌面后端

| 平台 | 抓屏 | 输入注入 | 叠加层（HUD） |
| --- | --- | --- | --- |
| **Linux X11** | MIT-SHM（回退合成） | XTest + XI2 监听 | 原生窗口，`overlay/x11.rs` |
| **Linux Wayland** | KWin `ScreenShot2` / portal ScreenCast / wlroots `grim` | portal RemoteDesktop 虚拟指针；物理来源可验证时才允许确认 | `wlr-layer-shell`（`overlay/wayland/`） |
| **macOS** | ScreenCaptureKit（旧系统回退 Quartz） | CGEvent 注入，`CGPreflight*` 权限检查 | AppKit `NSPanel` 三面板，安全区适配 |
| **Windows** | GDI BitBlt | SendInput + 剪贴板输入 CJK | 分层窗口（DWM，100% / 150% DPI），托盘 `TaskbarCreated` 恢复 |

macOS 需要三项系统权限：**屏幕录制、辅助功能、输入监控**；首次启动由图形向导逐项申请。HUD 支持自动缩放（0.5–3.0）、六个停靠锚点、刘海避让 `--hud-top-offset`，胶囊与伴侣可拖动到任意位置并持久化 `ui.hud_position`。

---

## Android 端

仓库的 `android/` 是独立可安装的 Android 应用（Kotlin，包名 `com.workdive.overlay`，`minSdk 33` / `targetSdk 36`），不依赖桌面端守护进程。

```
麦克风（语音指令） ──► Silero VAD 语音门（APK assets/vad） ──► 本地 SenseVoice（sherpa-onnx，进程内）
文字输入框 / 执行胶囊 ──────────────────────────────────────────┤ 识别出文字指令
                                                                ▼
                            AgentService（前台服务，microphone 类型）
                                                                │
            ScreenCapture（无障碍 takeScreenshot() → Bitmap，长边 ≤1056）
                                                                │
            PhoneAgent（OpenAI 兼容 Chat Completions 函数调用循环，7 个工具，≤12 步）
                                                                │  tap / long_press / swipe / input_text / press_key / open_app / scroll
                                                                ▼
            InputBackend（AccessibilityService 注入触控与文字）
```

- **边说边出字**：`VoiceInput` 在后台线程每 500 ms 对最近 7 秒音频做一次临时解码（检测到说话后 350 ms 首次触发），首页实时显示「听到：…」；停顿 900 ms 后由最终整句转写覆盖为「指令：…」并开始执行。
- **VAD**：内置 Silero VAD 模型（1.8 MB，MIT，`assets/models/silero-vad/silero_vad.onnx` 经 Gradle `vadAssets` 打进 APK `assets/vad/`）判定是否有人声；探测模型不可用时回退 RMS 阈值。
- **本机语音识别**：SenseVoice-Small int8 模型（约 228 MB）**不随 APK 打包**；首次启动后自动在后台从魔搭 ModelScope（国内 CDN）下载，失败回退镜像源，4 路并发 HTTP Range + 断点续传 + SHA-256 校验，完成后加载 sherpa-onnx；「设置 → 语音识别」可看进度、暂停/重试/删除。
- **无授权弹窗截图**：截图走 `AccessibilityService.takeScreenshot()`（API 31+，`canTakeScreenshot="true"`），不弹 MediaProjection 屏幕共享授权框、无录屏提示条；被系统限频时等 350 ms 重试一次。`FLAG_SECURE` 窗口截不到内容。
- **模型**：默认指向 DeepSeek 官方接口（`https://api.deepseek.com/chat/completions` · `deepseek-chat`），**API 密钥默认为空**，需在「设置 → 模型配置」填写自己的密钥（同时可改接口地址、模型 ID，并为接口连接配置可选 HTTP 代理）。
- **诊断**：「设置 → 诊断与测试」提供内置示例音频的本地识别自测与日志，便于区分“模型问题”与“麦克风问题”。
- **权限**：麦克风 + 无障碍服务（手势、文字、截图能力）+ 通知；无需悬浮窗权限，也无需屏幕共享授权。
- **防自触**：Agent 运行期间禁止点击 WorkDive 自身界面（避免点到停止按钮），并跳过状态栏与导航栏。

构建与单测（JDK 21 + Android SDK `platforms;android-36` + `build-tools;36.0.0`）：

```sh
cd android
export JAVA_HOME=$(/usr/libexec/java_home -v 21)   # 或系统 JDK 21 路径
./gradlew --no-daemon testDebugUnitTest assembleDebug
# 产物：app/build/outputs/apk/debug/app-debug.apk（约 17 MB；228 MB 语音模型安装后下载）
```

`BuildConfig` 的内置默认是 DeepSeek 官方接口（`https://api.deepseek.com/chat/completions` · `deepseek-chat`），**不包含密钥**；本机构建可用**不入库**的 `android/secrets.properties`（`DEFAULT_MODEL_ENDPOINT` / `DEFAULT_MODEL_ID` / `DEFAULT_MODEL_API_KEY`，留空或缺省即使用内置默认）覆盖。更详细的使用说明见 [android/README.md](android/README.md)。

---

## 快速开始

### 方式一：交给 Coding Agent 安装

把下面这段发给 WorkBuddy、DeepSeek Harness 或 OpenCode：

```text
Read https://gitee.com/jimibot/workdive/raw/main/skills/workdive/SKILL.md and set up WorkDive for me. Install the binary, run `workdive doctor --json`, and register it with `workdive connect <claude-code|codex|opencode|cursor|antigravity>` without changing existing providers or environment variables.
```

其他宿主（`workdive connect <claude-code|codex|opencode|cursor|antigravity>`）同样可用。

### 方式二：脚本 / 源码安装（桌面端）

```sh
# Linux 或 macOS（Linux 发行包已包含 Wayland 支持）
curl -fsSL https://gitee.com/jimibot/workdive/raw/main/scripts/install.sh | sh

# 源码构建（Rust 1.89+；Linux 可加 --features wayland）
cargo install --locked --git https://gitee.com/jimibot/workdive
```

```powershell
# Windows（PowerShell）
irm https://gitee.com/jimibot/workdive/raw/main/scripts/install.ps1 | iex
```

官方预编译包与 `SHA256SUMS` 只发布在 [Gitee Releases](https://gitee.com/jimibot/workdive/releases)，第三方下载站与本项目无隶属关系，安装前请核对哈希。

<details>
<summary>v0.7.32 预编译包与各平台首次运行说明</summary>

| 平台 | 压缩包 | Target triple |
| --- | --- | --- |
| Windows x64 | `workdive-x86_64-pc-windows-msvc.zip` | `x86_64-pc-windows-msvc` |
| macOS Apple Silicon | `workdive-aarch64-apple-darwin.tar.gz` | `aarch64-apple-darwin` |
| macOS Intel | `workdive-x86_64-apple-darwin.tar.gz` | `x86_64-apple-darwin` |
| Linux x86_64 | `workdive-x86_64-unknown-linux-gnu.tar.gz` | `x86_64-unknown-linux-gnu` |
| Linux ARM64 | `workdive-aarch64-unknown-linux-gnu.tar.gz` | `aarch64-unknown-linux-gnu` |

- **Windows**：二进制未做 Authenticode 签名，SmartScreen 提示时选择「更多信息 → 仍要运行」。
- **macOS**：校验后执行 `xattr -d com.apple.quarantine "$(command -v workdive)"`，再授予屏幕录制、辅助功能与输入监控。详见 [docs/macos.md](docs/macos.md)。
- **Linux**：发行包基线 `GLIBC 2.39`（Ubuntu 24.04），X11 与 Wayland 一并编入；KDE Plasma 用户执行一次 `workdive register`。详见 [docs/wayland.md](docs/wayland.md)。

</details>

### 首次启动

1. 终端执行 `workdive ui`（或直接打开桌面应用）：macOS 本地会弹出图形化初始配置窗口，其他情况进入终端向导。向导先申请系统权限，再选择界面语言、模型 provider（默认选中 **DeepSeek 官方 API** `https://api.deepseek.com` · `deepseek-chat`，密钥可留空，之后用 `DEEPSEEK_API_KEY` 补上；另有其他官方 API、硅基流动、魔搭 ModelScope、OpenRouter、Kimi、智谱 GLM 预设与自定义协议）、本地语音识别（Whisper / SenseVoice / 跳过）、执行模式与节奏。
2. 想先确认环境：`workdive doctor --json` 或 `workdive self-check`，不需要任何 API Key。
3. 配置好后：输入 `workdive run` 直接说话/输入指令，或 `workdive connect claude-code` 把桌面工具挂到你的编码代理。

---

## 配置

配置文件位于 `~/.config/workdive/workdive.toml`（`version = 1`），完整模板见 [`workdive.example.toml`](workdive.example.toml)。最小可用示例：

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
locale = "zh-CN"
hud_style = "pill"            # pill | companion | tray-only
hud_anchor = "top-right"      # top-left | top-right | middle-left | middle-right | bottom-left | bottom-right
```

本地语音识别（进程内 SenseVoice）的典型写法：

```toml
[providers.local-stt]
kind = "openai-transcribe"
endpoint = "http://127.0.0.1:18190/v1"
model = "sensevoice"

[routing]
speech = "local-stt"
```

在链接了 sherpa-onnx 的构建（macOS / Windows）上，当 `speech` 指向回环端点、模型名为 `sensevoice` 时识别在进程内完成，不启动外部服务；**首次绑定该路由时若 `~/.config/workdive/models/sense-voice/` 缺少权重，会在后台自动下载 228 MB ONNX 模型（无需手动操作，完成后下一次转写即生效）**。Whisper（539 MB）不自动下载，需在「设置 → 语音设置」点「下载」（或 `WORKDIVE_STT_DOWNLOAD=1 tools/stt/whisper.sh`）。其他控制项：`wake_enabled` / `wake_words`（唤醒词）、`early_asr_ms` / `min_silence_ms` / `min_speech_ms`（分段参数）、`takeover_pauses`（物理接管暂停，默认 `true`）、`action_block_enabled`、`max_session_micro_usd`、`speech_eot`；另有 `[recording]`（录屏）与 `[watch]`（条件监视）段落。

数据目录布局：

```
~/.config/workdive/            (0700)
├── workdive.toml              配置 v1
├── env                        (0600) 凭证存储
├── models/sense-voice/        进程内 SenseVoice 权重（228 MB，不随二进制分发）
├── run/                       runtime.lock、workdive.sock、daemon.log
├── recordings/                本地录屏输出
└── telemetry/                 usage-*.jsonl / history-*.jsonl
```

---

## 安全与数据边界

| 模式 | 离开本机的数据 | 发送去向 |
| --- | --- | --- |
| `doctor` / `self-check` / `bench` | 无（仅对已配置端点做连通探测） | 仅本机 |
| 本地 `Ollama` + 本地语音 + `direct` / `os` | 无 | `127.0.0.1` 或局域网 |
| 回合制 API（`DeepSeek`、OpenAI 兼容、Anthropic） | 不含 HUD 的截图与文本指令 | 配置的 API 地址 |
| 实时语音 + 屏幕（`Gemini Live`、`Qwen Omni`） | 麦克风音频与周期性画面 | 配置的实时接口 |

- 配置中禁止明文密钥，凭证只存在 `0600` 的 `env` 文件或环境变量；`SecretValue` 防止日志泄漏。
- 本地语音识别路径（进程内 SenseVoice / `tools/stt`）不把音频发出本机；仅当选择实时语音模型（Gemini Live / Qwen Omni）时才上传麦克风音频。模型工具不读取剪贴板内容（`clipboard_paste` 只发送系统粘贴快捷键或输入给定文本），也不接触凭证。
- 录屏默认关闭，开启后仅写入本地 `recordings/`。

---

## 目录结构

```
src/                     Rust 主工程（桌面端）
├── main.rs / lib.rs     入口与运行时分发
├── cli/                 18 个通用 CLI 子命令 + Linux 的 register（clap）
├── tui/                 ratatui 四视图控制台 & 首次向导
├── control/             Control Owner、准入、授权、门控、动作执行
├── models/              五角色适配器：speech / brain / decider / motor / verify / exchange / wire
├── desktop/             四平台后端：x11 / wayland / macos / win32
├── overlay/             HUD 渲染与平台窗口（macos / wayland / native / companion / wizard）
├── daemon/              常驻服务、IPC v2、ACP uplink、watch
├── host/                Host trait 与 LocalHost / IpcHost
├── config/              workdive.toml v1、凭证、记忆、迁移
├── audio/               麦克风采集与播放
├── recording/           本地录屏
├── telemetry/           用量与历史账本
├── i18n/                7 语种文案
├── connect/             宿主 MCP 配置写入
└── tray/                三平台托盘
android/                 Android 端（Kotlin）与 Gradle 工程
├── app/src/main/java/com/workdive/overlay/
│   ├── agent/           PhoneAgent 工具调用循环、AgentSession
│   ├── service/         AgentService 前台服务、ScreenCapture
│   ├── voice/           VoiceInput、LocalAsr（SenseVoice）
│   ├── input/           AccessibilityService 注入后端
│   ├── model/           OpenAI 兼容 ChatClient、模型配置
│   └── ui/              首页、引导、设置、诊断
tools/stt/               本地语音识别启动脚本（whisper.cpp / SenseVoice）
scripts/                 安装脚本、macOS DMG 打包与启动器
docs/                    架构、配置、CLI/TUI、平台说明与系统设计
tests/                   集成测试套件
assets/                  图标、示意图与演示素材
```

---

## 构建与测试

**桌面端**（Rust 1.89+）：

```sh
cargo build --release --locked      # 产物：target/release/workdive
cargo test --locked                 # 库单测 305 项 + 集成测试套件（当前全部通过）
cargo run --release -- doctor       # 本机环境自检
```

- `cargo test --lib`：305 项通过；另有 7 项 `ignored`，分别需要真实屏幕权限、本地 GPU worker（CUDA）、grounder 服务或自签 CA 夹具，默认不跑。集成测试覆盖安全准入、控制、Daemon、配置迁移、HUD 渲染、语音 VAD 等。
- macOS 打包 `scripts/build-dmg.sh`；Linux 可加 `--features wayland`。

**Android 端**：见上文 [Android 端](#android-端) 章节（`./gradlew testDebugUnitTest assembleDebug`，22 项 JVM 单测）。

---

## 界面截图

**macOS HUD（顶部胶囊 + 本地确认卡片）**

<img alt="WorkDive macOS HUD：就绪、聆听中、运行中、已暂停与本地确认卡片" src="assets/workdive-hud-macos.png" width="880">

<sub>由应用真实 HUD 渲染器（tiny-skia + 内置字体，2x）导出的各交互状态：就绪、聆听中（转写实时显示在胶囊里）、运行中、已暂停（用户动手/按键/回到应用后显示原因），以及只有物理点击才能批准的本地 `Confirm` 卡片。</sub>

**Android 端（vivo V2548A 真机）**

<img alt="WorkDive Android 界面：就绪、聆听中、正在执行、结果回显" src="assets/workdive-ui-android.png" width="880">

<sub>真机实测四步：就绪（说一句或输入指令点「执行」）→ 聆听中（本机 Silero VAD + SenseVoice）→ 正在执行（截图 + 模型规划 + 无障碍注入，可随时停止）→ 结果回显；全程无系统屏幕共享授权弹窗。</sub>

---

## 任务执行时间实测

以「在计算器里输入 `123+456=` 并回车」（9 次输入）为例，在真实控制引擎上对比三种驱动方式。各环节延迟取自本机 `workdive bench`（Apple M2，v0.7.4 实测）：截图 p50 `120 ms`、模型单轮 `800 ms`、云端视觉校验 `2500 ms`、按键注入 `12 ms`；`tests/task_time_suite.rs` 把这些延迟注入真实控制循环并计时（4 次结果稳定在 ±0.05 s 内）。

| 驱动方式 | 模型往返 | 任务耗时 | 截图 | 校验 | 折算每步 |
| --- | --- | --- | --- | --- | --- |
| **A. 逐步：每次一个动作**（0.7.2 之前默认） | 9 | **11.0 s** | 17 | 0 | ≈ 1.22 s |
| **B. guarded 块：9 次点按**（含截图/校验的块） | 1 | **28.3 s** | 27 | 9 | ≈ 3.14 s |
| **C. fast 块：整串输入 + 回车**（0.7.32） | 1 | **1.25 s** | 2 | 0 | — |
| **D. fast 块：9 个按键步骤**（仍只收尾一帧） | 1 | **1.35 s** | 2 | 0 | ≈ 0.15 s |

- 与逐步相比，A→C 用 **11.0 s → 1.25 s（约 8.8×）**：一次模型往返 + 整串输入，只有开场与收尾各截一帧；与 B 相比 **28.3 s → 1.25 s（约 22×）**，因为 fast 块不做逐步截图与云端校验；
- guarded 块（B）仍为每个空间步骤保留截图与云端校验，所以 9 次点按反而最慢（**28.3 s**）——含点/滚/拖的步骤必须逐步核对；
- fast 块即使拆成 9 个按键步骤（D），步间也不再截图/校验，只比整串输入多 0.1 s；
- 复现：`cargo test --test task_time_suite -- --nocapture --test-threads=1`；更多平台与模型延迟见 [docs/benchmarks.md](docs/benchmarks.md)。

---

## 平台实测

| 环境 | 二进制体积 | 实测要点 | 支持范围 |
| --- | --- | --- | --- |
| **Linux X11** | `13.8 MiB`（v0.4.0 基准） | `5.74 ms` 1080p 截屏、`10.74 ms` 暂停响应 | 完整抓屏、输入、HUD 与本地确认 |
| **Linux Wayland** | 同上 | KWin `ScreenShot2` `21.24 ms`、Sway 动态缩放 | 原生 Wayland 的本地确认保持 fail-closed，可用 `--session x11` |
| **macOS Apple Silicon** | `10.2 MiB`（v0.4.0 基准） | `5.57–10.63 ms p50` 物理输入让权 | ScreenCaptureKit + CGEvent + AppKit；当前构建含进程内 SenseVoice，release 约 30 MB |
| **Windows 10/11** | `11.4 MiB` | 100%/150% DPI 分层 HUD、托盘恢复 | 多屏混合 DPI 仍在规划中（v0.4.x） |

完整测量方法、Decider 评测与已知限制见 [docs/benchmarks.md](docs/benchmarks.md)。

---

## 对比 OpenAI Skydive

| 维度 | WorkDive | OpenAI Skydive |
| --- | --- | --- |
| **协议** | `MIT OR Apache-2.0` 开源 | 闭源 |
| **模型** | 任意模型，五个角色可独立替换 | 仅限 OpenAI 模型 |
| **平台** | Linux（X11 / Wayland）、macOS、Windows、Android | macOS 与 Windows ChatGPT 桌面端（无 Linux / Android） |
| **分发与成本** | 单二进制，本地路径零费用或自带 Key | ChatGPT Pro / Business 订阅 |
| **接入形态** | TUI（7 语种）、CLI（18+1 子命令）、MCP、本地 ACP、Android App | 消费级桌面界面 |

*对比信息截至 2026 年 12 月。*

---

## 文档与社区

- **专题文档**：[架构与扩展](docs/architecture.md) · [配置指南](docs/configuration.md) · [CLI、TUI 与 ACP](docs/cli-and-tui.md) · [基准与说明](docs/benchmarks.md) · [macOS](docs/macos.md) · [Wayland 与 X11](docs/wayland.md) · [系统设计（中文）](docs/system-design.zh-CN.md) · [Android](android/README.md)
- **站点与 AI 索引**：[官网](https://gitee.com/jimibot/workdive/zh/) · [`llms.txt`](https://gitee.com/jimibot/workdive/llms.txt) · [`SKILL.md`](skills/workdive/SKILL.md)
- **社区与治理**：[Discussions](https://gitee.com/jimibot/workdive/discussions) · [CONTRIBUTING.md](CONTRIBUTING.md) · [GOVERNANCE.md](GOVERNANCE.md) · [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) · [SECURITY.md](SECURITY.md) · [NOTICE](NOTICE) · [`MIT`](LICENSE-MIT) OR [`Apache-2.0`](LICENSE-APACHE)
