<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../../assets/workdive-logo-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="../../assets/workdive-logo-light.png">
  <img alt="WorkDive" src="../../assets/workdive-logo-light.png" width="300">
</picture>

# WorkDive

**Linux / macOS / Windows용 네이티브 Rust 데스크톱 제어 에이전트, 그리고 Android 컴패니언 앱.**
**음성이나 텍스트로 지시하면 어떤 모델이든 계획하고, 안전 게이트는 내 컴퓨터에 — 물리 입력 인계, 로컬 확인, Electron 없음.**

<p>
  <a href="../../README.md">English</a> |
  <a href="../../README.zh-CN.md">简体中文</a> |
  <a href="README.ja.md">日本語</a> |
  한국어 |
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

<img alt="WorkDive v0.7.32 개요: 데스크톱 에이전트와 Android 앱이 하나의 엔진을 공유" src="../../assets/workdive-overview.png" width="880">

<img alt="WorkDive v0.7.32 아키텍처: 데스크톱 런타임과 Android 에이전트 경로" src="../../assets/workdive-architecture.png" width="880">

<sub>위: 데스크톱 에이전트와 Android 앱은 하나의 엔진을 공유합니다(v0.7.32). 아래: 세 개의 신뢰 경계 — 진입점, Confirm 게이트가 있는 로컬 단일 작성자 런타임, 플랫폼 백엔드. Android에서는 접근성 스크린샷이 화면 공유 동의 대화상자를 대신합니다.</sub>

</div>

WorkDive는 로컬에서 동작하는 데스크톱 제어 에이전트입니다. 음성이나 텍스트 지시를 어떤 모델이든 계획하게 하고, 화면 캡처·포인터/키보드 제어·화면 주석으로 실행하며, 모델과 독립된 로컬 안전 게이트가 앞단을 지킵니다. Electron 셸은 없고, 기본 경로는 CUDA 없이 동작합니다. 저장소에는 독립 실행 가능한 **Android 앱**(Kotlin, 프로세스 내 음성 인식 + 접근성 입력)도 함께 들어 있습니다.

---

## 목차

