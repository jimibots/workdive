# WorkDive Android

WorkDive 的 Android 端：**手机独立运行**的语音/文字桌面代理。说一句话（或输入文字指令）→ 本机 SenseVoice 识别 → 截图交给任意 OpenAI 兼容模型规划 → 无障碍服务在本机注入点按、滑动与文字。

- **不依赖桌面端**：无需电脑、守护进程或 ADB 常驻。
- **语音识别在机内完成**：模型为 SenseVoice-Small int8（`sherpa-onnx`，约 228 MB），**不随 APK 打包**——首次启动后在后台下载到应用私有存储，设置里可查看进度、暂停、重试或删除；不需要系统语音服务，也不上传音频。
- **默认模型**为 DeepSeek 官方接口（`https://api.deepseek.com/chat/completions` · `deepseek-chat`），**密钥为空**；在应用内「设置 → 模型配置」填写自己的 API 密钥，也可改接口地址与模型 ID。

---

## 工作原理

```
麦克风 / 文字输入
      │
      ▼
VoiceInput（AudioRecord 16 kHz 单声道；Silero VAD 语音门，回退 RMS；静音 900 ms 断句）
      │  16 kHz float PCM
      ▼
LocalAsr（sherpa-onnx · SenseVoice-Small int8 · 进程内）
      │  识别出的文字指令
      ▼
AgentService（前台服务：microphone，通知栏可停止）
      │
      ├── ScreenCapture：无障碍服务 takeScreenshot() → Bitmap → 缩放到长边 ≤1056
      │
      ▼
PhoneAgent（OpenAI 兼容 Chat Completions 流式函数调用循环，最多 12 步；每次调用记账，超上限即停）
      │  工具：tap / long_press / swipe / input_text / press_key / open_app / scroll / task / wait / look_back
      ▼
WorkDiveAccessibilityService（AccessibilityService，canPerformGestures）
      │  GestureDescription 注入 · performGlobalAction · 输入法/节点文字注入
      ▼
手机上的目标应用
```

每次工具调用后附加一张新截图与前台应用包名；模型不再发起工具调用时用一句话总结结果，展示在首页「结果」。

---

## 功能

### 1. 语音与文字指令

| 能力 | 实现 |
| --- | --- |
| 语音输入 | 首页「语音指令」→ 直接启动前台服务并录音识别，**不再弹系统屏幕共享授权框** |
| 文字输入 | 首页输入框直接输入指令，点输入框内右侧内嵌的「执行」胶囊或回车触发；与语音共用同一前置检查（仍需已授权麦克风与无障碍），点下即开始执行 |
| 录音反馈 | 录音时首页标题为「正在听…」并显示麦克风电平（三竖线语音图标律动）；**说话过程中约每 0.5 秒用最近 7 秒音频做一次临时解码**，实时显示「听到：…」，停顿 900 ms 后由最终整句转写覆盖为「指令：…」并开始执行；识别器加载与打开麦克风并行，开头几个字不会被吞。**幻觉过滤 `TranscriptFilter`**：纯标点（「。」）、单字、常见幻觉词（`okay/okey/yes/no/嗯/好的/谢谢/测试/字幕/…`）既不会显示也不会提交，按「没有听清，请再说一次」处理；「停 / 停止 / 取消 / stop / cancel」等控制词始终放行；需累计 150 ms VAD 人声才进入听写 |
| 语音断句 | `VoiceInput`：起始静音超时 **6 s**；说满后静音 **900 ms** 结束；单句最长 **15 s**；前后各补 200 ms / 300 ms 静音；**是否有人声由 Silero VAD 判定**（`VoiceVad`，APK `assets/vad/silero_vad.onnx`，由 Gradle `vadAssets` 从仓库根 `assets/models/silero-vad/` 同步），探测器打不开时回退平均幅度 ≤ 0.012 的 RMS 门（`SILENCE_RMS`） |
| 本地识别 | `LocalAsr`：SenseVoice-Small int8，`language=auto`（普通话/粤语/英语/日语/韩语自动）、文本正则化（ITN）开启、2 线程；识别器按进程单例加载（`OfflineRecognizer`） |
| 无语音提示 | 未听到说话、没听清、模型不可用等都会在首页显示具体原因，不会静默失败 |

