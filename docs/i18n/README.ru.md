<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../../assets/workdive-logo-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="../../assets/workdive-logo-light.png">
  <img alt="WorkDive" src="../../assets/workdive-logo-light.png" width="300">
</picture>

# WorkDive

**Нативный агент управления рабочим столом на Rust для Linux / macOS / Windows, плюс отдельное приложение для Android.**
**Скажите или напишите инструкцию, доверьте план любой модели, а шлюз безопасности оставьте на своей машине — физический перехват, локальное подтверждение, без Electron.**

<p>
  <a href="../../README.md">English</a> |
  <a href="../../README.zh-CN.md">简体中文</a> |
  <a href="README.ja.md">日本語</a> |
  <a href="README.ko.md">한국어</a> |
  <a href="README.es.md">Español</a> |
  <a href="README.pt-BR.md">Português</a> |
  Русский
</p>

<p>
  <a href="https://gitee.com/jimibot/workdive/releases/tag/v0.7.32"><img alt="Release v0.7.32" src="https://img.shields.io/badge/release-v0.7.32-D94E28?style=flat-square"></a>
  <a href="../../LICENSE-MIT"><img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-111214?style=flat-square"></a>
  <img alt="Platforms" src="https://img.shields.io/badge/platform-Linux%20|%20macOS%20|%20Windows%20|%20Android-555555?style=flat-square">
  <a href="../../skills/workdive/SKILL.md"><img alt="Works with WorkBuddy, DeepSeek Harness, OpenCode" src="https://img.shields.io/badge/works%20with-WorkBuddy%20|%20DeepSeek%20Harness%20|%20OpenCode-111214?style=flat-square"></a>
</p>

<img alt="WorkDive v0.7.32 обзор: настольный агент и приложение Android используют один движок" src="../../assets/workdive-overview.png" width="880">

<img alt="WorkDive v0.7.32 архитектура: пути настольного рантайма и агента Android" src="../../assets/workdive-architecture.png" width="880">

<sub>Сверху: настольный агент и приложение Android используют один движок (v0.7.32). Снизу: три контура доверия — точки входа, локальный рантайм с единственным писателем и шлюзом Confirm, а также платформенные бэкенды; в Android скриншоты через службу доступности заменяют диалог согласия на демонстрацию экрана.</sub>

</div>

WorkDive — локальный агент управления рабочим столом: он превращает голосовую или текстовую инструкцию в захват экрана, управление указателем/клавиатурой и разметку на экране, которую планирует любая модель, за локальным шлюзом безопасности, не зависящим от модели. Оболочки Electron нет, а путь по умолчанию работает без CUDA. В репозитории также есть отдельное **приложение Android** (Kotlin, распознавание речи в процессе + ввод через службу доступности).

---

## Содержание