- [핵심 기능](#핵심-기능)
- [아키텍처](#아키텍처)
- [기능 안내](#기능-안내)
- [Android 앱](#android-앱)
- [빠른 시작](#빠른-시작)
- [설정](#설정)
- [안전과 데이터 경계](#안전과-데이터-경계)
- [저장소 구성](#저장소-구성)
- [빌드와 테스트](#빌드와-테스트)
- [스크린샷](#스크린샷)
- [작업 실행 시간](#작업-실행-시간)
- [실측 플랫폼](#실측-플랫폼)
- [WorkDive vs OpenAI Skydive](#workdive-vs-openai-skydive)
- [문서와 커뮤니티](#문서와-커뮤니티)

---

## 핵심 기능

| 기능 | 내용 |
| --- | --- |
| **어떤 모델이든, 교체 가능한 5개 역할** | `Speech / Brain / Decide / Motor / Verify`를 독립적으로 설정합니다. `Brain`만 필수이며 기본값(`decide=local`, `motor=direct`, `verify=os`)은 CUDA 없이 동작합니다. |
| **하나의 바이너리, Electron 없음** | 모든 UI를 Rust(tiny-skia + cosmic-text)로 그리고 네이티브 창은 껍데기로만 씁니다. 현재 macOS 릴리스 바이너리는 프로세스 내 SenseVoice 런타임을 포함해 약 30 MB이며, 모델 가중치는 별도로 내려받습니다. |
| **로컬 안전 게이트** | 실행 모드(`standard` / `step_confirm` / `dry_run` / `guide`), 동작 페이싱(`calm` / `standard` / `fast`), 로컬 `Confirm` 카드, 반복 가드와 무진행 가드, 세션당 지출 한도. |
| **음성 상호작용** | 로컬 음성 인식: macOS / Windows 빌드는 sherpa-onnx로 프로세스 내 SenseVoice를 실행합니다(Python 불필요, 무음에서 끊어 확정). Linux 또는 모델 미설치 시 `tools/stt` 실행 스크립트(whisper.cpp / SenseVoice)나 임의의 OpenAI 호환 전사 엔드포인트로 폴백합니다. 실시간 음성 모델(Gemini Live / Qwen Omni)은 `passthrough`를 씁니다. |
| **하나의 제어면, 여러 진입점** | `workdive ui` 터미널 콘솔, 18개 범용 CLI 하위 명령(모두 `--json` 지원), MCP 서버(데스크톱 도구 6개), 로컬 ACP 업링크, 네이티브 HUD/트레이가 모두 같은 `Host` / daemon IPC를 구동합니다. |
| **4개 데스크톱 백엔드** | Linux X11, Linux Wayland(KWin / wlroots), macOS(ScreenCaptureKit + CGEvent + AppKit), Windows(GDI + SendInput + 레이어드 HUD). |
| **Android 앱** | 휴대폰에서 단독 실행: 온디바이스 SenseVoice가 지시를 인식하고, 스크린샷 + 도구 호출 루프가 계획하고, 접근성 서비스가 터치와 텍스트를 주입합니다. |

---

## 아키텍처

<img alt="WorkDive 아키텍처: 하나의 지시, 세 개의 신뢰 경계(데스크톱 런타임과 Android 앱)" src="../../assets/workdive-architecture.png" width="880">

<sub>하나의 지시, 세 개의 신뢰 경계 — 진입점은 키보드를 만지지 않고, 모델은 데스크톱을 만지지 않으며, 로컬 런타임만 만지고 언제든 손으로 멈출 수 있습니다. 왼쪽: 데스크톱 런타임(단일 Rust 바이너리: daemon + HUD + CLI). 오른쪽: Android 앱(Kotlin: 포그라운드 서비스 + 접근성 입력, 화면 공유 대화상자 없음).</sub>

---

## 기능 안내

### 1. 진입점

| 진입점 | 시작 방법 | 제공 기능 |
| --- | --- | --- |
| **터미널 콘솔** | `workdive ui` | 2단계 첫 실행 마법사(시스템 권한 → 모델 설정), 네 개 화면 `Live` / `Models` / `Activity` / `System`, 7개 언어. |
| **직접 세션** | `workdive run [--prompt TEXT] [--text-only] [--headless]` | 음성 또는 텍스트로 데스크톱 제어; 시작 시 로컬 음성 인식을 예열; `quit`으로 종료. |
| **코딩 에이전트용 MCP** | `workdive connect claude-code`(`codex` / `opencode` / `cursor` / `antigravity`) | WorkDive 자신의 MCP 항목만 추가/삭제하고 기존 프로바이더 설정은 건드리지 않습니다. 도구 6개를 노출합니다. |
| **로컬 ACP 업링크** | `workdive uplink list / prompt / cancel / steer / progress` | 로컬 CLI 에이전트(`claude-agent-acp`, `codex-acp`, `qwen --acp`, `gemini --acp`, `qodercli --acp`)를 구동하고 권한 요청을 네이티브 확인 카드로 보냅니다. |
| **상주 데몬** | `workdive daemon run / start / stop / status / logs` | 데스크톱 세션과 IPC를 소유하는 단일 작성자 백그라운드 프로세스; 다른 진입점은 같은 제어에 붙습니다. |
| **네이티브 HUD / 트레이** | `WorkDive.app` 열기 또는 `daemon run` | HUD 스타일 세 가지(Pill / Companion / Tray-only); 패널에서 모델과 스타일 전환, 일시정지/재개, 녹화, 종료. |

**범용 CLI 하위 명령 18개**: `config`, `provider`, `credential`, `ui`, `daemon`, `memory`, `session`, `record`, `uplink`, `connect`, `disconnect`, `usage`, `history`, `self-check`, `run`, `doctor`, `bench`, `mcp`. Linux의 `wayland` 기능 빌드에는 `register`가 더해져 19개가 됩니다. 모든 명령이 `--json`을 지원합니다.

**MCP 도구 6개**:

| 도구 | 용도 |
| --- | --- |
| `desktop_observe` | HUD를 뺀 JPEG와 모니터 지오메트리를 캡처; `monitor_id`, `max_size`, `roi`, `since_observation_id`를 받습니다. |
| `desktop_act` | 액션 하나, Update 또는 가드된 `workflow`(1~12단계, 각 단계 개별 심사, 선택적 `checkpoints`)를 관측 엔벨로프와 함께 제출; `return_observation`은 실행 후 프레임을 붙입니다. `guide`는 데스크톱 입력을 막고, `dry_run`은 계획만 돌려주며, `step_confirm`과 파괴적 작업은 로컬 확인을 요구합니다. |
| `overlay_annotate` | 최대 64개 도형 추가 — `circle`, `ellipse`, `box`, `arrow`, `line`, `curve`(2~64개 점의 매끄러운 스플라인 곡선), `label`(여러 줄 텍스트), `formula`(RaTeX로 로컬 조판하는 LaTeX 수식) — 각각 선택적 `color`(`ink`, `red`, `orange`, `yellow`, `green`, `blue`, `purple`, `pink`, `brown`, `white`, `black`, `grey`, `cyan`)와 `fill` 반투명 채우기를 받습니다. 빈 목록은 캔버스를 비웁니다. `guide` 모드에서만 사용할 수 있습니다. |
| `session_status` | 현재 세션 상태와 리비전 카운터를 읽습니다. |
| `session_resume` | 제어가 재개되었는지 읽기 전용으로 확인합니다. 일시정지, 중지, 편집, 대기 중인 검토는 해제할 수 없습니다. |
| `session_stop` | 자동화를 멈추고, 눌린 입력을 풀고, 오디오를 비웁니다. |

### 2. 제어 코어와 안전 게이트

- **단일 작성자**: `DesktopClaim`이 `~/.config/workdive/run/runtime.lock`에 어드바이저리 락을 걸어 데스크톱을 조작하는 프로세스를 한 번에 하나로 제한합니다. `Control Owner`가 세션 상태의 유일한 작성자이고 다른 진입점은 메시지만 보냅니다.
- **세션 상태 기계**: `Ready → Listening → Running → Paused / Editing / Reviewing / Terminated`. `Editing`은 HUD 내 텍스트 입력, `Reviewing`은 로컬 확인 대기입니다.
- **실행 모드**(`[control].execution_mode`):
  - `standard`(기본): 일상 작업은 바로 실행하고 위험한 작업은 로컬 `Confirm` 카드에서 멈춥니다.
  - `step_confirm`: 모든 작업을 실행 전에 로컬 확인합니다.
  - `dry_run`: 입력을 주입하지 않고 실행 계획만 만듭니다.
  - `guide`: 화면 주석만 허용하고 데스크톱 입력을 모두 막습니다.
- **동작 페이싱**(`[control].pacing`): `calm`(300 ms 호버, 누르기 전 포인터가 3 px 이상 벗어나면 취소) / `standard` / `fast`.
- **물리 입력 인계**(`[control].takeover_pauses = true`, 기본 켜짐): 포인터가 데드밴드를 넘어 움직이거나 아무 키나 누르면 세션을 일시정지하고 눌린 입력을 풉니다. 포인터는 운영자의 것이기 때문입니다. `deadband_px` 안의 미세한 흔들림은 무시합니다. 우연한 입력이 지켜보는 턴을 끊지 않게 하려면 `false`로 두십시오. `Esc`와 Stop 버튼은 항상 동작합니다.
- **즉시 정지**: `Esc` 한 번은 일시정지, 두 번은 즉시 종료(`Terminated`). HUD 끝의 일시정지/재생 버튼이나 `Space`로 일시정지/재개를 전환합니다.
- **로컬 확인**: 위험한 작업은 `Confirm` 카드에서 멈추고 물리 클릭 또는 전용 단축키만 승인할 수 있습니다. MCP, 합성 이벤트, 모델 자신은 승인할 수 없습니다. Wayland에서 백엔드가 입력 출처를 검증할 수 없으면 카드는 `Unavailable`을 돌려줍니다(fail-closed).
- **가드**: `RepeatGuard`가 같은 동작의 연속을 막고, `ProgressGuard`가 화면/포커스 진행이 없는 캡처가 3번 연속이면 일시정지하며, `SessionMeter` + `BudgetGuard`가 유료 호출을 세션 한도 전에 멈춥니다.
- **HUD 제외**: WorkDive는 캡처 프레임에서 자신의 오버레이를 뺍니다.

### 3. 5역할 추론 라우터

| 역할 | 하는 일 | 내장 기본값(모델 불필요) |
| --- | --- | --- |
| `speech` | 음성 인식, 또는 실시간 모델을 위한 원음 통과 | `disabled`(실시간 모델은 `passthrough`) |
| `brain` | 목표와 스크린샷을 읽고 다음 단계를 계획 | **단독 `run`에는 필수** |
| `decide` | 빠른 예/아니오/선택 가드(지시 대상 판정, 위험 승격, watch 조건) | `local`(결정적 규칙) |
| `motor` | 대상을 포인터 좌표로 변환 | `direct`(좌표 직결, CUDA 없음) |
| `verify` | 작업이 기대한 화면/창 상태를 바꿨는지 확인 | `os`(OS 조건 즉시 판정, CUDA 없음) |

- **프로바이더 kind 15종**: `openai-compat`, `openai-responses`, `anthropic`, `deepseek-chat`, `gemini-live`, `gemini-http`, `qwen-omni-realtime`, `ollama`, `sglang-omni`, `systemone`, `openai-decisions`, `openai-transcribe`, `openai-grounding`, `vla-msgpack`, `aggregate`.
- **명시적 모델 ID**: 범용/로컬 kind에서 `model`이 없으면 설정 오류입니다. 기본값이 정렬된 것은 `deepseek-chat`, `gemini-live`, `qwen-omni-realtime`뿐입니다.
- **프로바이더 재사용**: 하나의 프로바이더를 여러 역할이 공유하고 역할별로 `model`을 덮어쓸 수 있습니다.
- **자격 증명 격리**: 설정에는 참조(`api_key_env` / `credential_name`)만 쓰고 리터럴 키는 거부합니다. 비밀은 `~/.config/workdive/env`(0600)에 두며 stdin으로만 씁니다.
- **과금과 원격 측정**: 프로바이더 단가로 micro-USD를 추정해 일별 `usage-*.jsonl` / `history-*.jsonl`에 기록합니다.

### 4. 4개 데스크톱 백엔드

| 플랫폼 | 캡처 | 입력 주입 | 오버레이 |
| --- | --- | --- | --- |
| **Linux X11** | MIT-SHM(합성 폴백) | XTest + XI2 감시 | 네이티브 창, `overlay/x11.rs` |
| **Linux Wayland** | KWin `ScreenShot2` / portal ScreenCast / wlroots `grim` | portal RemoteDesktop 가상 포인터; 물리 출처를 검증할 때만 확인 가능 | `wlr-layer-shell`(`overlay/wayland/`) |
| **macOS** | ScreenCaptureKit(구형 시스템은 Quartz 폴백) | CGEvent 주입, `CGPreflight*` 권한 확인 | AppKit `NSPanel` 세 패널, 세이프 에어리어 인식 |
| **Windows** | GDI BitBlt | SendInput + CJK용 클립보드 입력 | 레이어드 창(DWM, 100% / 150% DPI), 트레이는 `TaskbarCreated`에서 복구 |

macOS는 **화면 기록, 손쉬운 사용, 입력 모니터링** 세 권한이 필요하며 첫 실행 그래픽 마법사가 하나씩 요청합니다. HUD는 자동 배율(0.5~3.0), 6개 도킹 앵커, `--hud-top-offset`의 노치 회피를 지원하고 어느 위치로든 끌어 `ui.hud_position`에 저장할 수 있습니다.

---

## Android 앱

`android/` 프로젝트는 독립 설치 가능한 앱(Kotlin, 패키지 `com.workdive.overlay`, `minSdk 33` / `targetSdk 36`)으로 데스크톱 데몬에 의존하지 않습니다.

```
마이크(음성 지시) ──► Silero VAD 게이트(APK assets/vad) ──► 온디바이스 SenseVoice(sherpa-onnx, 프로세스 내)
텍스트 입력칸 / 실행 캡슐 ────────────────────────────────────┤ 인식된 텍스트 지시
                                                                          ▼
                                  AgentService(포그라운드 서비스, microphone 타입)
                                                                          │
              ScreenCapture(AccessibilityService.takeScreenshot() → Bitmap, 긴 변 ≤1056)
                                                                          │
              PhoneAgent(OpenAI 호환 Chat Completions 함수 호출 루프, 도구 7개, ≤12단계)
                                                                          │ tap / long_press / swipe / input_text / press_key / open_app / scroll
                                                                          ▼
              InputBackend(AccessibilityService가 터치와 텍스트 주입)
```

- **말하는 중 실시간 표시**: `VoiceInput`이 백그라운드 스레드에서 500 ms마다 최근 7초 꼬리 창을 임시 디코딩하고(발화 감지 후 350 ms에 첫 실행) 홈 화면에 「听到：…」를 보여 줍니다. 끝의 무음이 900 ms 이어지면 최종 발화가 「指令：…」로 바뀌고 에이전트가 시작됩니다.
- **VAD**: 번들 Silero VAD 모델(1.8 MB, MIT, `assets/models/silero-vad/silero_vad.onnx`를 Gradle `vadAssets`로 APK에 포함)이 발화를 판정합니다. 검출기를 열 수 없을 때만 RMS 임계값으로 폴백합니다.
- **온디바이스 음성 인식**: SenseVoice-Small int8 모델(약 228 MB)은 **APK에 포함되지 않습니다**. 첫 실행 때 ModelScope(국내 CDN)에서 백그라운드로 자동 다운로드하고 실패하면 미러로 폴백하며, 4개 병렬 HTTP Range 연결에 이어받기와 SHA-256 검증을 거쳐 sherpa-onnx가 로드합니다. 설정 → 语音识别에서 진행률을 보여 주고 일시정지/재시도/삭제를 제공합니다.
- **동의 대화상자 없는 스크린샷**: 캡처는 `AccessibilityService.takeScreenshot()`(API 31+, `canTakeScreenshot="true"`)을 쓰므로 MediaProjection 프롬프트도 화면 공유 표시줄도 없습니다. 속도 제한에 걸리면 350 ms 후 한 번 재시도합니다. `FLAG_SECURE` 창은 캡처할 수 없습니다.
- **모델**: 기본값은 DeepSeek 공식 API(`https://api.deepseek.com/chat/completions` · `deepseek-chat`)이며 **API 키는 비어 있습니다**. 「设置 → 模型配置」에서 직접 키를 입력하세요(엔드포인트, 모델 ID, API 호출용 선택 HTTP 프록시도 편집 가능).
- **진단**: 「设置 → 诊断与测试」는 번들 샘플 WAV로 온디바이스 인식을 실행하고 로그를 보여 주어 "모델 문제"와 "마이크에 소리가 안 들어옴"을 구분합니다.
- **권한**: 마이크 + 접근성 서비스(제스처, 텍스트, 스크린샷 기능) + 알림. 오버레이 권한도 화면 공유 동의도 필요 없습니다.
- **자기 탭 방지**: 에이전트 실행 중에는 WorkDive 자체 UI 탭을 막고(Stop 버튼을 누르지 못하게) 상태 표시줄과 내비게이션 바를 건너뜁니다.

빌드와 단위 테스트(JDK 21 + Android SDK `platforms;android-36` + `build-tools;36.0.0`):

```sh
cd android
export JAVA_HOME=$(/usr/libexec/java_home -v 21)   # 또는 사용 중인 JDK 21 경로
./gradlew --no-daemon testDebugUnitTest assembleDebug
# 결과물: app/build/outputs/apk/debug/app-debug.apk(약 17 MB; 228 MB 음성 모델은 설치 후 다운로드)
```

`BuildConfig`의 내장 기본값은 DeepSeek 공식 API(`https://api.deepseek.com/chat/completions` · `deepseek-chat`)이고 **키는 포함하지 않습니다**. 로컬 빌드는 **gitignore된** `android/secrets.properties`(`DEFAULT_MODEL_ENDPOINT` / `DEFAULT_MODEL_ID` / `DEFAULT_MODEL_API_KEY`, 비우거나 없으면 내장 기본값)로 덮어쓸 수 있습니다. 자세한 사용법은 [android/README.md](../../android/README.md)를 보십시오.

---

## 빠른 시작

### 방법 1: 코딩 에이전트에게 맡기기

아래를 WorkBuddy, DeepSeek Harness 또는 OpenCode에 붙여넣으십시오:

```text
Read https://gitee.com/jimibot/workdive/raw/main/skills/workdive/SKILL.md and set up WorkDive for me. Install the binary, run `workdive doctor --json`, and register it with `workdive connect <claude-code|codex|opencode|cursor|antigravity>` without changing existing providers or environment variables.
```

다른 호스트(`workdive connect <claude-code|codex|opencode|cursor|antigravity>`)도 계속 동작합니다.

### 방법 2: 스크립트 또는 소스 설치(데스크톱)

```sh
# Linux 또는 macOS (Linux 릴리스 아카이브는 Wayland 지원 포함)
curl -fsSL https://gitee.com/jimibot/workdive/raw/main/scripts/install.sh | sh

# 소스에서 (Rust 1.89+; Linux에서는 --features wayland 추가)
cargo install --locked --git https://gitee.com/jimibot/workdive
```

```powershell
# Windows(PowerShell)
irm https://gitee.com/jimibot/workdive/raw/main/scripts/install.ps1 | iex
```

공식 사전 빌드 바이너리와 `SHA256SUMS`는 [Gitee Releases](https://gitee.com/jimibot/workdive/releases)에만 공개됩니다. 제3자 다운로드 사이트는 본 프로젝트와 무관하므로 실행 전에 해시를 확인하십시오.

<details>
<summary>v0.7.32 사전 빌드 아카이브와 첫 실행 안내</summary>

| 플랫폼 | 아카이브 | Target triple |
| --- | --- | --- |
| Windows x64 | `workdive-x86_64-pc-windows-msvc.zip` | `x86_64-pc-windows-msvc` |
| macOS Apple Silicon | `workdive-aarch64-apple-darwin.tar.gz` | `aarch64-apple-darwin` |
| macOS Intel | `workdive-x86_64-apple-darwin.tar.gz` | `x86_64-apple-darwin` |
| Linux x86_64 | `workdive-x86_64-unknown-linux-gnu.tar.gz` | `x86_64-unknown-linux-gnu` |
| Linux ARM64 | `workdive-aarch64-unknown-linux-gnu.tar.gz` | `aarch64-unknown-linux-gnu` |

- **Windows**: 바이너리에 Authenticode 서명이 없습니다. SmartScreen이 뜨면 **추가 정보 → 실행**을 누르십시오.
- **macOS**: 검증 후 `xattr -d com.apple.quarantine "$(command -v workdive)"`를 실행하고 화면 기록, 손쉬운 사용, 입력 모니터링을 허용합니다. 자세한 내용은 [docs/macos.md](../macos.md).
- **Linux**: 릴리스는 `GLIBC 2.39`(Ubuntu 24.04) 기준이며 X11과 Wayland를 함께 포함합니다. KDE Plasma 사용자는 `workdive register`를 한 번 실행합니다. 자세한 내용은 [docs/wayland.md](../wayland.md).

</details>

### 첫 실행

1. `workdive ui`를 실행하거나 데스크톱 앱을 엽니다. 로컬 macOS 데스크톱에서는 네이티브 설정 창이, 그 밖에서는 터미널 마법사가 뜹니다. 어느 쪽이든 시스템 권한, UI 언어, 모델 프로바이더(공식 API, SiliconFlow, ModelScope, OpenRouter, Kimi, 智谱 GLM 프리셋 또는 사용자 프로토콜), 로컬 음성 인식(Whisper / SenseVoice / 건너뛰기), 실행 모드와 페이싱을 묻습니다.
2. API 키 없이 환경을 확인하려면: `workdive doctor --json` 또는 `workdive self-check`.
3. 설정을 마쳤으면: `workdive run`으로 말하거나 지시를 입력하고, `workdive connect claude-code`로 데스크톱 도구를 코딩 에이전트에 붙입니다.

---

## 설정

설정은 `~/.config/workdive/workdive.toml`(`version = 1`)에 있습니다. 주석이 달린 템플릿은 [`workdive.example.toml`](../../workdive.example.toml)입니다. 최소 동작 예:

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
locale = "ko"
hud_style = "pill"            # pill | companion | tray-only
hud_anchor = "top-right"      # top-left | top-right | middle-left | middle-right | bottom-left | bottom-right
```

로컬 음성 인식(프로세스 내 SenseVoice)의 전형적인 설정:

```toml
[providers.local-stt]
kind = "openai-transcribe"
endpoint = "http://127.0.0.1:18190/v1"
model = "sensevoice"

[routing]
speech = "local-stt"
```

sherpa-onnx를 링크한 빌드(macOS / Windows)에서는 `speech`가 루프백 엔드포인트를 가리키고 모델 이름이 `sensevoice`일 때 인식이 외부 서버 없이 프로세스 내에서 실행됩니다. `~/.config/workdive/models/sense-voice/`에 가중치가 없으면 처음 바인딩할 때 228 MB ONNX 체크포인트를 백그라운드로 자동 내려받습니다(수동 단계 없음; 내려받기가 끝나면 다음 발화부터 성공). Whisper(539 MB)는 자동으로 받지 않습니다. 설정 → 음성 설정에서 「下载」를 누르거나 `WORKDIVE_STT_DOWNLOAD=1 tools/stt/whisper.sh`를 실행하십시오. 그 밖의 제어 키: `wake_enabled` / `wake_words`, `early_asr_ms` / `min_silence_ms` / `min_speech_ms`, `takeover_pauses`(기본 `true`), `action_block_enabled`, `max_session_micro_usd`, `speech_eot`; 그리고 `[recording]`, `[watch]` 섹션.

데이터 디렉터리 구성:

```
~/.config/workdive/            (0700)
├── workdive.toml              설정 v1
├── env                        (0600) 자격 증명
├── models/sense-voice/        프로세스 내 SenseVoice 가중치(228 MB, 바이너리에 미포함)
├── run/                       runtime.lock, workdive.sock, daemon.log
├── recordings/                로컬 화면 녹화
└── telemetry/                 usage-*.jsonl / history-*.jsonl
```

---

## 안전과 데이터 경계

| 모드 | 기기를 떠나는 데이터 | 목적지 |
| --- | --- | --- |
| `doctor` / `self-check` / `bench` | 없음(설정된 엔드포인트로의 TCP 프로브만) | 로컬 기기 |
| 로컬 `Ollama` + 로컬 음성 + `direct` / `os` | 없음 | `127.0.0.1` 또는 LAN |
| 턴 기반 API(`DeepSeek`, OpenAI 호환, Anthropic) | HUD를 뺀 스크린샷 + 지시 텍스트 | 설정한 API 엔드포인트 |
| 실시간 음성 + 화면(`Gemini Live`, `Qwen Omni`) | 마이크 오디오 + 주기적 프레임 | 설정한 실시간 API |

- 설정은 리터럴 비밀을 거부합니다. 자격 증명은 `0600` `env` 파일 또는 환경 변수에만 있고 `SecretValue`로 로그 누출을 막습니다.
- 로컬 음성 경로(프로세스 내 SenseVoice / `tools/stt`)는 오디오를 기기 밖으로 보내지 않습니다. 마이크 오디오를 올리는 것은 실시간 음성 모델(Gemini Live / Qwen Omni)을 골랐을 때뿐입니다. 모델 도구는 클립보드 내용을 읽지 않고(`clipboard_paste`는 시스템 붙여넣기 단축키를 보내거나 주어진 텍스트를 입력합니다) 자격 증명에도 닿지 않습니다.
- 로컬 녹화는 기본 꺼짐이며 `recordings/`에만 씁니다.

---

## 저장소 구성

```
src/                    Rust 데스크톱 프로젝트
├── main.rs / lib.rs    진입점과 런타임 디스패치
├── cli/                CLI 하위 명령 18개 + Linux register(clap)
├── tui/                ratatui 네 화면 콘솔과 첫 실행 마법사
├── control/            Control Owner, 심사, 권한, 게이트, 모션
├── models/             5역할 어댑터: speech / brain / decider / motor / verify / exchange / wire
├── desktop/            네 백엔드: x11 / wayland / macos / win32
├── overlay/            HUD 렌더링과 플랫폼 창(macos / wayland / native / companion / wizard)
├── daemon/             상주 서비스, IPC v2, ACP uplink, watch
├── host/               Host trait와 LocalHost / IpcHost
├── config/             workdive.toml v1, 자격 증명, 메모리, 마이그레이션
├── audio/              마이크 캡처와 재생
├── recording/          로컬 화면 녹화
├── telemetry/          사용량과 기록 장부
├── i18n/               7개 언어 문구
├── connect/            호스트 MCP 설정 작성기
└── tray/               플랫폼별 트레이
android/                Android 앱(Kotlin)과 Gradle 프로젝트
├── app/src/main/java/com/workdive/overlay/
│   ├── agent/          PhoneAgent 도구 호출 루프, AgentSession
│   ├── service/        AgentService 포그라운드 서비스, ScreenCapture
│   ├── voice/          VoiceInput, LocalAsr(SenseVoice)
│   ├── input/          접근성 서비스 주입 백엔드
│   ├── model/          OpenAI 호환 ChatClient, 모델 설정
│   └── ui/             홈, 안내, 설정, 진단
tools/stt/              로컬 음성 인식 실행 스크립트(whisper.cpp / SenseVoice)
scripts/                설치 스크립트, macOS DMG 패키징과 런처
docs/                   아키텍처, 설정, CLI/TUI, 플랫폼, 시스템 설계
tests/                  통합 테스트 스위트
assets/                 아이콘, 다이어그램, 데모 미디어
```

---

## 빌드와 테스트

**데스크톱**(Rust 1.89+):

```sh
cargo build --release --locked      # 결과물: target/release/workdive
cargo test --locked                 # 라이브러리 테스트 305개 + 통합 스위트(전부 통과)
cargo run --release -- doctor       # 로컬 환경 점검
```

- `cargo test --lib`: 305개 통과. 7개 `ignored` 테스트는 실제 화면 권한, 로컬 GPU 워커(CUDA), grounder 서비스 또는 자체 서명 CA 픽스처가 필요해 기본으로 건너뜁니다. 통합 스위트는 안전 심사, 제어, 데몬, 설정 마이그레이션, HUD 렌더링, 음성 VAD 등을 다룹니다.
- macOS 패키징은 `scripts/build-dmg.sh`를 씁니다. Linux 빌드는 `--features wayland`를 더할 수 있습니다.

**Android**: 위의 [Android 앱](#android-앱)을 보십시오(`./gradlew testDebugUnitTest assembleDebug`, JVM 단위 테스트 22개).

---

## 스크린샷

**macOS HUD(상단 알약 + 로컬 Confirm 카드)**

<img alt="WorkDive macOS HUD: Ready, Listening, Running, Paused와 로컬 Confirm 카드" src="../../assets/workdive-hud-macos.png" width="880">

<sub>앱의 실제 HUD 렌더러(tiny-skia + 번들 글꼴, 2x)로 내보낸 각 상태: Ready, Listening(전사가 알약 안에 실시간 표시), Running, Paused(운영자가 만지거나 키를 누르거나 앱으로 돌아온 뒤 이유 표시), 그리고 물리 클릭으로만 승인되는 로컬 `Confirm` 카드.</sub>

**Android 앱(vivo V2548A, 실기)**

<img alt="WorkDive Android UI: Ready, Listening, Running, Result" src="../../assets/workdive-ui-android.png" width="880">

<sub>실기에서의 네 단계: Ready(말하거나 지시를 입력하고 「执行」 탭) → Listening(온디바이스 Silero VAD + SenseVoice) → Running(스크린샷, 모델 계획, 접근성 주입, 언제든 정지) → Result. 화면 공유 동의 대화상자는 없습니다.</sub>

---

## 작업 실행 시간

같은 결정적 작업 — 계산기에 `123+456=`를 입력하고 Enter 누르기(입력 9회) — 을 실제 제어 엔진에서 세 가지 방식으로 돌렸습니다. 각 단계 지연은 이 Mac의 `workdive bench`(Apple M2, v0.7.4 실측) 값입니다: 캡처 p50 `120 ms`, 모델 1턴 `800 ms`, 클라우드 시각 검증 `2500 ms`, 키 주입 `12 ms`. `tests/task_time_suite.rs`가 이 지연을 실제 제어 루프에 주입해 시간을 잽니다(±0.05 s 내 재현).

| 모드 | 모델 턴 | 벽시계 | 캡처 | 검증 | 단계당 |
| --- | --- | --- | --- | --- | --- |
| **A. 턴마다 동작 하나**(0.7.2 이전 기본) | 9 | **11.0 s** | 17 | 0 | ≈ 1.22 s |
| **B. guarded 블록: 클릭 9회**(단계마다 캡처 + 검증) | 1 | **28.3 s** | 27 | 9 | ≈ 3.14 s |
| **C. fast 블록: 문자열 전체 + Enter**(0.7.32) | 1 | **1.25 s** | 2 | 0 | — |
| **D. fast 블록: 키 단계 9개**(그래도 마지막에 한 프레임) | 1 | **1.35 s** | 2 | 0 | ≈ 0.15 s |

- A → C는 **11.0 s → 1.25 s(약 8.8배)**: 모델 왕복 1회, 식을 한 번에 입력, 시작과 끝에 각각 프레임 1장. B와 비교하면 **28.3 s → 1.25 s(약 22배)** 이며, fast 블록은 단계별 캡처와 클라우드 검증을 건너뛰기 때문입니다.
- guarded 블록(B)은 공간 단계마다 캡처와 클라우드 검증을 유지하므로 클릭 9회가 가장 느립니다(**28.3 s**). 클릭, 스크롤, 드래그가 들어간 단계는 단계마다 검증됩니다.
- 키 9개를 개별 단계로 보낸 fast 블록(D)도 중간 캡처/검증을 건너뛰어 문자열 일괄 입력보다 0.1 s만 더 듭니다.
- 재현: `cargo test --test task_time_suite -- --nocapture --test-threads=1`. 다른 플랫폼과 모델 지연은 [docs/benchmarks.md](../benchmarks.md)에 있습니다.

---

## 실측 플랫폼

| 환경 | 바이너리 크기 | 실측 요점 | 지원 범위 |
| --- | --- | --- | --- |
| **Linux X11** | `13.8 MiB`(v0.4.0 기준) | `5.74 ms` 1080p 캡처, `10.74 ms` 일시정지 응답 | 캡처, 입력, HUD, 로컬 확인 전부 |
| **Linux Wayland** | 동일 | KWin `ScreenShot2` `21.24 ms`, Sway 동적 배율 | 네이티브 Wayland 확인은 fail-closed 유지; `--session x11`은 XWayland 사용 |
| **macOS Apple Silicon** | `10.2 MiB`(v0.4.0 기준) | `5.57–10.63 ms p50` 물리 입력 인계 해제 | ScreenCaptureKit + CGEvent + AppKit; 현재 빌드는 프로세스 내 SenseVoice를 포함해 약 30 MB |
| **Windows 10/11** | `11.4 MiB` | 100%/150% DPI 레이어드 HUD, 트레이 복구 | 혼합 DPI 다중 모니터 동시 사용은 v0.4.x 계획 |

전체 측정 방법, Decider 벤치마크, 알려진 제한은 [docs/benchmarks.md](../benchmarks.md)에 있습니다.

---

## WorkDive vs OpenAI Skydive

| 항목 | WorkDive | OpenAI Skydive |
| --- | --- | --- |
| **라이선스** | `MIT OR Apache-2.0` 오픈소스 | 독점 |
| **모델** | 교체 가능한 5역할에 어떤 모델이든 | OpenAI 모델만 |
| **플랫폼** | Linux(X11 / Wayland), macOS, Windows, Android | macOS와 Windows ChatGPT 앱(Linux / Android 없음) |
| **배포와 비용** | 단일 바이너리; 로컬 경로 $0 또는 직접 가진 키 | ChatGPT Pro / Business 구독 |
| **인터페이스** | TUI(7개 언어), CLI(18+1 명령), MCP, 로컬 ACP, Android 앱 | 소비자용 데스크톱 UI |

*비교 정보는 2026년 12월 기준.*

---

## 문서와 커뮤니티

- **안내서**: [아키텍처와 확장](../architecture.md) · [설정(`v1` 및 v0.3 마이그레이션)](../configuration.md) · [CLI, TUI, ACP](../cli-and-tui.md) · [벤치마크와 메모](../benchmarks.md) · [macOS](../macos.md) · [Wayland와 X11](../wayland.md) · [시스템 설계(중국어)](../system-design.zh-CN.md) · [Android](../../android/README.md)
- **웹과 AI 인덱스**: [홈페이지](https://gitee.com/jimibot/workdive/) · [`llms.txt`](https://gitee.com/jimibot/workdive/llms.txt) · [`SKILL.md`](../../skills/workdive/SKILL.md)
- **커뮤니티와 거버넌스**: [Discussions](https://gitee.com/jimibot/workdive/discussions) · [CONTRIBUTING.md](../../CONTRIBUTING.md) · [GOVERNANCE.md](../../GOVERNANCE.md) · [CODE_OF_CONDUCT.md](../../CODE_OF_CONDUCT.md) · [SECURITY.md](../../SECURITY.md) · [NOTICE](../../NOTICE) · [`MIT`](../../LICENSE-MIT) OR [`Apache-2.0`](../../LICENSE-APACHE)