**模型下载**：APK 只有约 17 MB，不含语音模型。首次启动后自动在后台下载 228 MB 的 SenseVoice 模型到 `files/asr/sherpa-onnx-sense-voice-.../`（`model.int8.onnx` + `tokens.txt`），下载完成后语音识别即可用；可在「设置 → 语音识别」查看「未下载 / 下载中 xx% / 已下载 / 下载失败」、暂停、重试或删除。下载源优先魔搭 **ModelScope（国内 CDN）**，失败自动切换 `hf-mirror.com` / `huggingface.co`；模型用 4 路并发 Range 下载，支持 `.part` 断点续传与 SHA-256 校验（与官方导出哈希一致）。模型未就绪时点「语音指令」会提示并跳到该设置页。

### 2. 推理与工具调用（PhoneAgent）

`PhoneAgent` 是一个**截图 + 工具调用**循环，而不是实时音视频会话：

- 请求：`POST <endpoint>`，OpenAI 兼容 `chat/completions`，`stream=false`，`temperature=0.2`，`max_tokens=1024`，附带 `tools` 与 `tool_choice="auto"`。
- 每次工具批次结束后追加一张新截图与一条「前台应用：<包名>」提示；若同一动作重复出现，会提示「刚才的同一个动作已经执行了 N 次」。
- 最多 **12 步**（`AgentService` 传入 `maxSteps=12`；`PhoneAgent` 构造默认值 8）。达到上限返回已有文本或「达到最大步数」。

**工具集（10 个）**

| 工具 | 参数 | 说明 |
| --- | --- | --- |
| `tap` | `x, y` | 点按截图坐标，注入时长 60 ms |
| `long_press` | `x, y, ms` | 长按，`ms` 限制在 300–3000，默认 650 |
| `swipe` | `x1, y1, x2, y2, ms` | 从一点滑到另一点，`ms` 限制在 80–2000，默认 300，路径 10 段插值 |
| `input_text` | `text` | 向当前输入框注入文字（输入法连接优先，节点 `ACTION_SET_TEXT` 回退） |
| `press_key` | `key` | 支持 `back`/`esc`/`escape`、`home`、`recents`/`recent`/`overview`、`notifications`、`enter`/`return`、`backspace`/`delete` |
| `open_app` | `app`（或 `name`/`package`） | 打开应用：包名、精确名称、唯一部分匹配、内置 `settings/设置`、`camera/相机` |
| `scroll` | `direction`（`up`/`down`）, `distance` | 屏幕中线纵向滑动，默认距离为截图高度的 35%，时长 260 ms |
| `task` | `name`（可空，空即清除）, `lasting` | 给当前任务起名显示在首页「任务：…」；`lasting=true` 时本轮结束后仍保留，直到用户停止；普通任务随回合结束清除 |
| `wait` | `ms`，或 `for`（`screen`/`step`/`user`）+ `max_ms` | `ms`：等待毫秒；`for=screen`：等连续两帧画面不变（加载完成）；`for=step`：等用户亲手操作（触摸/按键/切回应用）；`for=user`：同上并在等待中监听一句新语音。`max_ms` 默认 8000，上限 1 小时 |
| `look_back` | `seconds_ago`（0–60，默认 5） | 取最近 60 秒内最接近该时刻的旧画面，作为**对比图**附在本次工具结果之后，**不替换当前屏幕**（旧坐标不能直接点）；无历史时返回 `no_history` |

所有坐标都是**截图像素**（左上 0,0），由 `Geometry` 换算到物理坐标（`toPhysicalX/Y`），并夹在屏幕范围内。模型每步拿到的是长边 ≤1024、JPEG 质量 70 的截图。

**停止与守卫**

