<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../../assets/workdive-logo-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="../../assets/workdive-logo-light.png">
  <img alt="WorkDive" src="../../assets/workdive-logo-light.png" width="300">
</picture>

# WorkDive

**Linux・macOS・Windows 向けのネイティブ Rust 製デスクトップ操作エージェント、および Android コンパニオンアプリ。**
**音声またはテキストで指示を出し、任意のモデルに計画させ、安全ゲートはあなたのマシン上に — 物理操作による引き継ぎ、ローカル確認、Electron 不使用。**

<p>
  <a href="../../README.md">English</a> |
  <a href="../../README.zh-CN.md">简体中文</a> |
  日本語 |
  <a href="README.ko.md">한국어</a> |
  <a href="README.es.md">Español</a> |
  <a href="README.pt-BR.md">Português</a> |
  <a href="README.ru.md">Русский</a>
</p>

<p>
  <a href="https://gitee.com/jimibot/workdive/releases/tag/v0.7.32"><img alt="Release v0.7.32" src="https://img.shields.io/badge/release-v0.7.32-D94E28?style=flat-square"></a>
  <a href="../../LICENSE-MIT"><img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-111214?style=flat-square"></a>
  <img alt="Platforms" src="https://img.shields.io/badge/platform-Linux%20|%20macOS%20|%20Windows%20|%20Android-555555?style=flat-square">
  <a href="../../skills/workdive/SKILL.md"><img alt="Works with WorkBuddy, DeepSeek Harness, OpenCode" src="https://img.shields.io/badge/works%20with-WorkBuddy%20|%20DeepSeek%20Harness%20|%20OpenCode-111214?style=flat-square"></a>
</p>

<img alt="WorkDive v0.7.32 概要：デスクトップエージェントと Android アプリが 1 つのエンジンを共有" src="../../assets/workdive-overview.png" width="880">

<img alt="WorkDive v0.7.32 アーキテクチャ：デスクトップランタイムと Android エージェントの経路" src="../../assets/workdive-architecture.png" width="880">

<sub>上：デスクトップエージェントと Android アプリは 1 つのエンジンを共有します（v0.7.32）。下：3 つの信頼境界 — エントリーポイント、Confirm ゲートを備えたローカル単一ライターランタイム、各プラットフォームのバックエンド。Android ではアクセシビリティのスクリーンショットが画面共有の同意ダイアログを置き換えます。</sub>

</div>

WorkDive はローカルで動くデスクトップ操作エージェントです。音声またはテキストの指示を、任意のモデルが計画したうえで、スクリーンキャプチャ・ポインタ／キーボード操作・画面上の注釈として実行します。モデルから独立したローカル安全ゲートが常に手前にあり、Electron シェルはなく、既定の経路は CUDA なしで動きます。リポジトリには独立した **Android アプリ**（Kotlin、プロセス内音声認識 + アクセシビリティ入力）も同梱しています。

---

## 目次