- [Возможности](#возможности)
- [Архитектура](#архитектура)
- [Руководство по возможностям](#руководство-по-возможностям)
- [Приложение Android](#приложение-android)
- [Быстрый старт](#быстрый-старт)
- [Настройка](#настройка)
- [Безопасность и граница данных](#безопасность-и-граница-данных)
- [Структура репозитория](#структура-репозитория)
- [Сборка и тесты](#сборка-и-тесты)
- [Скриншоты](#скриншоты)
- [Время выполнения задачи](#время-выполнения-задачи)
- [Измеренные платформы](#измеренные-платформы)
- [WorkDive и OpenAI Skydive](#workdive-и-openai-skydive)
- [Документация и сообщество](#документация-и-сообщество)

---

## Возможности

| Возможность | Подробности |
| --- | --- |
| **Любая модель, пять сменных ролей** | `Speech / Brain / Decide / Motor / Verify` настраиваются независимо; обязательна только `Brain`, а значения по умолчанию (`decide=local`, `motor=direct`, `verify=os`) работают без CUDA. |
| **Один бинарник, без Electron** | Весь интерфейс рисуется на Rust (tiny-skia + cosmic-text), нативные окна служат только оболочкой; текущий релизный бинарник для macOS занимает ~30 MB вместе с рантаймом SenseVoice в процессе, веса модели скачиваются отдельно. |
| **Локальный шлюз безопасности** | Режимы выполнения (`standard` / `step_confirm` / `dry_run` / `guide`), темп действий (`calm` / `standard` / `fast`), локальная карточка `Confirm`, защиты от повторов и отсутствия прогресса, лимит трат на сессию. |
| **Голосовое взаимодействие** | Локальное распознавание речи: сборки для macOS / Windows запускают SenseVoice в процессе через sherpa-onnx (без Python, подтверждение по паузам); Linux или отсутствующая модель откатываются к скриптам `tools/stt` (whisper.cpp / SenseVoice) либо к любому OpenAI-совместимому эндпоинту транскрипции. Голосовые модели реального времени (Gemini Live / Qwen Omni) используют `passthrough`. |
| **Одна поверхность управления, много входов** | Консоль `workdive ui`, 18 общих подкоманд CLI (все с `--json`), MCP-сервер (6 инструментов рабочего стола), локальные ACP-каналы и нативные HUD/трей управляют одним `Host` / IPC демона. |
| **Четыре бэкенда рабочего стола** | Linux X11, Linux Wayland (KWin / wlroots), macOS (ScreenCaptureKit + CGEvent + AppKit), Windows (GDI + SendInput + многослойный HUD). |
| **Приложение Android** | Работает на телефоне самостоятельно: SenseVoice на устройстве распознаёт инструкцию, цикл «снимок экрана + вызовы инструментов» планирует, а служба доступности вводит касания и текст. |

---

## Архитектура

<img alt="Архитектура WorkDive: одна инструкция, три контура доверия (настольный рантайм и приложение Android)" src="../../assets/workdive-architecture.png" width="880">

<sub>Одна инструкция, три контура доверия — точки входа не касаются клавиатуры, модели не касаются рабочего стола, и только локальный рантайм делает это, всегда с возможностью остановить вручную. Слева: настольный рантайм (один бинарник на Rust: daemon + HUD + CLI). Справа: приложение Android (Kotlin: служба переднего плана + ввод через службу доступности, без диалога демонстрации экрана).</sub>

---

## Руководство по возможностям

### 1. Точки входа

| Поверхность | Как запустить | Что получите |
| --- | --- | --- |
| **Терминальная консоль** | `workdive ui` | Двухэтапный мастер первого запуска (права системы, затем настройка модели); четыре экрана `Live` / `Models` / `Activity` / `System`; 7 языков. |
| **Прямая сессия** | `workdive run [--prompt TEXT] [--text-only] [--headless]` | Голосовое или текстовое управление рабочим столом; локальная речь прогревается при старте; `quit` завершает работу. |
| **MCP для агентов кода** | `workdive connect claude-code` (`codex` / `opencode` / `cursor` / `antigravity`) | Добавляет или удаляет только запись MCP самого WorkDive, не трогая существующую конфигурацию провайдеров; открывает 6 инструментов. |
| **Локальные ACP-каналы** | `workdive uplink list / prompt / cancel / steer / progress` | Управляет локальными CLI-агентами (`claude-agent-acp`, `codex-acp`, `qwen --acp`, `gemini --acp`, `qodercli --acp`) и направляет запросы разрешений в нативную карточку подтверждения. |
| **Резидентный демон** | `workdive daemon run / start / stop / status / logs` | Фоновый процесс с единственным писателем, владеющий сессией рабочего стола и IPC; остальные точки входа подключаются к тому же управлению. |
| **Нативные HUD / трей** | открыть `WorkDive.app` или `daemon run` | Три стиля HUD (Pill / Companion / только трей); панель переключает модель и стиль, ставит на паузу/возобновляет, записывает и закрывает. |

**18 общих подкоманд CLI**: `config`, `provider`, `credential`, `ui`, `daemon`, `memory`, `session`, `record`, `uplink`, `connect`, `disconnect`, `usage`, `history`, `self-check`, `run`, `doctor`, `bench`, `mcp`; сборки Linux с возможностью `wayland` добавляют `register` (всего 19). Все поддерживают `--json`.

**Шесть инструментов MCP**:

| Инструмент | Назначение |
| --- | --- |
| `desktop_observe` | Снимает JPEG без HUD и геометрию мониторов; принимает `monitor_id`, `max_size`, `roi`, `since_observation_id`. |
| `desktop_act` | Отправляет одно действие, Update или защищённый `workflow` (1–12 шагов, каждый допускается отдельно, необязательные `checkpoints`) с конвертом наблюдения; `return_observation` прикладывает кадр после действия. `guide` блокирует ввод, `dry_run` возвращает план, `step_confirm` и разрушительные действия требуют локального подтверждения. |
| `overlay_annotate` | Добавляет до 64 фигур — `circle`, `ellipse`, `box`, `arrow`, `line`, `curve` (плавная сплайн-кривая по 2–64 точкам), `label` (многострочные заметки), `formula` (LaTeX-формулы, набираемые локально через RaTeX) — у каждой необязательный `color` (`ink`, `red`, `orange`, `yellow`, `green`, `blue`, `purple`, `pink`, `brown`, `white`, `black`, `grey`, `cyan`) и заливка `fill`; пустой список очищает холст; доступно только в режиме `guide`. |
| `session_status` | Читает текущее состояние сессии и счётчики ревизий. |
| `session_resume` | Проверка только на чтение, возобновлено ли управление; не сбрасывает паузу, остановку, редактирование или ожидающую проверку. |
| `session_stop` | Останавливает автоматизацию, отпускает удерживаемый ввод и сбрасывает аудио. |

### 2. Ядро управления и шлюз безопасности

- **Единственный писатель**: `DesktopClaim` берёт рекомендательную блокировку на `~/.config/workdive/run/runtime.lock`, чтобы рабочим столом управлял только один процесс; `Control Owner` — единственный писатель состояния сессии, остальные точки входа лишь шлют ему сообщения.
- **Конечный автомат сессии**: `Ready → Listening → Running → Paused / Editing / Reviewing / Terminated`. `Editing` — ввод текста внутри HUD; `Reviewing` — ожидание локального подтверждения.
- **Режимы выполнения** (`[control].execution_mode`):
  - `standard` (по умолчанию): обычные действия выполняются сразу, рискованные останавливаются на локальной карточке `Confirm`.
  - `step_confirm`: каждое действие требует локального подтверждения заранее.
  - `dry_run`: строит план выполнения без ввода.
  - `guide`: разрешает только разметку на экране; блокирует любой ввод.
- **Темп действий** (`[control].pacing`): `calm` (пауза 300 ms, отмена при отклонении указателя ≥ 3 px перед нажатием) / `standard` / `fast`.
- **Физический перехват** (`[control].takeover_pauses = true`, включён по умолчанию): сдвиг указателя за пределы мёртвой зоны или нажатие любой клавиши ставит сессию на паузу и отпускает удерживаемый ввод, потому что указатель принадлежит оператору; дрожание внутри `deadband_px` игнорируется. Установите `false`, если случайный ввод не должен прерывать наблюдаемый ход; `Esc` и кнопка Stop работают всегда.
- **Мгновенная остановка**: один `Esc` — пауза, двойной `Esc` — немедленное завершение (`Terminated`); кнопка паузы/воспроизведения в конце HUD или `Space` переключают паузу/возобновление.
- **Локальное подтверждение**: рискованные действия останавливаются на карточке `Confirm`, которую может одобрить только физический клик или эксклюзивное сочетание клавиш; MCP, синтетические события и сама модель этого не могут. В Wayland, если бэкенд не может проверить происхождение ввода, карточка возвращает `Unavailable` (fail-closed).
- **Защиты**: `RepeatGuard` блокирует повторяющиеся одинаковые действия, `ProgressGuard` ставит на паузу после 3 подряд снимков без прогресса экрана/фокуса, а `SessionMeter` + `BudgetGuard` останавливают платные вызовы до превышения лимита сессии.
- **Исключение HUD**: WorkDive убирает собственный оверлей из захваченных кадров.

### 3. Роутер инференса на пять ролей

| Роль | Задача | Встроенное значение (без модели) |
| --- | --- | --- |
| `speech` | Речь в текст или пропуск сырого аудио для моделей реального времени | `disabled` (`passthrough` для моделей реального времени) |
| `brain` | Читает цель и скриншот, планирует следующий шаг | **Обязательна для одиночного `run`** |
| `decide` | Быстрые защиты да/нет/выбор (адресация, эскалация риска, условия watch) | `local` (детерминированные правила) |
| `motor` | Преобразует цель в координаты указателя | `direct` (прямые координаты, без CUDA) |
| `verify` | Проверяет, изменило ли действие ожидаемое состояние экрана/окна | `os` (мгновенные предикаты ОС, без CUDA) |

- **15 видов провайдеров**: `openai-compat`, `openai-responses`, `anthropic`, `deepseek-chat`, `gemini-live`, `gemini-http`, `qwen-omni-realtime`, `ollama`, `sglang-omni`, `systemone`, `openai-decisions`, `openai-transcribe`, `openai-grounding`, `vla-msgpack`, `aggregate`.
- **Явные ID моделей**: общие/локальные виды без `model` дают ошибку конфигурации; встроенные значения сохранены только у `deepseek-chat`, `gemini-live` и `qwen-omni-realtime`.
- **Переиспользуемые провайдеры**: один провайдер может обслуживать несколько ролей, каждая переопределяет `model`.
- **Изоляция учетных данных**: конфигурация хранит только ссылки (`api_key_env` / `credential_name`), буквальные ключи отклоняются. Секреты лежат в `~/.config/workdive/env` (0600) и пишутся только через stdin.
- **Биллинг и телеметрия**: оценка в micro-USD по каждому провайдеру, запись в `usage-*.jsonl` / `history-*.jsonl` по дням.

### 4. Четыре бэкенда рабочего стола

| Платформа | Захват | Ввод | Оверлей |
| --- | --- | --- | --- |
| **Linux X11** | MIT-SHM (откат через композицию) | XTest + мониторинг XI2 | Нативное окно, `overlay/x11.rs` |
| **Linux Wayland** | KWin `ScreenShot2` / portal ScreenCast / wlroots `grim` | виртуальный указатель portal RemoteDesktop; подтверждение только при проверяемом физическом источнике | `wlr-layer-shell` (`overlay/wayland/`) |
| **macOS** | ScreenCaptureKit (откат на Quartz в старых системах) | инъекция CGEvent с проверками прав `CGPreflight*` | Три панели AppKit `NSPanel`, с учётом безопасной зоны |
| **Windows** | GDI BitBlt | SendInput + ввод через буфер обмена для CJK | Многослойное окно (DWM, 100% / 150% DPI), трей восстанавливается по `TaskbarCreated` |

macOS нужны три разрешения: **Запись экрана, Универсальный доступ и Мониторинг ввода**; графический мастер первого запуска запрашивает их по очереди. HUD поддерживает автомасштаб (0.5–3.0), шесть якорей привязки, обход выреза через `--hud-top-offset` и перетаскивание в любое положение с сохранением в `ui.hud_position`.

---

## Приложение Android

Проект `android/` — самостоятельное устанавливаемое приложение (Kotlin, пакет `com.workdive.overlay`, `minSdk 33` / `targetSdk 36`), не зависящее от настольного демона.

```
микрофон (голосовая инструкция) ──► шлюз Silero VAD (APK assets/vad) ──► SenseVoice на устройстве (sherpa-onnx, в процессе)
поле текста / кнопка «执行» ───────────────────────────────────────────────┤ распознанная текстовая инструкция
                                                                          ▼
                                  AgentService (служба переднего плана, тип microphone)
                                                                          │
              ScreenCapture (AccessibilityService.takeScreenshot() → Bitmap, длинная сторона ≤1056)
                                                                          │
              PhoneAgent (цикл вызовов функций Chat Completions, совместимый с OpenAI, 7 инструментов, ≤12 шагов)
                                                                          │ tap / long_press / swipe / input_text / press_key / open_app / scroll
                                                                          ▼
              InputBackend (AccessibilityService вводит касания и текст)
```

- **Живая транскрипция во время речи**: `VoiceInput` каждые 500 ms декодирует скользящее окно последних 7 с в фоновом потоке (первый запуск через 350 ms после обнаружения речи) и показывает 「听到：…」 на главном экране; после 900 ms тишины в конце последняя фраза заменяется на 「指令：…」 и запускает агента.
- **VAD**: встроенная модель Silero VAD (1.8 MB, MIT, `assets/models/silero-vad/silero_vad.onnx`, попадает в APK через Gradle `vadAssets`) определяет наличие речи; порог RMS используется только как запасной, если детектор не открывается.
- **Распознавание речи на устройстве**: модель SenseVoice-Small int8 (~228 MB) **не входит в APK**; она автоматически скачивается в фоне при первом запуске с ModelScope (национальный CDN) с зеркалами, 4 параллельных HTTP Range-соединения с докачкой и проверкой SHA-256, затем загружается sherpa-onnx. Настройки → 语音识别 показывает прогресс и предлагает паузу/повтор/удаление.
- **Снимки без диалогов согласия**: захват идёт через `AccessibilityService.takeScreenshot()` (API 31+, `canTakeScreenshot="true"`), поэтому нет ни запроса MediaProjection, ни индикатора демонстрации экрана; при ограничении частоты повтор через 350 ms. Окна `FLAG_SECURE` снять нельзя.
- **Модели**: по умолчанию используется официальный API DeepSeek (`https://api.deepseek.com/chat/completions` · `deepseek-chat`) с **пустым API-ключом**; укажите свой ключ в 「设置 → 模型配置」, где также меняются эндпоинт, ID модели и необязательный HTTP-прокси для вызовов.
- **Диагностика**: 「设置 → 诊断与测试」 запускает распознавание на устройстве по встроенному WAV-образцу и показывает журналы, отделяя «плохую модель» от «микрофон ничего не слышал».
- **Разрешения**: микрофон + служба доступности (жесты, текст, снимки) + уведомления; без разрешения на оверлей и без согласия на демонстрацию экрана.
- **Защита от самокасаний**: пока агент работает, касания собственного интерфейса WorkDive блокируются (чтобы модель не нажала Stop), а строки состояния и навигации пропускаются.

Сборка и модульные тесты (JDK 21 + Android SDK `platforms;android-36` + `build-tools;36.0.0`):

```sh
cd android
export JAVA_HOME=$(/usr/libexec/java_home -v 21)   # или путь к вашему JDK 21
./gradlew --no-daemon testDebugUnitTest assembleDebug
# результат: app/build/outputs/apk/debug/app-debug.apk (~17 MB; модель речи 228 MB скачивается после установки)
```

Встроенное значение в `BuildConfig` — официальный API DeepSeek (`https://api.deepseek.com/chat/completions` · `deepseek-chat`), **без ключа**; локальная сборка может переопределить его через `android/secrets.properties` (**игнорируется git**; `DEFAULT_MODEL_ENDPOINT` / `DEFAULT_MODEL_ID` / `DEFAULT_MODEL_API_KEY`, пусто или отсутствует = встроенное значение). Подробнее в [android/README.md](../../android/README.md).

---

## Быстрый старт

### Вариант 1: поручить установку агенту для кода

Вставьте это в WorkBuddy, DeepSeek Harness или OpenCode:

```text
Read https://gitee.com/jimibot/workdive/raw/main/skills/workdive/SKILL.md and set up WorkDive for me. Install the binary, run `workdive doctor --json`, and register it with `workdive connect <claude-code|codex|opencode|cursor|antigravity>` without changing existing providers or environment variables.
```

Другие хосты (`workdive connect <claude-code|codex|opencode|cursor|antigravity>`) тоже продолжают работать.

### Вариант 2: установка скриптом или из исходников (рабочий стол)

```sh
# Linux или macOS (релизные архивы Linux включают поддержку Wayland)
curl -fsSL https://gitee.com/jimibot/workdive/raw/main/scripts/install.sh | sh

# Из исходников (Rust 1.89+; на Linux добавьте --features wayland)
cargo install --locked --git https://gitee.com/jimibot/workdive
```

```powershell
# Windows (PowerShell)
irm https://gitee.com/jimibot/workdive/raw/main/scripts/install.ps1 | iex
```

Официальные готовые бинарники и `SHA256SUMS` публикуются только в [Gitee Releases](https://gitee.com/jimibot/workdive/releases); сторонние сайты не аффилированы, поэтому проверяйте хэши перед запуском.

<details>
<summary>Готовые архивы v0.7.32 и заметки первого запуска</summary>

| Платформа | Архив | Target triple |
| --- | --- | --- |
| Windows x64 | `workdive-x86_64-pc-windows-msvc.zip` | `x86_64-pc-windows-msvc` |
| macOS Apple Silicon | `workdive-aarch64-apple-darwin.tar.gz` | `aarch64-apple-darwin` |
| macOS Intel | `workdive-x86_64-apple-darwin.tar.gz` | `x86_64-apple-darwin` |
| Linux x86_64 | `workdive-x86_64-unknown-linux-gnu.tar.gz` | `x86_64-unknown-linux-gnu` |
| Linux ARM64 | `workdive-aarch64-unknown-linux-gnu.tar.gz` | `aarch64-unknown-linux-gnu` |

- **Windows**: бинарники без подписи Authenticode; при предупреждении SmartScreen нажмите **Подробнее → Выполнить в любом случае**.
- **macOS**: после проверки выполните `xattr -d com.apple.quarantine "$(command -v workdive)"` и выдайте Запись экрана, Универсальный доступ и Мониторинг ввода. См. [docs/macos.md](../macos.md).
- **Linux**: релизы собраны под `GLIBC 2.39` (Ubuntu 24.04) с X11 и Wayland; пользователям KDE Plasma один раз выполнить `workdive register`. См. [docs/wayland.md](../wayland.md).

</details>

### Первый запуск

1. Выполните `workdive ui` (или откройте настольное приложение): на локальном рабочем столе macOS появится нативное окно настройки, в остальных случаях — мастер в терминале. В обоих случаях он спрашивает системные разрешения, затем язык, провайдера модели (официальные API, SiliconFlow, ModelScope, OpenRouter, Kimi, пресеты Zhipu GLM или пользовательский протокол), локальное распознавание речи (Whisper / SenseVoice / пропустить), режим выполнения и темп.
2. Проверить машину без API-ключей: `workdive doctor --json` или `workdive self-check`.
3. После настройки: `workdive run`, чтобы говорить или печатать команды, либо `workdive connect claude-code`, чтобы подключить инструменты рабочего стола к агенту кода.

---

## Настройка

Конфигурация находится в `~/.config/workdive/workdive.toml` (`version = 1`); шаблон с комментариями — [`workdive.example.toml`](../../workdive.example.toml). Минимальный рабочий пример:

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
locale = "ru"
hud_style = "pill"            # pill | companion | tray-only
hud_anchor = "top-right"      # top-left | top-right | middle-left | middle-right | bottom-left | bottom-right
```

Типичная настройка локального распознавания речи (SenseVoice в процессе):

```toml
[providers.local-stt]
kind = "openai-transcribe"
endpoint = "http://127.0.0.1:18190/v1"
model = "sensevoice"

[routing]
speech = "local-stt"
```

В сборках с sherpa-onnx (macOS / Windows), когда `speech` указывает на loopback-эндпоинт с именем модели `sensevoice`, распознавание идёт в процессе без внешнего сервера; если весов в `~/.config/workdive/models/sense-voice/` нет, при первой привязке автоматически скачивается контрольная точка ONNX на 228 MB в фоне (без ручных действий; следующая фраза сработает, как только она появится). Whisper (539 MB) никогда не скачивается сам: нажмите «Скачать» в Настройки → Речь (или выполните `WORKDIVE_STT_DOWNLOAD=1 tools/stt/whisper.sh`). Другие ключи управления: `wake_enabled` / `wake_words`, `early_asr_ms` / `min_silence_ms` / `min_speech_ms`, `takeover_pauses` (по умолчанию `true`), `action_block_enabled`, `max_session_micro_usd`, `speech_eot`; плюс секции `[recording]` и `[watch]`.

Структура каталога данных:

```
~/.config/workdive/            (0700)
├── workdive.toml              конфигурация v1
├── env                        (0600) учетные данные
├── models/sense-voice/        веса SenseVoice в процессе (228 MB, не в бинарнике)
├── run/                       runtime.lock, workdive.sock, daemon.log
├── recordings/                локальные записи экрана
└── telemetry/                 usage-*.jsonl / history-*.jsonl
```

---

## Безопасность и граница данных

| Режим | Данные, покидающие машину | Назначение |
| --- | --- | --- |
| `doctor` / `self-check` / `bench` | Нет (только TCP-проверки настроенных эндпоинтов) | Локальная машина |
| Локальный `Ollama` + локальная речь + `direct` / `os` | Нет | `127.0.0.1` или ваша LAN |
| Пошаговый API (`DeepSeek`, OpenAI-совместимый, Anthropic) | Скриншоты без HUD + текст инструкции | Настроенный эндпоинт API |
| Голос и экран реального времени (`Gemini Live`, `Qwen Omni`) | Аудио микрофона + периодические кадры | Настроенный realtime API |

- Конфигурация отвергает буквальные секреты; учетные данные хранятся только в файле `env` с правами `0600` или в переменных окружения, обёрнутых в `SecretValue` против утечек в журналы.
- Пути локальной речи (SenseVoice в процессе / `tools/stt`) никогда не отправляют аудио за пределы машины; аудио микрофона загружается только при выборе голосовой модели реального времени (Gemini Live / Qwen Omni). Инструменты модели не читают содержимое буфера обмена (`clipboard_paste` отправляет системное сочетание вставки или вводит данный текст) и не касаются учетных данных.
- Локальная запись по умолчанию выключена и пишет только в `recordings/`.

---

## Структура репозитория

```
src/                    Настольный проект на Rust
├── main.rs / lib.rs    вход и диспетчер рантайма
├── cli/                18 подкоманд CLI + Linux register (clap)
├── tui/                консоль ratatui на четыре экрана и мастер первого запуска
├── control/            Control Owner, допуск, полномочия, шлюз, движение
├── models/             адаптеры пяти ролей: speech / brain / decider / motor / verify / exchange / wire
├── desktop/            четыре бэкенда: x11 / wayland / macos / win32
├── overlay/            отрисовка HUD и платформенные окна (macos / wayland / native / companion / wizard)
├── daemon/             резидентная служба, IPC v2, ACP uplink, watch
├── host/               трейт Host и LocalHost / IpcHost
├── config/             workdive.toml v1, учетные данные, память, миграция
├── audio/              захват микрофона и воспроизведение
├── recording/          локальная запись экрана
├── telemetry/          журналы использования и истории
├── i18n/               тексты на 7 языках
├── connect/            писатели MCP-конфигурации хостов
└── tray/               трей для каждой платформы
android/                приложение Android (Kotlin) и проект Gradle
├── app/src/main/java/com/workdive/overlay/
│   ├── agent/          цикл вызовов инструментов PhoneAgent, AgentSession
│   ├── service/        служба переднего плана AgentService, ScreenCapture
│   ├── voice/          VoiceInput, LocalAsr (SenseVoice)
│   ├── input/          бэкенд ввода через службу доступности
│   ├── model/          OpenAI-совместимый ChatClient, настройка модели
│   └── ui/             главная, руководство, настройки, диагностика
tools/stt/              запуск локальной речи (whisper.cpp / SenseVoice)
scripts/                скрипты установки, сборка DMG для macOS и лаунчер
docs/                   архитектура, конфигурация, CLI/TUI, платформы, системный дизайн
tests/                  интеграционные наборы тестов
assets/                 иконки, схемы, демонстрационные материалы
```

---

## Сборка и тесты

**Рабочий стол** (Rust 1.89+):

```sh
cargo build --release --locked      # результат: target/release/workdive
cargo test --locked                 # 305 тестов библиотеки + интеграционные наборы (все проходят)
cargo run --release -- doctor       # проверка локальной среды
```

- `cargo test --lib`: 305 проходят; 7 тестов `ignored` требуют реальных прав экрана, локальных GPU-воркеров (CUDA), сервиса grounder или самоподписанного CA-фикстура, поэтому по умолчанию пропускаются. Интеграционные наборы покрывают допуск безопасности, управление, демон, миграцию конфигурации, отрисовку HUD, VAD речи и другое.
- Упаковка для macOS использует `scripts/build-dmg.sh`; сборки Linux могут добавить `--features wayland`.

**Android**: см. [Приложение Android](#приложение-android) выше (`./gradlew testDebugUnitTest assembleDebug`, 22 модульных теста JVM).

---

## Скриншоты

**HUD macOS (верхняя пилюля + локальная карточка Confirm)**

<img alt="HUD WorkDive на macOS: Ready, Listening, Running, Paused и локальная карточка Confirm" src="../../assets/workdive-hud-macos.png" width="880">

<sub>Экспортировано из настоящего рендерера HUD приложения (tiny-skia + встроенные шрифты, 2x): Ready, Listening (транскрипция в реальном времени внутри пилюли), Running, Paused (показывает причину после того, как оператор коснулся/нажал клавишу/вернулся в приложение) и локальная карточка `Confirm`, которую может одобрить только физический клик.</sub>

**Приложение Android (vivo V2548A, реальное устройство)**

<img alt="Интерфейс WorkDive на Android: Ready, Listening, Running, Result" src="../../assets/workdive-ui-android.png" width="880">

<sub>Четыре шага на телефоне: Ready (скажите или введите инструкцию, нажмите «执行») → Listening (Silero VAD на устройстве + SenseVoice) → Running (снимок, план модели, ввод через службу доступности, остановка в любой момент) → Result. Без диалога согласия на демонстрацию экрана.</sub>

---

## Время выполнения задачи

Одна и та же детерминированная задача — ввести `123+456=` в калькуляторе и нажать Enter (9 вводов) — прогнана через настоящий движок управления тремя способами. Задержки по операциям взяты из `workdive bench` на этом Mac (Apple M2, измерено в v0.7.4): захват p50 `120 ms`, один ход модели `800 ms`, облачная визуальная проверка `2500 ms`, ввод клавиш `12 ms`. `tests/task_time_suite.rs` вставляет эти задержки в реальный цикл управления и замеряет время (повторяемо в пределах ±0.05 s).

| Режим | Ходов модели | Время | Снимков | Проверок | На шаг |
| --- | --- | --- | --- | --- | --- |
| **A. Одно действие на ход** (по умолчанию до 0.7.2) | 9 | **11.0 s** | 17 | 0 | ≈ 1.22 s |
| **B. Защищённый блок: 9 кликов** (снимок + проверка на шаг) | 1 | **28.3 s** | 27 | 9 | ≈ 3.14 s |
| **C. Быстрый блок: вся строка + Enter** (0.7.32) | 1 | **1.25 s** | 2 | 0 | — |
| **D. Быстрый блок: 9 шагов клавиш** (всё равно один финальный кадр) | 1 | **1.35 s** | 2 | 0 | ≈ 0.15 s |

- A → C: **11.0 s → 1.25 s (≈8.8×)**: один обмен с моделью, выражение вводится за раз, один кадр в начале и один в конце; против B это **28.3 s → 1.25 s (≈22×)**, потому что быстрый блок пропускает пошаговые снимки и облачную проверку;
- защищённый блок (B) сохраняет снимки и облачную проверку на шаг для пространственных шагов, поэтому 9 кликов — самое медленное (**28.3 s**): шаги с кликом, прокруткой или перетаскиванием проверяются пошагово;
- быстрый блок из девяти отдельных клавиш (D) тоже пропускает промежуточные снимки/проверки и стоит лишь на 0.1 s больше, чем вариант с целой строкой;
- Воспроизвести: `cargo test --test task_time_suite -- --nocapture --test-threads=1`. Другие платформы и задержки моделей — в [docs/benchmarks.md](../benchmarks.md).

---

## Измеренные платформы

| Среда | Размер бинарника | Ключевые замеры | Область поддержки |
| --- | --- | --- | --- |
| **Linux X11** | `13.8 MiB` (база v0.4.0) | `5.74 ms` захват 1080p, `10.74 ms` отклик на паузу | Полные захват, ввод, HUD и локальное подтверждение |
| **Linux Wayland** | то же | KWin `ScreenShot2` `21.24 ms`, динамическое масштабирование Sway | Подтверждение остаётся fail-closed в нативном Wayland; `--session x11` использует XWayland |
| **macOS Apple Silicon** | `10.2 MiB` (база v0.4.0) | `5.57–10.63 ms p50` освобождение при физическом перехвате | ScreenCaptureKit + CGEvent + AppKit; текущая сборка добавляет SenseVoice в процессе и занимает ~30 MB |
| **Windows 10/11** | `11.4 MiB` | Многослойный HUD 100%/150% DPI, восстановление трея | Одновременные мониторы со смешанным DPI запланированы на v0.4.x |

Полная методика, бенчмарки Decider и известные ограничения — в [docs/benchmarks.md](../benchmarks.md).

---

## WorkDive и OpenAI Skydive

| Параметр | WorkDive | OpenAI Skydive |
| --- | --- | --- |
| **Лицензия** | `MIT OR Apache-2.0`, открытый код | Проприетарная |
| **Модели** | Любая модель на 5 сменных ролях | Только модели OpenAI |
| **Платформы** | Linux (X11 / Wayland), macOS, Windows, Android | Приложение ChatGPT для macOS и Windows (без Linux / Android) |
| **Поставка и стоимость** | Один бинарник; локальный путь за $0 или свои ключи | Подписка ChatGPT Pro / Business |
| **Интерфейсы** | TUI (7 языков), CLI (18+1 команд), MCP, локальный ACP, приложение Android | Потребительский интерфейс для рабочего стола |

*Данные сравнения на декабрь 2026 года.*

---

## Документация и сообщество

- **Руководства**: [Архитектура и расширение](../architecture.md) · [Настройка (`v1` и миграция v0.3)](../configuration.md) · [CLI, TUI и ACP](../cli-and-tui.md) · [Бенчмарки и заметки](../benchmarks.md) · [macOS](../macos.md) · [Wayland и X11](../wayland.md) · [Системный дизайн (китайский)](../system-design.zh-CN.md) · [Android](../../android/README.md)
- **Сайт и индекс для ИИ**: [Главная](https://gitee.com/jimibot/workdive/) · [`llms.txt`](https://gitee.com/jimibot/workdive/llms.txt) · [`SKILL.md`](../../skills/workdive/SKILL.md)
- **Сообщество и управление**: [Discussions](https://gitee.com/jimibot/workdive/discussions) · [CONTRIBUTING.md](../../CONTRIBUTING.md) · [GOVERNANCE.md](../../GOVERNANCE.md) · [CODE_OF_CONDUCT.md](../../CODE_OF_CONDUCT.md) · [SECURITY.md](../../SECURITY.md) · [NOTICE](../../NOTICE) · [`MIT`](../../LICENSE-MIT) OR [`Apache-2.0`](../../LICENSE-APACHE)