| 机制 | 行为 |
| --- | --- |
| 用户停止 | 首页「停止」按钮，或通知栏「停止」动作，立即取消协程、释放截图资源并停止前台服务 |
| 重复动作 | 同一动作批次（坐标按 8 px 取整，吸收模型 1–2 px 抖动）连续第 3 次出现时停止，返回已有文本或「界面没有响应，已停止」 |
| 防自触 | 当前前台是 WorkDive 自己时，`tap`/`long_press`/`swipe`/`scroll`/`press_key` 一律拒绝，返回 `error=own_screen` 与原因说明（避免模型点到应用内的停止按钮）。`input_text`、`open_app` 不受限 |
| 回到自己 | 指令提到 WorkDive 时，某步结束后回到 WorkDive 前台即结束本轮（「已回到 WorkDive，可继续发指令」） |
| 起始离开自己 | 开始操作前若前台是 WorkDive 自己，先执行系统 Home 再进入循环，避免首步被拒 |
| 无无障碍 | 服务未连接时先等待最多 3 秒（系统重新绑定），仍不可用则提示「操作助手未开启」，不会空转 |

### 2.1 运行中暂停（接管暂停，默认开）

手机属于操作者。Agent 运行期间，以下任一动作都会在当前一步结束后的**检查点**暂停本轮（不会在工具调用中途打断），首页与通知栏都出现「继续 / 停止」：

- 触摸、点击、长按或滚动屏幕（无障碍 `TYPE_VIEW_CLICKED`/`LONG_CLICKED`/`SCROLLED`，Agent 自己派发手势后的 900 ms 窗口内不计为用户操作）；
- 按下任何硬件按键（`onKeyEvent` 仅观察、不拦截，系统仍照常投递给前台应用）；
- 关闭屏幕（始终暂停，不受开关影响）；
- 切回 WorkDive 主界面（`onResume` 触发 `onReturnToApp`）。

暂停时记录原因（`触摸屏幕` / `按键` / `屏幕已关闭` / `回到应用`），恢复后若画面已变会先给模型补一张新截图。可在「设置 → 用户操作时暂停」关闭（`takeover_pauses=false`）；关闭后 Agent 照常运行，但用户操作仍会唤醒 `wait for step|user`。

### 2.2 费用账本

- 每次模型调用解析 `usage`（输入/缓存/输出 tokens）写入 `files/ledger/costs.jsonl`；DeepSeek 工作日 01:00–04:00 与 06:00–10:00 UTC 按双倍计价（节假日例外未建模，只会高估）；内置价目表查不到的模型按最贵已公布资费（gpt-4o 文本价与多模态文本价取大）估价并标记 `known=false`，绝不当作免费。
- 上限：`workdive_prefs` 中的 `max_daily_micro_usd`（当前 UTC 日）与 `max_total_micro_usd`（累计），**从账本播种**、重启不归零；每次请求前检查，达到即停止并返回原因。
- 「设置 → 高级 → 费用账本」显示今日/累计花费、调用次数、未知模型次数，可设置上限（美元）或清空账本。

### 2.3 流式响应与流式预热

- 请求带 `stream=true` 与 `stream_options.include_usage=true`；流式解析增量 `content`（首页实时显示「模型：…」）、按 `index` 累积 `tool_calls`、读取末尾 `usage`。网关忽略 `stream` 返回普通 JSON、或流在收到任何内容前失败时，自动回退一次非流式请求。
- **只预热不执行**：某个工具调用的 `arguments` 在流中首次成为完整 JSON 对象时回调一次 `onPreview`；对 `tap`/`long_press` 等在后台线程预抓一帧缓存。正式的整批 `tool_calls` 到达后照常解析与执行，`guardTargetDrift` 命中同一目标窗口时直接使用预抓帧做漂移核对；预热不会派发任何动作，也不产生事件。
- 每次 `chat` 之外，工具调用间仍按 `settleDelay` 停顿（`input_text`/`press_key` 120 ms，其余 450 ms）。

### 3. 模型配置

「设置 → 模型配置」可修改并保存：**接口地址**（http/https，不允许内嵌凭据或查询串）、**模型 ID**（≤120 字符）、**API 密钥**（≤512，不允许空白/控制字符）。

- 保存后下次执行生效；密钥**不回显**（留空表示保持不变），仅存于应用私有 `SharedPreferences`（`workdive_model_config`），不写日志。
- 「测试连接」发送一条「回复 OK」的最小请求（`max_tokens=8`）验证连通性与模型回显，不消耗可观额度。
- 「恢复默认」回到构建时注入的默认接口地址 / 模型 / 密钥（来自不入库的 `android/secrets.properties`，见下文构建）。
- 默认值（缺省时）：DeepSeek 官方接口 `https://api.deepseek.com/chat/completions` · `deepseek-chat`，**API 密钥为空**（需在「设置 → 模型配置」填写自己的密钥；未填写时点执行会直接提示先填密钥）。
- 错误提示会区分：401 密钥无效、403 无权限、404 地址或模型不存在、429 频繁或额度不足、超时、网络不可用/代理问题。