- [できること](#できること)
- [アーキテクチャ](#アーキテクチャ)
- [機能ガイド](#機能ガイド)
- [Android アプリ](#android-アプリ)
- [クイックスタート](#クイックスタート)
- [設定](#設定)
- [安全とデータ境界](#安全とデータ境界)
- [リポジトリ構成](#リポジトリ構成)
- [ビルドとテスト](#ビルドとテスト)
- [スクリーンショット](#スクリーンショット)
- [タスク実行時間](#タスク実行時間)
- [実測プラットフォーム](#実測プラットフォーム)
- [WorkDive vs OpenAI Skydive](#workdive-vs-openai-skydive)
- [ドキュメントとコミュニティ](#ドキュメントとコミュニティ)

---

## できること

| 機能 | 内容 |
| --- | --- |
| **任意のモデル、5 つの交換可能なロール** | `Speech / Brain / Decide / Motor / Verify` を個別に設定できます。必須は `Brain` のみで、既定値（`decide=local`、`motor=direct`、`verify=os`）は CUDA なしで動作します。 |
| **単一バイナリ、Electron なし** | UI はすべて Rust（tiny-skia + cosmic-text）で描画し、ネイティブウィンドウは外枠のみです。現在の macOS リリースバイナリはプロセス内 SenseVoice ランタイム込みで約 30 MB、モデルの重みは別途ダウンロードします。 |
| **ローカル安全ゲート** | 実行モード（`standard` / `step_confirm` / `dry_run` / `guide`）、動作ペーシング（`calm` / `standard` / `fast`）、ローカル `Confirm` カード、繰り返しガードと進捗なしガード、セッションごとの費用上限。 |
| **音声操作** | ローカル音声認識：macOS / Windows ビルドは sherpa-onnx によるプロセス内 SenseVoice（Python 不要、無音の区切りで確定）を使用します。Linux やモデル未導入時は `tools/stt` の起動スクリプト（whisper.cpp / SenseVoice）、または任意の OpenAI 互換文字起こしエンドポイントにフォールバックします。リアルタイム音声モデル（Gemini Live / Qwen Omni）は `passthrough` を使います。 |
| **1 つの制御面、多数の入口** | `workdive ui` のターミナルコンソール、18 個の汎用 CLI サブコマンド（すべて `--json` 対応）、MCP サーバー（6 個のデスクトップツール）、ローカル ACP Uplink、ネイティブ HUD／トレイが、同じ `Host` / daemon IPC を駆動します。 |
| **4 つのデスクトップバックエンド** | Linux X11、Linux Wayland（KWin / wlroots）、macOS（ScreenCaptureKit + CGEvent + AppKit）、Windows（GDI + SendInput + レイヤード HUD）。 |
| **Android アプリ** | スマートフォン単体で動作：オンデバイス SenseVoice が指示を認識し、スクリーンショット + ツール呼び出しループが計画し、アクセシビリティサービスがタッチとテキストを注入します。 |

---

## アーキテクチャ

<img alt="WorkDive アーキテクチャ：1 つの指示、3 つの信頼境界（デスクトップランタイムと Android アプリ）" src="../../assets/workdive-architecture.png" width="880">

<sub>1 つの指示、3 つの信頼境界 — エントリーポイントはキーボードに触れず、モデルはデスクトップに触れず、触れるのはローカルランタイムだけで、いつでも手で止められます。左：デスクトップランタイム（単一の Rust バイナリ：daemon + HUD + CLI）。右：Android アプリ（Kotlin：フォアグラウンドサービス + アクセシビリティ入力、画面共有ダイアログなし）。</sub>

---

## 機能ガイド

### 1. エントリーポイント

| 入口 | 起動方法 | できること |
| --- | --- | --- |
| **ターミナルコンソール** | `workdive ui` | 2 段階の初回ウィザード（システム権限 → モデル設定）、4 画面 `Live` / `Models` / `Activity` / `System`、7 言語。 |
| **直接セッション** | `workdive run [--prompt TEXT] [--text-only] [--headless]` | 音声またはテキストでデスクトップを操作。ローカル音声認識は起動時にウォームアップし、`quit` で終了します。 |
| **コーディングエージェント向け MCP** | `workdive connect claude-code`（`codex` / `opencode` / `cursor` / `antigravity`） | WorkDive 自身の MCP エントリだけを追加・削除し、既存のプロバイダー設定には触れません。6 個のツールを公開します。 |
| **ローカル ACP Uplink** | `workdive uplink list / prompt / cancel / steer / progress` | ローカル CLI エージェント（`claude-agent-acp`、`codex-acp`、`qwen --acp`、`gemini --acp`、`qodercli --acp`）を駆動し、権限リクエストをネイティブ確認カードへ転送します。 |
| **常駐デーモン** | `workdive daemon run / start / stop / status / logs` | デスクトップセッションと IPC を所有する単一ライターのバックグラウンドプロセス。他の入口は同じ制御に接続します。 |
| **ネイティブ HUD／トレイ** | `WorkDive.app` を開く、または `daemon run` | 3 種類の HUD スタイル（Pill / Companion / Tray-only）。パネルからモデルとスタイルの切替、一時停止／再開、録画、終了ができます。 |

**18 個の汎用 CLI サブコマンド**：`config`、`provider`、`credential`、`ui`、`daemon`、`memory`、`session`、`record`、`uplink`、`connect`、`disconnect`、`usage`、`history`、`self-check`、`run`、`doctor`、`bench`、`mcp`。Linux の `wayland` 機能ビルドでは `register` が加わり 19 個になります。すべてのコマンドが `--json` に対応します。

**6 個の MCP ツール**：

| ツール | 役割 |
| --- | --- |
| `desktop_observe` | HUD を含まない JPEG とモニターのジオメトリを取得。`monitor_id`、`max_size`、`roi`、`since_observation_id` を受け付けます。 |
| `desktop_act` | 1 つのアクション、Update、またはガード付き `workflow`（1〜12 ステップ、各ステップ個別に審査、任意で `checkpoints`）を観測エンベロープ付きで送信。`return_observation` は実行後のフレームを同梱します。`guide` はデスクトップ入力を遮断し、`dry_run` は計画のみ返し、`step_confirm` と破壊的操作はローカル確認を要求します。 |
| `overlay_annotate` | 最大 64 個の図形を追加 — `circle`、`ellipse`、`box`、`arrow`、`line`、`curve`（2〜64 点の滑らかなスプライン曲線）、`label`（複数行テキスト）、`formula`（RaTeX でローカル組版する LaTeX 数式）。各図形は任意の `color`（`ink`、`red`、`orange`、`yellow`、`green`、`blue`、`purple`、`pink`、`brown`、`white`、`black`、`grey`、`cyan`）と `fill` の半透明塗りを受け付けます。空リストでキャンバスを消去。`guide` モードでのみ利用できます。 |
| `session_status` | 現在のセッション状態とリビジョンカウンタを読み取ります。 |
| `session_resume` | 制御が再開したかを読み取り専用で確認します。一時停止、停止、編集、確認待ちは解除できません。 |
| `session_stop` | 自動化を停止し、押下中の入力を解放し、音声をフラッシュします。 |

### 2. 制御コアと安全ゲート

- **単一ライター**：`DesktopClaim` が `~/.config/workdive/run/runtime.lock` にアドバイザリロックをかけ、デスクトップを操作できるプロセスを常に 1 つに制限します。`Control Owner` がセッション状態の唯一の書き手で、他の入口はメッセージを送るだけです。
- **セッション状態機械**：`Ready → Listening → Running → Paused / Editing / Reviewing / Terminated`。`Editing` は HUD 内テキスト入力、`Reviewing` はローカル確認待ちです。
- **実行モード**（`[control].execution_mode`）：
  - `standard`（既定）：通常の操作は直接実行し、危険な操作はローカル `Confirm` カードで停止します。
  - `step_confirm`：すべての操作を実行前にローカル確認します。
  - `dry_run`：入力を注入せず実行計画のみ生成します。
  - `guide`：画面注釈のみ許可し、デスクトップ入力をすべて遮断します。
- **動作ペーシング**（`[control].pacing`）：`calm`（300 ms ホバー、押下前にポインタが 3 px 以上ずれたらキャンセル）/ `standard` / `fast`。
- **物理操作による引き継ぎ**（`[control].takeover_pauses = true`、既定で有効）：ポインタがデッドバンドを超えて動くか、任意のキーを押すと、セッションを一時停止して押下中の入力を解放します。ポインタは操作者のものです。`deadband_px` 内の小さな揺れは無視されます。偶発的な入力で監視中のターンを中断したくない場合は `false` に設定します。`Esc` と Stop ボタンは常に有効です。
- **即時停止**：`Esc` 1 回で一時停止、`Esc` 2 回で即時終了（`Terminated`）。HUD 末尾の一時停止／再生ボタンまたは `Space` で一時停止／再開を切り替えます。
- **ローカル確認**：危険な操作は `Confirm` カードで停止し、物理クリックまたは専用ショートカットだけが承認できます。MCP、合成イベント、モデル自身は承認できません。Wayland ではバックエンドが入力の由来を検証できない場合、カードは `Unavailable` を返します（fail-closed）。
- **ガード**：`RepeatGuard` が同一操作の連続を遮断し、`ProgressGuard` が画面・フォーカスの進捗がないキャプチャを 3 回連続で記録すると一時停止し、`SessionMeter` + `BudgetGuard` が有料呼び出しをセッション上限の前に止めます。
- **HUD の除外**：WorkDive はキャプチャしたフレームから自身のオーバーレイを除外します。

### 3. 5 ロール推論ルーター

| ロール | 役割 | 組み込み既定値（モデル不要） |
| --- | --- | --- |
| `speech` | 音声認識、またはリアルタイムモデル向けに生音声を素通し | `disabled`（リアルタイムモデルは `passthrough`） |
| `brain` | 目標とスクリーンショットを読み、次の一手を計画 | **単体の `run` で必須** |
| `decide` | 高速なはい／いいえ／選択のガード（指示の宛先判定、リスク昇格、watch 条件） | `local`（決定論的ルール） |
| `motor` | 対象をポインタ座標に変換 | `direct`（座標を直接使用、CUDA なし） |
| `verify` | 操作が期待する画面・ウィンドウ状態を変えたかを確認 | `os`（OS 述語で即時判定、CUDA なし） |

- **15 種のプロバイダー kind**：`openai-compat`、`openai-responses`、`anthropic`、`deepseek-chat`、`gemini-live`、`gemini-http`、`qwen-omni-realtime`、`ollama`、`sglang-omni`、`systemone`、`openai-decisions`、`openai-transcribe`、`openai-grounding`、`vla-msgpack`、`aggregate`。
- **明示的なモデル ID**：汎用・ローカル kind で `model` がない場合は設定エラーになります。既定値が揃っているのは `deepseek-chat`、`gemini-live`、`qwen-omni-realtime` のみです。
- **プロバイダーの再利用**：1 つのプロバイダーを複数ロールで共有し、ロールごとに `model` を上書きできます。
- **資格情報の分離**：設定には参照（`api_key_env` / `credential_name`）のみを書き、リテラルキーは拒否されます。秘密情報は `~/.config/workdive/env`（0600）に置き、stdin 経由でのみ書き込みます。
- **課金とテレメトリ**：プロバイダーごとの単価で micro-USD を見積もり、日別の `usage-*.jsonl` / `history-*.jsonl` に記録します。

### 4. 4 つのデスクトップバックエンド

| プラットフォーム | キャプチャ | 入力注入 | オーバーレイ |
| --- | --- | --- | --- |
| **Linux X11** | MIT-SHM（合成フォールバック） | XTest + XI2 監視 | ネイティブウィンドウ、`overlay/x11.rs` |
| **Linux Wayland** | KWin `ScreenShot2` / portal ScreenCast / wlroots `grim` | portal RemoteDesktop の仮想ポインタ。物理由来を検証できる場合のみ確認可 | `wlr-layer-shell`（`overlay/wayland/`） |
| **macOS** | ScreenCaptureKit（旧 OS は Quartz にフォールバック） | CGEvent 注入、`CGPreflight*` で権限確認 | AppKit `NSPanel` の 3 パネル、セーフエリア対応 |
| **Windows** | GDI BitBlt | SendInput + CJK 向けクリップボード入力 | レイヤードウィンドウ（DWM、100% / 150% DPI）、トレイは `TaskbarCreated` で復帰 |

macOS では **画面収録、アクセシビリティ、入力監視** の 3 つの許可が必要で、初回のグラフィカルウィザードが順に要求します。HUD は自動スケーリング（0.5〜3.0）、6 つのドックアンカー、`--hud-top-offset` によるノッチ回避に対応し、任意の位置へドラッグして `ui.hud_position` に保存できます。

---

## Android アプリ

`android/` プロジェクトは独立してインストールできるアプリ（Kotlin、パッケージ `com.workdive.overlay`、`minSdk 33` / `targetSdk 36`）で、デスクトップのデーモンに依存しません。

```
マイク（音声指示） ──► Silero VAD ゲート（APK assets/vad） ──► オンデバイス SenseVoice（sherpa-onnx、プロセス内）
テキスト欄 / 実行ピル ────────────────────────────────────────┤ 認識されたテキスト指示
                                                                          ▼
                                  AgentService（フォアグラウンドサービス、microphone タイプ）
                                                                          │
              ScreenCapture（AccessibilityService.takeScreenshot() → Bitmap、長辺 ≤1056）
                                                                          │
              PhoneAgent（OpenAI 互換 Chat Completions の関数呼び出しループ、7 ツール、≤12 ステップ）
                                                                          │ tap / long_press / swipe / input_text / press_key / open_app / scroll
                                                                          ▼
              InputBackend（AccessibilityService がタッチとテキストを注入）
```

- **話している間のリアルタイム表示**：`VoiceInput` はバックグラウンドスレッドで 500 ms ごとに直近 7 秒の末尾ウィンドウを復号し（発話検出から 350 ms 後に初回）、ホーム画面に「听到：…」を表示します。末尾の無音が 900 ms 続くと、最終的な発話が「指令：…」に置き換わりエージェントが開始します。
- **VAD**：同梱の Silero VAD モデル（1.8 MB、MIT、`assets/models/silero-vad/silero_vad.onnx`、Gradle の `vadAssets` で APK に同梱）が発話を判定します。検出器を開けない場合のみ RMS しきい値にフォールバックします。
- **オンデバイス音声認識**：SenseVoice-Small int8 モデル（約 228 MB）は **APK に同梱されません**。初回起動時に ModelScope（国内 CDN）からバックグラウンドで自動ダウンロードし、失敗時はミラーへフォールバック。4 並列の HTTP Range 接続でレジュームと SHA-256 検証を行い、sherpa-onnx が読み込みます。設定 → 语音识别 で進捗を表示し、一時停止／再試行／削除ができます。
- **同意ダイアログなしのスクリーンショット**：キャプチャは `AccessibilityService.takeScreenshot()`（API 31+、`canTakeScreenshot="true"`）を使うため、MediaProjection のプロンプトも画面共有の表示バーもありません。レート制限時は 350 ms 後に 1 回再試行します。`FLAG_SECURE` のウィンドウは取得できません。
- **モデル**：既定は DeepSeek 公式 API（`https://api.deepseek.com/chat/completions` · `deepseek-chat`）を指し、**API キーは空**です。「设置 → 模型配置」でご自身のキーを入力し（エンドポイント、モデル ID、API 呼び出し用の任意 HTTP プロキシも編集可）。
- **診断**：「设置 → 诊断与测试」は同梱のサンプル WAV でオンデバイス認識を実行し、ログを表示して「モデルの不具合」と「マイクに音が届いていない」を切り分けます。
- **権限**：マイク + アクセシビリティサービス（ジェスチャー、テキスト、スクリーンショット機能）+ 通知。オーバーレイ権限も画面共有の同意も不要です。
- **自己タップ防止**：エージェントの実行中は WorkDive 自身の UI へのタップを遮断し（Stop ボタンを押させない）、ステータスバーとナビゲーションバーをスキップします。

ビルドと単体テスト（JDK 21 + Android SDK `platforms;android-36` + `build-tools;36.0.0`）：

```sh
cd android
export JAVA_HOME=$(/usr/libexec/java_home -v 21)   # またはお使いの JDK 21 のパス
./gradlew --no-daemon testDebugUnitTest assembleDebug
# 出力：app/build/outputs/apk/debug/app-debug.apk（約 17 MB。228 MB の音声モデルはインストール後にダウンロード）
```

`BuildConfig` の組み込み既定は DeepSeek 公式 API（`https://api.deepseek.com/chat/completions` · `deepseek-chat`）で、**キーは含みません**。ローカルビルドでは **gitignore された** `android/secrets.properties`（`DEFAULT_MODEL_ENDPOINT` / `DEFAULT_MODEL_ID` / `DEFAULT_MODEL_API_KEY`、空または未設定なら組み込み既定）で上書きできます。詳しい使い方は [android/README.md](../../android/README.md) を参照してください。

---

## クイックスタート

### 方法 1: コーディングエージェントに任せる

以下を WorkBuddy、DeepSeek Harness、OpenCode に貼り付けてください：

```text
Read https://gitee.com/jimibot/workdive/raw/main/skills/workdive/SKILL.md and set up WorkDive for me. Install the binary, run `workdive doctor --json`, and register it with `workdive connect <claude-code|codex|opencode|cursor|antigravity>` without changing existing providers or environment variables.
```

他のホスト（`workdive connect <claude-code|codex|opencode|cursor|antigravity>`）も引き続き使えます。

### 方法 2: スクリプトまたはソースからインストール（デスクトップ）

```sh
# Linux または macOS（Linux リリースアーカイブは Wayland 対応を含む）
curl -fsSL https://gitee.com/jimibot/workdive/raw/main/scripts/install.sh | sh

# ソースから（Rust 1.89+、Linux では --features wayland を追加）
cargo install --locked --git https://gitee.com/jimibot/workdive
```

```powershell
# Windows（PowerShell）
irm https://gitee.com/jimibot/workdive/raw/main/scripts/install.ps1 | iex
```

公式のビルド済みバイナリと `SHA256SUMS` は [Gitee Releases](https://gitee.com/jimibot/workdive/releases) にのみ公開されています。第三者のダウンロードサイトは本プロジェクトと無関係なので、実行前にハッシュを照合してください。

<details>
<summary>v0.7.32 ビルド済みアーカイブと初回起動の注意</summary>

| プラットフォーム | アーカイブ | Target triple |
| --- | --- | --- |
| Windows x64 | `workdive-x86_64-pc-windows-msvc.zip` | `x86_64-pc-windows-msvc` |
| macOS Apple Silicon | `workdive-aarch64-apple-darwin.tar.gz` | `aarch64-apple-darwin` |
| macOS Intel | `workdive-x86_64-apple-darwin.tar.gz` | `x86_64-apple-darwin` |
| Linux x86_64 | `workdive-x86_64-unknown-linux-gnu.tar.gz` | `x86_64-unknown-linux-gnu` |
| Linux ARM64 | `workdive-aarch64-unknown-linux-gnu.tar.gz` | `aarch64-unknown-linux-gnu` |

- **Windows**：バイナリは Authenticode 署名なしです。SmartScreen が出たら **詳細情報 → 実行** をクリックしてください。
- **macOS**：検証後に `xattr -d com.apple.quarantine "$(command -v workdive)"` を実行し、画面収録・アクセシビリティ・入力監視を許可します。詳細は [docs/macos.md](../macos.md)。
- **Linux**：リリースは `GLIBC 2.39`（Ubuntu 24.04）基準で、X11 と Wayland を同梱します。KDE Plasma では初回に `workdive register` を実行します。詳細は [docs/wayland.md](../wayland.md)。

</details>

### 初回起動

1. `workdive ui` を実行するか、デスクトップアプリを開きます。ローカルの macOS デスクトップではネイティブのセットアップウィンドウが、それ以外ではターミナルウィザードが表示されます。いずれもシステム権限、UI 言語、モデルプロバイダー（公式 API、SiliconFlow、ModelScope、OpenRouter、Kimi、智谱 GLM のプリセット、またはカスタムプロトコル）、ローカル音声認識（Whisper / SenseVoice / スキップ）、実行モードとペーシングを順に尋ねます。
2. API キーなしで環境を確認するには：`workdive doctor --json` または `workdive self-check`。
3. 設定が済んだら：`workdive run` で話すか指示を入力、または `workdive connect claude-code` でデスクトップツールをコーディングエージェントに接続します。

---

## 設定

設定は `~/.config/workdive/workdive.toml`（`version = 1`）にあります。注釈付きテンプレートは [`workdive.example.toml`](../../workdive.example.toml) です。最小構成の実例：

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
locale = "ja"
hud_style = "pill"            # pill | companion | tray-only
hud_anchor = "top-right"      # top-left | top-right | middle-left | middle-right | bottom-left | bottom-right
```

ローカル音声認識（プロセス内 SenseVoice）の典型的な設定：

```toml
[providers.local-stt]
kind = "openai-transcribe"
endpoint = "http://127.0.0.1:18190/v1"
model = "sensevoice"

[routing]
speech = "local-stt"
```

sherpa-onnx をリンクしたビルド（macOS / Windows）では、`speech` がループバックエンドポイントを指しモデル名が `sensevoice` のとき、認識は外部サーバーなしでプロセス内で実行されます。`~/.config/workdive/models/sense-voice/` に重みがなければ、初回バインド時に 228 MB の ONNX チェックポイントがバックグラウンドで自動ダウンロードされます（手作業なし。ダウンロード完了後の次の発話から成功）。Whisper（539 MB）は自動ダウンロードしません。設定 → 音声設定 で「ダウンロード」をクリックするか、`WORKDIVE_STT_DOWNLOAD=1 tools/stt/whisper.sh` を実行して手動で入手してください。その他の制御キー：`wake_enabled` / `wake_words`、`early_asr_ms` / `min_silence_ms` / `min_speech_ms`、`takeover_pauses`（既定 `true`）、`action_block_enabled`、`max_session_micro_usd`、`speech_eot`。ほかに `[recording]` と `[watch]` セクションがあります。

データディレクトリの構成：

```
~/.config/workdive/            (0700)
├── workdive.toml              設定 v1
├── env                        (0600) 資格情報
├── models/sense-voice/        プロセス内 SenseVoice の重み（228 MB、バイナリには同梱されない）
├── run/                       runtime.lock、workdive.sock、daemon.log
├── recordings/                ローカル画面録画
└── telemetry/                 usage-*.jsonl / history-*.jsonl
```

---

## 安全とデータ境界

| モード | マシンから出るデータ | 送信先 |
| --- | --- | --- |
| `doctor` / `self-check` / `bench` | なし（設定済みエンドポイントへの TCP プローブのみ） | ローカルマシン |
| ローカル `Ollama` + ローカル音声 + `direct` / `os` | なし | `127.0.0.1` または LAN |
| ターン制 API（`DeepSeek`、OpenAI 互換、Anthropic） | HUD を除いたスクリーンショット + 指示テキスト | 設定した API エンドポイント |
| リアルタイム音声 + 画面（`Gemini Live`、`Qwen Omni`） | マイク音声 + 定期的なフレーム | 設定したリアルタイム API |

- 設定はリテラルの秘密情報を拒否します。資格情報は `0600` の `env` ファイルまたは環境変数にのみ置かれ、`SecretValue` でログへの漏洩を防ぎます。
- ローカル音声の経路（プロセス内 SenseVoice / `tools/stt`）は音声をマシン外に送りません。マイク音声をアップロードするのはリアルタイム音声モデル（Gemini Live / Qwen Omni）を選んだときだけです。モデルツールはクリップボードの内容を読み取らず（`clipboard_paste` はシステムの貼り付けショートカットを送るか、渡されたテキストを入力します）、資格情報にも触れません。
- ローカル録画は既定で無効で、`recordings/` にのみ書き込みます。

---

## リポジトリ構成

```
src/                    Rust デスクトッププロジェクト
├── main.rs / lib.rs    エントリとランタイムのディスパッチ
├── cli/                18 個の CLI サブコマンド + Linux 用 register（clap）
├── tui/                ratatui の 4 画面コンソールと初回ウィザード
├── control/            Control Owner、審査、権限、ゲート、モーション
├── models/             5 ロールのアダプター：speech / brain / decider / motor / verify / exchange / wire
├── desktop/            4 つのバックエンド：x11 / wayland / macos / win32
├── overlay/            HUD 描画とプラットフォームウィンドウ（macos / wayland / native / companion / wizard）
├── daemon/             常駐サービス、IPC v2、ACP uplink、watch
├── host/               Host trait と LocalHost / IpcHost
├── config/             workdive.toml v1、資格情報、メモリ、マイグレーション
├── audio/              マイク入力と再生
├── recording/          ローカル画面録画
├── telemetry/          使用量と履歴の台帳
├── i18n/               7 言語の文言
├── connect/            ホストの MCP 設定ライター
└── tray/               各プラットフォームのトレイ
android/                Android アプリ（Kotlin）と Gradle プロジェクト
├── app/src/main/java/com/workdive/overlay/
│   ├── agent/          PhoneAgent のツール呼び出しループ、AgentSession
│   ├── service/        AgentService フォアグラウンドサービス、ScreenCapture
│   ├── voice/          VoiceInput、LocalAsr（SenseVoice）
│   ├── input/          アクセシビリティサービス注入バックエンド
│   ├── model/          OpenAI 互換 ChatClient、モデル設定
│   └── ui/             ホーム、ガイド、設定、診断
tools/stt/              ローカル音声認識の起動スクリプト（whisper.cpp / SenseVoice）
scripts/                インストールスクリプト、macOS DMG パッケージングとランチャー
docs/                   アーキテクチャ、設定、CLI/TUI、プラットフォーム、システム設計
tests/                  統合テストスイート
assets/                 アイコン、図、デモ素材
```

---

## ビルドとテスト

**デスクトップ**（Rust 1.89+）：

```sh
cargo build --release --locked      # 出力：target/release/workdive
cargo test --locked                 # 305 個のライブラリテスト + 統合スイート（すべて通過）
cargo run --release -- doctor       # ローカル環境チェック
```

- `cargo test --lib`：305 個が通過。7 個の `ignored` テストは実際の画面権限、ローカル GPU ワーカー（CUDA）、grounder サービス、または自己署名 CA のフィクスチャが必要なため既定ではスキップされます。統合スイートは安全審査、制御、デーモン、設定マイグレーション、HUD 描画、音声 VAD などを網羅します。
- macOS のパッケージングは `scripts/build-dmg.sh` を使います。Linux ビルドは `--features wayland` を追加できます。

**Android**：上記の [Android アプリ](#android-アプリ) を参照してください（`./gradlew testDebugUnitTest assembleDebug`、22 個の JVM 単体テスト）。

---

## スクリーンショット

**macOS HUD（上部ピル + ローカル Confirm カード）**

<img alt="WorkDive macOS HUD：Ready、Listening、Running、Paused とローカル Confirm カード" src="../../assets/workdive-hud-macos.png" width="880">

<sub>アプリの実際の HUD レンダラー（tiny-skia + 同梱フォント、2x）から書き出した各状態：Ready、Listening（文字起こしがピル内にリアルタイム表示）、Running、Paused（操作者が触れる／キーを押す／アプリに戻った後に理由を表示）、そして物理クリックでのみ承認できるローカル `Confirm` カード。</sub>

**Android アプリ（vivo V2548A、実機）**

<img alt="WorkDive Android UI：Ready、Listening、Running、Result" src="../../assets/workdive-ui-android.png" width="880">

<sub>実機での 4 ステップ：Ready（話すか指示を入力し「実行」をタップ）→ Listening（オンデバイス Silero VAD + SenseVoice）→ Running（スクリーンショット、モデルの計画、アクセシビリティ注入、いつでも停止可能）→ Result。画面共有の同意ダイアログはありません。</sub>

---

## タスク実行時間

同じ決まったタスク — 電卓で `123+456=` を入力し Enter を押す（9 回の入力）— を、実際の制御エンジン上で 3 通りの方法で実行しました。各操作のレイテンシはこの Mac の `workdive bench`（Apple M2、v0.7.4 実測）による値です：キャプチャ p50 `120 ms`、モデルの 1 ターン `800 ms`、クラウド視覚検証 `2500 ms`、キー注入 `12 ms`。`tests/task_time_suite.rs` はこれらのレイテンシを実際の制御ループに注入して計時します（±0.05 s 以内で再現）。

| モード | モデルターン | 実時間 | キャプチャ | 検証 | 1 ステップあたり |
| --- | --- | --- | --- | --- | --- |
| **A. 1 ターンに 1 操作**（0.7.2 以前の既定） | 9 | **11.0 s** | 17 | 0 | ≈ 1.22 s |
| **B. guarded ブロック：9 回のクリック**（ステップごとにキャプチャ + 検証） | 1 | **28.3 s** | 27 | 9 | ≈ 3.14 s |
| **C. fast ブロック：文字列全体 + Enter**（0.7.32） | 1 | **1.25 s** | 2 | 0 | — |
| **D. fast ブロック：9 回のキー操作**（それでも最後に 1 フレーム） | 1 | **1.35 s** | 2 | 0 | ≈ 0.15 s |

- A → C は **11.0 s → 1.25 s（約 8.8 倍）**：モデルの往復 1 回、式を一度に入力、フレームは開始時と終了時の各 1 枚。B と比べると **28.3 s → 1.25 s（約 22 倍）** です。fast ブロックはステップごとのキャプチャとクラウド検証を省くためです。
- guarded ブロック（B）は空間的なステップに対してステップごとのキャプチャとクラウド検証を維持するため、9 回のクリックが最も遅くなります（**28.3 s**）。クリック・スクロール・ドラッグを含むステップはステップごとに検証されます。
- 9 回の個別キー操作の fast ブロック（D）も中間のキャプチャ／検証を省き、文字列一括の変種より 0.1 s しか増えません。
- 再現：`cargo test --test task_time_suite -- --nocapture --test-threads=1`。その他のプラットフォームとモデルのレイテンシは [docs/benchmarks.md](../benchmarks.md) にあります。

---

## 実測プラットフォーム

| 環境 | バイナリサイズ | 実測の要点 | サポート範囲 |
| --- | --- | --- | --- |
| **Linux X11** | `13.8 MiB`（v0.4.0 基準） | `5.74 ms` 1080p キャプチャ、`10.74 ms` 一時停止応答 | キャプチャ、入力、HUD、ローカル確認のすべて |
| **Linux Wayland** | 同上 | KWin `ScreenShot2` `21.24 ms`、Sway の動的スケーリング | ネイティブ Wayland の確認は fail-closed のまま。`--session x11` は XWayland を使用 |
| **macOS Apple Silicon** | `10.2 MiB`（v0.4.0 基準） | `5.57–10.63 ms p50` 物理入力の引き継ぎ解放 | ScreenCaptureKit + CGEvent + AppKit。現在のビルドはプロセス内 SenseVoice を含み約 30 MB |
| **Windows 10/11** | `11.4 MiB` | 100%/150% DPI のレイヤード HUD、トレイ復帰 | 混在 DPI のマルチモニタ同時利用は v0.4.x で計画中 |

計測方法の全体、Decider のベンチマーク、既知の制限は [docs/benchmarks.md](../benchmarks.md) にあります。

---

## WorkDive vs OpenAI Skydive

| 項目 | WorkDive | OpenAI Skydive |
| --- | --- | --- |
| **ライセンス** | `MIT OR Apache-2.0` オープンソース | プロプライエタリ |
| **モデル** | 5 つの交換可能なロールで任意のモデル | OpenAI モデルのみ |
| **プラットフォーム** | Linux（X11 / Wayland）、macOS、Windows、Android | macOS と Windows の ChatGPT アプリ（Linux / Android なし） |
| **配布と費用** | 単一バイナリ。ローカル経路は $0、または自分のキー | ChatGPT Pro / Business のサブスクリプション |
| **インターフェース** | TUI（7 言語）、CLI（18+1 コマンド）、MCP、ローカル ACP、Android アプリ | コンシューマ向けデスクトップ UI |

*比較情報は 2026 年 12 月時点。*

---

## ドキュメントとコミュニティ

- **ガイド**：[アーキテクチャと拡張](../architecture.md) · [設定（`v1` と v0.3 移行）](../configuration.md) · [CLI、TUI、ACP](../cli-and-tui.md) · [ベンチマークと注記](../benchmarks.md) · [macOS](../macos.md) · [Wayland と X11](../wayland.md) · [システム設計（中国語）](../system-design.zh-CN.md) · [Android](../../android/README.md)
- **Web と AI インデックス**：[ホームページ](https://gitee.com/jimibot/workdive/) · [`llms.txt`](https://gitee.com/jimibot/workdive/llms.txt) · [`SKILL.md`](../../skills/workdive/SKILL.md)
- **コミュニティとガバナンス**：[Discussions](https://gitee.com/jimibot/workdive/discussions) · [CONTRIBUTING.md](../../CONTRIBUTING.md) · [GOVERNANCE.md](../../GOVERNANCE.md) · [CODE_OF_CONDUCT.md](../../CODE_OF_CONDUCT.md) · [SECURITY.md](../../SECURITY.md) · [NOTICE](../../NOTICE) · [`MIT`](../../LICENSE-MIT) OR [`Apache-2.0`](../../LICENSE-APACHE)