### 4. 屏幕截图

- 截图通过**无障碍服务**的 `AccessibilityService.takeScreenshot()`（API 31+，服务配置声明 `android:canTakeScreenshot="true"`）获取当前默认显示器的完整画面，**不申请 MediaProjection、不弹系统「共享或录制的范围」授权框、状态栏也不出现录屏提示条**。只要无障碍服务已开启即可截图。
- `ScreenCapture` 把每一帧缩放到 `Geometry.computeStreamSize`（长边 ≤1056、16 像素对齐）送模型；`takeScreenshot` 被系统限频（约 1 秒 1 张），拿到 null 时先等 350ms 重试一次，再失败就沿用上一帧。
- 局限性（系统限制，应用无法绕过）：`FLAG_SECURE` 窗口（登录/支付/隐私页等）截不到内容，系统会返回错误；屏幕关闭/锁屏时也截不到。
- `AgentService` 前台服务不再需要 `mediaProjection` 类型，仅声明 `microphone`；通知栏显示「正在按指令操作手机」。
- 截图只在内存中用于模型；只有执行中在诊断页点「保存当前画面」才会落盘到 `Android/data/<包名>/files/captures/workdive_<时间>.jpg`，保存前二次确认。

### 5. 权限

| 权限 | 用途 | 申请时机 |
| --- | --- | --- |
| `RECORD_AUDIO` | 语音指令录音 | 首次点「语音指令」或系统权限行 |
| 无障碍服务（`WorkDive 操作助手`） | 注入手势与文字 | 首页状态引导 / 系统设置页 |
| 通知（`POST_NOTIFICATIONS`） | 前台服务状态与「停止」按钮可见 | 首次点「语音指令」/「执行」前（Android 13+） |
| 无障碍「截图」能力（`canTakeScreenshot`） | 截取屏幕供模型查看（随无障碍服务一起授权） | 开启无障碍服务时 |

无需悬浮窗权限。Android 13+ 侧载安装后，需在系统设置中允许「受限制的设置」才能开启无障碍（见下文 adb 命令）。部分系统（如 vivo）会回滚无障碍开关，因此以**已绑定服务实例**为准、设置项仅作回退。

### 6. 界面与设置

原生 Android View 实现（不使用 Compose），自动跟随系统深浅色。单 Activity，页面包括：

| 页面 | 内容 |
| --- | --- |
| **首页** | 大号状态标题（允许麦克风 → 开启操作助手 → 随时开口 → 正在执行 …）、品牌标志、输入框（右侧内嵌「执行」胶囊，与输入框一体）、整宽「语音指令 / 停止」按钮、听到的内容、执行结果（不显示模型信息） |
| **首次引导** | 「打开，直接说」说明 + 当前模型展示与修改入口 + 「开启语音控制」；「稍后」跳过 |
| **设置** | 使用偏好（模型配置、**语音识别**、语音控制、重看引导）、系统权限（麦克风/无障碍/通知，可跳系统设置）、高级（网络、诊断与测试）；「语音识别」行右侧显示 `已下载 / 未下载 / 下载中 x% / 下载失败` |
| **语音识别** | 模型来源与说明、当前状态、下载进度条与 MB 数、「下载模型 / 重试下载 / 暂停下载 / 删除模型」按钮；下载源与校验说明 |
| **模型配置** | 接口地址 / 模型 ID / API 密钥；保存、测试连接、恢复默认 |
| **网络** | 可选 HTTP 代理（仅模型接口请求使用，留空或用「清除代理」恢复系统网络；支持 `host:port` 或完整 URL，省略端口默认 7890） |
| **诊断与测试** | 语音识别（模型状态、模拟听写显示、识别内置 `sample-zh.wav`；模型未下载时提示并跳到语音识别页）、屏幕截图（保存当前画面、防截屏测试）、无障碍（「你好，WorkDive」中文输入测试、最近日志） |
| **防截屏测试** | 带 `FLAG_SECURE` 的演示页，验证模型截图看不到安全窗口 |
| **最近日志** | 最近 60 行会话日志（优先读 `files/logs/session.log` 持久文件） |

模型配置、网络、日志页会加 `FLAG_SECURE` 防截屏。

### 7. 日志与隐私

- `OverlayLog` 同时写 logcat（tag `WorkDiveOverlay`）与私有文件 `files/logs/session.log`（超过 512 KB 时重建文件；内存保留最近 120 行）；界面内「最近日志」可查看。
- 脱敏：自动替换 `Bearer …`、JWT（`eyJ…`）与当前 API 密钥为 `[REDACTED]` / `[REDACTED_JWT]`；`android:allowBackup="false"`，不导出。
- 离开手机的数据：指令文本、每步截图（JPEG）、页面提示与工具结果会发往**你配置的模型接口**；语音识别、模型推理以外的处理都在本机。未配置代理时直连该接口的 HTTPS。

---

## 构建

### 环境要求

- JDK 21（`export JAVA_HOME=$(/usr/libexec/java_home -v 21)` 或系统 JDK 21 路径）
- Android SDK：`platform-tools`、`platforms;android-36`、`build-tools;36.0.0`
  （`export ANDROID_HOME=$HOME/Library/Android/sdk`）
- Gradle Wrapper 8.11.1 · AGP 8.9.1 · Kotlin 2.0.21
- 仅 `arm64-v8a`（内置的 `sherpa-onnx-arm64.aar` 已裁剪到该 ABI）；`minSdk 33`（Android 13）、`targetSdk 36`

```sh
cd android
./gradlew --no-daemon testDebugUnitTest assembleDebug
# 单元测试 25 项；APK 产物：app/build/outputs/apk/debug/app-debug.apk（约 17 MB，不含语音模型）
```

### 模型与默认配置

- **语音模型**：SenseVoice-Small int8（约 228 MB）**不在 APK 内、也不入库**：首次启动时 `SpeechModel` 从魔搭 ModelScope（国内 CDN；回退 `hf-mirror.com` / `huggingface.co`）下载到 `files/asr/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17/`（`model.int8.onnx` 239,233,841 字节 + `tokens.txt` 315,894 字节），写入 `.part` 后校验大小与 SHA-256 再改名；`LocalAsr` 从该目录加载识别器。
- 内置默认模型是 DeepSeek 官方接口 `https://api.deepseek.com/chat/completions` · `deepseek-chat`，**密钥为空**（`DEFAULT_MODEL_API_KEY` 默认值即空字符串），所以源码编译出的包不含任何密钥。本机如需覆盖，可放一份**不入库**的 `android/secrets.properties`（已 gitignore，留空或缺省即用内置默认）：

```properties
DEFAULT_MODEL_ENDPOINT=https://api.deepseek.com/chat/completions
DEFAULT_MODEL_ID=deepseek-chat
DEFAULT_MODEL_API_KEY=          # 密钥留空即为空密钥，在应用内填写
```

  留空或缺失的字段回退到内置默认值；缺失 `secrets.properties` 不会导致构建失败。

### 依赖（`app/build.gradle.kts`）

| 依赖 | 用途 |
| --- | --- |
| `libs/sherpa-onnx-arm64.aar` | 进程内语音识别（固定 1.11.2，2.x 不接受该 ONNX 导出） |
| `com.squareup.okhttp3:okhttp:4.12.0` | 模型接口 HTTP（含可选 HTTP 代理） |
| `org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0` | 协程与状态流 |
| `androidx.core:core-ktx:1.15.0` | AndroidX 核心扩展 |
| `junit:4.13.2`、`org.json:json:20240303`、MockWebServer | JVM 单元测试 |

---

## 安装与调试

运行时不需要 ADB；ADB 仅用于安装、一次性授权与查看 logcat。

```sh
cd android
PKG=com.workdive.overlay.debug
adb install -r app/build/outputs/apk/debug/app-debug.apk
adb shell pm grant $PKG android.permission.POST_NOTIFICATIONS
# Android 13+ 侧载应用默认开启“受限制的设置”，需允许后才能打开无障碍：
adb shell appops set $PKG ACCESS_RESTRICTED_SETTINGS allow
adb shell settings put secure enabled_accessibility_services \
  $PKG/com.workdive.overlay.input.WorkDiveAccessibilityService
adb shell settings put secure accessibility_enabled 1
# 查看日志（会话日志文件同时在 files/logs/session.log）
adb logcat -s WorkDiveOverlay
```

普通用户手动开启步骤：首页状态提示 →「开启操作助手」→ 系统设置 → 已安装的服务 → 开启 WorkDive。

**网络调试**：若手机无法直连模型接口，可在 Mac 上 `adb reverse tcp:7890 tcp:7890`（或让手机连同一代理），再到「设置 → 网络」填 `http://127.0.0.1:7890`。HTTP 代理仅承载模型接口的 HTTPS 请求（CONNECT），不影响系统其他流量。

**常见排查**

- 「语音模型未下载 / 下载失败」：到「设置 → 语音识别」查看进度，重试下载（约 228 MB，可断点续传）；下载完成后用诊断页「识别一段测试音频」自测，与麦克风问题区分开。
- 「操作助手未开启，请先开启无障碍服务」：到系统无障碍设置开启 WorkDive（截图能力也依赖它）。
- 「操作助手未开启」：到系统无障碍设置开启 WorkDive；侧载包先允许「受限制的设置」。
- 截图偶尔空白/旧画面：`takeScreenshot` 被系统限频（约 1 秒 1 张），稍等再试；`FLAG_SECURE` 页面截不到属系统限制。
- 模型报 401/403/404/429：按首页提示分别检查密钥、权限、接口地址/模型 ID 与额度。

---

## 目录结构

```
android/
├── app/
│   ├── build.gradle.kts            构建配置（BuildConfig 默认模型、依赖；不再打包语音模型）
│   ├── libs/sherpa-onnx-arm64.aar  进程内语音识别运行库
│   └── src/
│       ├── main/
│       │   ├── AndroidManifest.xml
│       │   ├── assets/asr/         sample-zh.wav（自测音频；模型不随包分发）
│       │   ├── java/com/workdive/overlay/
│       │   │   ├── MainActivity.kt              首页/引导/设置页路由、权限检查、会话启动
│       │   │   ├── OverlayLog.kt                日志（logcat + 私有文件 + 脱敏）
│       │   │   ├── agent/
│       │   │   │   ├── AgentSession.kt          会话状态流（运行/听写/步骤/结果/错误/暂停/任务/流式文本）
│       │   │   │   ├── TurnControl.kt           接管暂停（AgentGate/TurnControl/TakeoverPolicy）
│       │   │   │   ├── OperatorSignals.kt       用户触摸/按键/关屏/切回 → 暂停与唤醒
│       │   │   │   ├── FrameHistory.kt          60 秒/64 帧近期画面环（look_back）
│       │   │   │   ├── WaitGate.kt              wait for screen|step|user 的纯规则与预热键
│       │   │   │   └── PhoneAgent.kt            截图 + 流式工具调用循环、10 个工具、重复/自触/漂移守卫
│       │   │   ├── service/
│       │   │   │   ├── AgentService.kt          前台服务：生命周期、通知、语音识别、执行
│       │   │   │   └── ScreenCapture.kt         无障碍 takeScreenshot() → Bitmap → 缩放
│       │   │   ├── voice/
│       │   │   │   ├── SpeechModel.kt           语音模型下载器（ModelScope → hf-mirror → huggingface，4 路并发/续传/校验/进度）
│       │   │   │   ├── LocalAsr.kt              SenseVoice 加载与转写（sherpa-onnx）
│       │   │   │   ├── VoiceInput.kt            AudioRecord 录音、VAD 断句、实时转写回调、电平回调
│       │   │   │   ├── TranscriptFilter.kt      识别结果幻觉过滤（标点/单字/okay/yes 等丢弃，控制词放行）
│       │   │   │   ├── VoiceVad.kt              Silero VAD 封装（sherpa-onnx Vad，assets/vad）
│       │   │   │   └── VoiceTest.kt             内置 WAV 离线识别自测
│       │   │   ├── model/
│       │   │   │   ├── ModelConfig.kt           默认值/持久化/校验
│       │   │   │   ├── Pricing.kt               分时计价、最贵估价、金额格式化
│       │   │   │   ├── CostLedger.kt            费用账本（costs.jsonl、日/累计上限）
│       │   │   │   └── ChatClient.kt            OpenAI 兼容 chat/completions（SSE 流式、usage、预热回调）、代理
│       │   │   ├── input/
│       │   │   │   ├── InputBackend.kt         注入接口与状态码
│       │   │   │   ├── WorkDiveAccessibilityService.kt  手势/全局动作/文字注入
│       │   │   │   └── AppLauncher.kt           应用解析与启动
│       │   │   ├── capture/Geometry.kt          截图尺寸（16 对齐、长边 ≤1056）与坐标换算
│       │   │   └── ui/
│       │   │       ├── Design.kt                颜色/间距/控件工厂（深浅色）
│       │   │       ├── Brand.kt                 三竖线语音标志与入场动画
│       │   │       ├── Guide.kt                 首次引导页
│       │   │       ├── HomeState.kt             首页步骤推导（麦克风/无障碍/运行/出错）
│       │   │       ├── SettingsPage.kt          设置/模型/语音识别/网络/诊断/日志页
│       │   │       └── SecureTestActivity.kt    FLAG_SECURE 防截屏演示
│       │   └── res/                             图标、主题、无障碍服务配置
│       └── test/java/com/workdive/overlay/      JVM 单测（52 项，11 个测试类）
└── gradle/ + gradlew                             Gradle Wrapper 8.11.1
```

**JVM 单元测试（11 个类，共 52 项）**

| 文件 | 数量 | 覆盖 |
| --- | --- | --- |
| `AndroidPortTest` | 10 | DeepSeek 分时双倍与边界、未知模型按最贵估价、账本落盘/跨重启的每日与累计上限、`wait for screen` 两次不变、等待上限与休眠、60 秒/64 帧近期帧选择、接管暂停判定、金额格式化 |
| `StreamingToolsTest` | 5 | SSE 文本/tool_calls/usage 与单次预热回调、忽略 stream 时回退 JSON、10 个工具声明、`task`+`wait` 无无障碍运行且 lasting 保留、`look_back` 无历史报错 |
| `AgentLoopGuardTest` | 4 | 重复工具批次停止、回到自身包结束、坐标抖动视为同一动作、拒绝点自己的界面 |
| `EnterFallbackTest` | 7 | IME 回车优先级、无 IME 时节点 Enter 回退、多行/密码框、退格删除完整码点 |
| `GeometryTest` | 2 | 截图尺寸预算与物理/截图坐标映射 |
| `ModelConfigTest` | 4 | 默认配置、端点/字段校验、ChatClient 请求与 tool_calls 解析、HTTP 错误 |
| `VoiceEndpointTest` | 9 | 起始超时、静音结束、长句硬停、说话中不误断、临时字幕节奏 |
| 其余 4 类 | 11 | `VoicePhraseTest`(2)、`TargetGuardTest`(4)、`TranscriptFilterTest`(2)、`SpeechModelTest`(3) |

运行：`./gradlew --no-daemon testDebugUnitTest`（全部 52 项通过）。

---

## 与早期方案的差异

本目录早期版本基于 ChatGPT Skydive 的 WebRTC 实时会话（`/realtime/sd`、`skydive_v1` DataChannel），相关代码（`OverlayService`、`SkydiveRtcClient`、`net/*`、`ModelPicker` 等）已移除，当前实现是本机 SenseVoice + OpenAI 兼容工具调用循环，模型可任意配置。

已清理的遗留项：

- 移除未使用的 `stream-webrtc-android`、`androidx.browser` 依赖；
- `strings.xml` 中无障碍服务描述改为「WorkDive 模型返回的…」；
- 删除 `app-links/`（历史登录回调材料，当前 APK 不再声明该 App Link；需要时可在 git 历史中查看）。

以 `android/app/src/main/java/com/workdive/overlay/` 源码为准。桌面端（Linux / macOS / Windows）说明见仓库根目录 [README.zh-CN.md](../README.zh-CN.md)。
