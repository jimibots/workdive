<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../../assets/workdive-logo-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="../../assets/workdive-logo-light.png">
  <img alt="WorkDive" src="../../assets/workdive-logo-light.png" width="300">
</picture>

# WorkDive

**Agente nativo de control de escritorio en Rust para Linux / macOS / Windows, más una app complementaria para Android.**
**Habla o escribe una instrucción, deja que cualquier modelo la planifique y mantén la compuerta de seguridad en tu máquina — toma física del control, confirmación local, cero Electron.**

<p>
  <a href="../../README.md">English</a> |
  <a href="../../README.zh-CN.md">简体中文</a> |
  <a href="README.ja.md">日本語</a> |
  <a href="README.ko.md">한국어</a> |
  Español |
  <a href="README.pt-BR.md">Português</a> |
  <a href="README.ru.md">Русский</a>
</p>

<p>
  <a href="https://gitee.com/jimibot/workdive/releases/tag/v0.7.32"><img alt="Release v0.7.32" src="https://img.shields.io/badge/release-v0.7.32-D94E28?style=flat-square"></a>
  <a href="../../LICENSE-MIT"><img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-111214?style=flat-square"></a>
  <img alt="Platforms" src="https://img.shields.io/badge/platform-Linux%20|%20macOS%20|%20Windows%20|%20Android-555555?style=flat-square">
  <a href="../../skills/workdive/SKILL.md"><img alt="Works with WorkBuddy, DeepSeek Harness, OpenCode" src="https://img.shields.io/badge/works%20with-WorkBuddy%20|%20DeepSeek%20Harness%20|%20OpenCode-111214?style=flat-square"></a>
</p>

<img alt="WorkDive v0.7.32 panorámica: el agente de escritorio y la app Android comparten un motor" src="../../assets/workdive-overview.png" width="880">

<img alt="WorkDive v0.7.32 arquitectura: rutas del runtime de escritorio y del agente Android" src="../../assets/workdive-architecture.png" width="880">

<sub>Arriba: el agente de escritorio y la app Android comparten un motor (v0.7.32). Abajo: tres carriles de confianza — puntos de entrada, el runtime local de escritor único con su compuerta Confirm y los backends de plataforma; en Android, las capturas de accesibilidad sustituyen al diálogo de consentimiento para compartir pantalla.</sub>

</div>

WorkDive es un agente local de control de escritorio: convierte una instrucción hablada o escrita en captura de pantalla, control de puntero/teclado y anotación en pantalla, planificada por cualquier modelo, tras una compuerta de seguridad local independiente del modelo. Sin capa Electron, y la ruta predeterminada funciona sin CUDA. El repositorio también incluye una **app Android** independiente (Kotlin, reconocimiento de voz en proceso + inyección por accesibilidad).

---

## Contenido

- [Capacidades](#capacidades)
- [Arquitectura](#arquitectura)
- [Guía de funciones](#guía-de-funciones)
- [App Android](#app-android)
- [Inicio rápido](#inicio-rápido)
- [Configuración](#configuración)
- [Seguridad y límite de datos](#seguridad-y-límite-de-datos)
- [Estructura del repositorio](#estructura-del-repositorio)
- [Compilar y probar](#compilar-y-probar)
- [Capturas de pantalla](#capturas-de-pantalla)
- [Tiempo de ejecución de tareas](#tiempo-de-ejecución-de-tareas)
- [Plataformas medidas](#plataformas-medidas)
- [WorkDive vs OpenAI Skydive](#workdive-vs-openai-skydive)
- [Documentación y comunidad](#documentación-y-comunidad)

---

## Capacidades

| Capacidad | Detalle |
| --- | --- |
| **Cualquier modelo, cinco roles intercambiables** | `Speech / Brain / Decide / Motor / Verify` se configuran por separado; solo `Brain` es obligatorio y los valores predeterminados (`decide=local`, `motor=direct`, `verify=os`) no necesitan CUDA. |
| **Un binario, sin Electron** | Toda la interfaz se dibuja en Rust (tiny-skia + cosmic-text) y las ventanas nativas solo son envoltorios; el binario de lanzamiento actual para macOS ocupa ~30 MB con el runtime SenseVoice en proceso, y los pesos del modelo se descargan aparte. |
| **Compuerta de seguridad local** | Modos de ejecución (`standard` / `step_confirm` / `dry_run` / `guide`), ritmo de acciones (`calm` / `standard` / `fast`), tarjeta local `Confirm`, guardas de repetición y de falta de progreso, y límite de gasto por sesión. |
| **Interacción por voz** | Reconocimiento de voz local: las compilaciones de macOS / Windows ejecutan SenseVoice en proceso con sherpa-onnx (sin Python, confirmando en las pausas); Linux o un modelo ausente recurren a los scripts `tools/stt` (whisper.cpp / SenseVoice) o a cualquier endpoint de transcripción compatible con OpenAI. Los modelos de voz en tiempo real (Gemini Live / Qwen Omni) usan `passthrough`. |
| **Una superficie de control, muchas entradas** | La consola `workdive ui`, los 18 subcomandos CLI generales (todos con `--json`), un servidor MCP (6 herramientas de escritorio), los uplinks ACP locales y el HUD/bandeja nativos accionan el mismo `Host` / IPC del daemon. |
| **Cuatro backends de escritorio** | Linux X11, Linux Wayland (KWin / wlroots), macOS (ScreenCaptureKit + CGEvent + AppKit), Windows (GDI + SendInput + HUD por capas). |
| **App Android** | Se ejecuta sola en el teléfono: SenseVoice en el dispositivo reconoce la instrucción, un bucle de captura + llamadas a herramientas planifica y un servicio de accesibilidad inyecta toques y texto. |

---

## Arquitectura

<img alt="Arquitectura de WorkDive: una instrucción, tres carriles de confianza (runtime de escritorio y app Android)" src="../../assets/workdive-architecture.png" width="880">

<sub>Una instrucción, tres carriles de confianza — los puntos de entrada nunca tocan tu teclado, los modelos nunca tocan tu escritorio y solo el runtime local lo hace, siempre detenible a mano. Izquierda: el runtime de escritorio (un único binario Rust: daemon + HUD + CLI). Derecha: la app Android (Kotlin: servicio en primer plano + inyección por accesibilidad, sin diálogo de compartir pantalla).</sub>

---

## Guía de funciones

### 1. Puntos de entrada

| Superficie | Cómo iniciar | Qué obtienes |
| --- | --- | --- |
| **Consola de terminal** | `workdive ui` | Asistente inicial en dos etapas (permisos del sistema y luego configuración del modelo); cuatro vistas `Live` / `Models` / `Activity` / `System`; 7 idiomas. |
| **Sesión directa** | `workdive run [--prompt TEXT] [--text-only] [--headless]` | Control del escritorio por voz o texto; la voz local se precalienta al arrancar; `quit` sale. |
| **MCP para agentes de código** | `workdive connect claude-code` (`codex` / `opencode` / `cursor` / `antigravity`) | Añade o quita solo la entrada MCP de WorkDive, sin tocar la configuración de proveedores existente; expone 6 herramientas. |
| **Uplinks ACP locales** | `workdive uplink list / prompt / cancel / steer / progress` | Acciona agentes CLI locales (`claude-agent-acp`, `codex-acp`, `qwen --acp`, `gemini --acp`, `qodercli --acp`) y envía las solicitudes de permiso a la tarjeta de confirmación nativa. |
| **Daemon residente** | `workdive daemon run / start / stop / status / logs` | Proceso en segundo plano de escritor único que posee la sesión de escritorio y el IPC; las demás entradas se conectan al mismo control. |
| **HUD / bandeja nativos** | Abrir `WorkDive.app` o `daemon run` | Tres estilos de HUD (Pill / Companion / solo bandeja); el panel cambia de modelo y estilo, pausa/reanuda, graba y sale. |

**18 subcomandos CLI generales**: `config`, `provider`, `credential`, `ui`, `daemon`, `memory`, `session`, `record`, `uplink`, `connect`, `disconnect`, `usage`, `history`, `self-check`, `run`, `doctor`, `bench`, `mcp`; las compilaciones Linux con la característica `wayland` añaden `register` (19 en total). Todos admiten `--json`.

**Seis herramientas MCP**:

| Herramienta | Propósito |
| --- | --- |
| `desktop_observe` | Captura un JPEG sin el HUD más la geometría de los monitores; admite `monitor_id`, `max_size`, `roi`, `since_observation_id`. |
| `desktop_act` | Envía una acción, un Update o un `workflow` protegido (1–12 pasos, cada uno admitido por separado, `checkpoints` opcionales) con el sobre de observación; `return_observation` añade el fotograma posterior. `guide` bloquea la entrada del escritorio, `dry_run` devuelve un plan, y `step_confirm` y las acciones destructivas exigen confirmación local. |
| `overlay_annotate` | Añade hasta 64 figuras — `circle`, `ellipse`, `box`, `arrow`, `line`, `curve` (spline suave por 2–64 puntos), `label` (notas multilínea), `formula` (matemáticas LaTeX compuestas localmente con RaTeX) — cada una con un `color` opcional (`ink`, `red`, `orange`, `yellow`, `green`, `blue`, `purple`, `pink`, `brown`, `white`, `black`, `grey`, `cyan`) y un relleno `fill` translúcido; una lista vacía borra el lienzo; solo disponible en modo `guide`. |
| `session_status` | Lee el estado actual de la sesión y los contadores de revisión. |
| `session_resume` | Comprobación de solo lectura de si el control se reanudó; no puede limpiar pausa, parada, edición ni una revisión pendiente. |
| `session_stop` | Detiene la automatización, libera la entrada retenida y vacía el audio. |

### 2. Núcleo de control y compuerta de seguridad

- **Escritor único**: `DesktopClaim` toma un bloqueo consultivo en `~/.config/workdive/run/runtime.lock` para que solo un proceso opere el escritorio a la vez; `Control Owner` es el único escritor del estado de sesión y los demás puntos de entrada solo le envían mensajes.
- **Máquina de estados de sesión**: `Ready → Listening → Running → Paused / Editing / Reviewing / Terminated`. `Editing` es la entrada de texto dentro del HUD; `Reviewing` espera la confirmación local.
- **Modos de ejecución** (`[control].execution_mode`):
  - `standard` (predeterminado): las acciones rutinarias se ejecutan directamente; las riesgosas se detienen en la tarjeta local `Confirm`.
  - `step_confirm`: toda acción exige confirmación local antes de ejecutarse.
  - `dry_run`: genera un plan de ejecución sin inyectar entrada.
  - `guide`: permite solo anotación en pantalla; bloquea toda la entrada del escritorio.
- **Ritmo de acciones** (`[control].pacing`): `calm` (300 ms de espera, cancela si el puntero se desvía ≥ 3 px antes de pulsar) / `standard` / `fast`.
- **Toma física del control** (`[control].takeover_pauses = true`, activado por defecto): mover el puntero más allá de la banda muerta o pulsar cualquier tecla pausa la sesión y libera las entradas retenidas, porque el puntero pertenece al operador; un pequeño temblor dentro de `deadband_px` se ignora. Ponlo en `false` cuando la entrada accidental no deba interrumpir un turno vigilado; `Esc` y el botón Stop siempre funcionan.
- **Parada instantánea**: un `Esc` pausa; dos `Esc` terminan de inmediato (`Terminated`); el botón de pausa/reproducción al final del HUD o `Space` alternan pausa/reanudar.
- **Confirmación local**: las acciones riesgosas se detienen en la tarjeta `Confirm`, que solo un clic físico o un atajo exclusivo pueden aprobar; MCP, los eventos sintéticos y el propio modelo no pueden aprobarla. En Wayland, si el backend no puede verificar el origen de la entrada, la tarjeta devuelve `Unavailable` (a prueba de fallos).
- **Guardas**: `RepeatGuard` bloquea acciones idénticas repetidas, `ProgressGuard` pausa tras 3 capturas consecutivas sin progreso de pantalla/enfoque, y `SessionMeter` + `BudgetGuard` detienen las llamadas de pago antes de superar el límite de sesión.
- **Exclusión del HUD**: WorkDive omite su propia superposición de los fotogramas capturados.

### 3. Enrutador de inferencia de cinco roles

| Rol | Tarea | Valor predeterminado integrado (sin modelo) |
| --- | --- | --- |
| `speech` | Voz a texto, o pasar el audio en bruto para modelos en tiempo real | `disabled` (`passthrough` para modelos en tiempo real) |
| `brain` | Leer el objetivo y la captura, planificar el siguiente paso | **Obligatorio para `run` en solitario** |
| `decide` | Guardas rápidas de sí/no/elección (direccionamiento, escalada de riesgo, condiciones de watch) | `local` (reglas deterministas) |
| `motor` | Traducir un objetivo a coordenadas de puntero | `direct` (coordenadas directas, sin CUDA) |
| `verify` | Comprobar si una acción cambió el estado esperado de pantalla/ventana | `os` (predicados instantáneos del sistema operativo, sin CUDA) |

- **15 tipos de proveedor**: `openai-compat`, `openai-responses`, `anthropic`, `deepseek-chat`, `gemini-live`, `gemini-http`, `qwen-omni-realtime`, `ollama`, `sglang-omni`, `systemone`, `openai-decisions`, `openai-transcribe`, `openai-grounding`, `vla-msgpack`, `aggregate`.
- **IDs de modelo explícitos**: los tipos genéricos/locales sin `model` fallan en la configuración; solo `deepseek-chat`, `gemini-live` y `qwen-omni-realtime` conservan valores predeterminados alineados.
- **Proveedores reutilizables**: un proveedor puede servir a varios roles, cada uno sobrescribiendo `model`.
- **Aislamiento de credenciales**: la configuración guarda solo referencias (`api_key_env` / `credential_name`); las claves literales se rechazan. Los secretos viven en `~/.config/workdive/env` (0600) y solo se escriben por stdin.
- **Facturación y telemetría**: micro-USD estimados por proveedor, escritos en `usage-*.jsonl` / `history-*.jsonl` por día.

### 4. Cuatro backends de escritorio

| Plataforma | Captura | Inyección de entrada | Superposición |
| --- | --- | --- | --- |
| **Linux X11** | MIT-SHM (respaldo por composición) | XTest + monitorización XI2 | Ventana nativa, `overlay/x11.rs` |
| **Linux Wayland** | KWin `ScreenShot2` / portal ScreenCast / wlroots `grim` | puntero virtual por portal RemoteDesktop; confirmación solo cuando el origen físico es verificable | `wlr-layer-shell` (`overlay/wayland/`) |
| **macOS** | ScreenCaptureKit (respaldo Quartz en sistemas antiguos) | inyección CGEvent con comprobaciones de permiso `CGPreflight*` | Tres paneles AppKit `NSPanel`, conscientes del área segura |
| **Windows** | GDI BitBlt | SendInput + entrada por portapapeles para CJK | Ventana por capas (DWM, 100% / 150% DPI), la bandeja se recupera en `TaskbarCreated` |

macOS necesita tres permisos: **Grabación de pantalla, Accesibilidad y Monitorización de entrada**; el asistente gráfico inicial los solicita uno a uno. El HUD admite escalado automático (0.5–3.0), seis anclajes de acoplamiento, evitar el notch con `--hud-top-offset` y se puede arrastrar a cualquier posición y guardar en `ui.hud_position`.

---

## App Android

El proyecto `android/` es una app instalable independiente (Kotlin, paquete `com.workdive.overlay`, `minSdk 33` / `targetSdk 36`) que no depende del daemon de escritorio.

```
micrófono (instrucción de voz) ──► compuerta Silero VAD (APK assets/vad) ──► SenseVoice en el dispositivo (sherpa-onnx, en proceso)
campo de texto / botón Ejecutar ───────────────────────────────────────────┤ instrucción de texto reconocida
                                                                           ▼
                                  AgentService (servicio en primer plano, tipo micrófono)
                                                                           │
              ScreenCapture (AccessibilityService.takeScreenshot() → Bitmap, lado largo ≤1056)
                                                                           │
              PhoneAgent (bucle de llamadas a funciones Chat Completions compatible con OpenAI, 7 herramientas, ≤12 pasos)
                                                                           │ tap / long_press / swipe / input_text / press_key / open_app / scroll
                                                                           ▼
              InputBackend (AccessibilityService inyecta toques y texto)
```

- **Transcripción en vivo mientras hablas**: `VoiceInput` decodifica una ventana deslizante de los últimos 7 s cada 500 ms en un hilo en segundo plano (primer tick a los 350 ms de detectar voz) y muestra 「听到：…」 en la pantalla de inicio; tras 900 ms de silencio final, la última frase la sustituye por 「指令：…」 y arranca el agente.
- **VAD**: un modelo Silero VAD incluido (1.8 MB, MIT, `assets/models/silero-vad/silero_vad.onnx` enviado en el APK mediante Gradle `vadAssets`) decide si hay voz; el umbral RMS solo es respaldo cuando el detector no puede abrirse.
- **Reconocimiento de voz en el dispositivo**: el modelo SenseVoice-Small int8 (~228 MB) **no se incluye en el APK**; se descarga automáticamente en segundo plano en el primer arranque desde ModelScope (CDN nacional) con espejos de respaldo, 4 conexiones HTTP Range en paralelo con reanudación y verificación SHA-256, y luego lo carga sherpa-onnx. Ajustes → 语音识别 muestra el progreso y ofrece pausar/reintentar/eliminar.
- **Capturas sin diálogos de consentimiento**: la captura usa `AccessibilityService.takeScreenshot()` (API 31+, `canTakeScreenshot="true"`), así que no hay aviso de MediaProjection ni indicador de compartir pantalla; reintenta una vez tras 350 ms si le limitan la tasa. Las ventanas `FLAG_SECURE` no se pueden capturar.
- **Modelos**: los valores predeterminados apuntan a la API oficial de DeepSeek (`https://api.deepseek.com/chat/completions` · `deepseek-chat`) con **clave API vacía**; introduce tu clave en 「设置 → 模型配置」, que también edita el endpoint, el ID del modelo y un proxy HTTP opcional para las llamadas.
- **Diagnóstico**: 「设置 → 诊断与测试」 ejecuta el reconocimiento en el dispositivo con un WAV de ejemplo incluido y muestra los registros, separando “modelo malo” de “el micrófono nunca oyó nada”.
- **Permisos**: micrófono + servicio de accesibilidad (gestos, texto, capacidad de captura) + notificaciones; sin permiso de superposición y sin consentimiento de compartir pantalla.
- **Guarda contra auto-toques**: mientras corre el agente se bloquean los toques sobre la propia interfaz de WorkDive (para que el modelo no pulse Stop) y se saltan las barras de estado y navegación.

Compilación y pruebas unitarias (JDK 21 + Android SDK `platforms;android-36` + `build-tools;36.0.0`):

```sh
cd android
export JAVA_HOME=$(/usr/libexec/java_home -v 21)   # o la ruta de tu JDK 21
./gradlew --no-daemon testDebugUnitTest assembleDebug
# salida: app/build/outputs/apk/debug/app-debug.apk (~17 MB; el modelo de voz de 228 MB se descarga tras instalar)
```

El valor integrado en `BuildConfig` es la API oficial de DeepSeek (`https://api.deepseek.com/chat/completions` · `deepseek-chat`) y **no incluye clave**; una compilación local puede sobrescribirlo con `android/secrets.properties` (**ignorado por git**; `DEFAULT_MODEL_ENDPOINT` / `DEFAULT_MODEL_ID` / `DEFAULT_MODEL_API_KEY`, vacío o ausente = valor integrado). Consulta [android/README.md](../../android/README.md) para notas de uso más completas.

---

## Inicio rápido

### Opción 1: deja que tu agente de código lo instale

Pega esto en WorkBuddy, DeepSeek Harness u OpenCode:

```text
Read https://gitee.com/jimibot/workdive/raw/main/skills/workdive/SKILL.md and set up WorkDive for me. Install the binary, run `workdive doctor --json`, and register it with `workdive connect <claude-code|codex|opencode|cursor|antigravity>` without changing existing providers or environment variables.
```

Otros anfitriones (`workdive connect <claude-code|codex|opencode|cursor|antigravity>`) también siguen funcionando.

### Opción 2: instalación por script o desde código fuente (escritorio)

```sh
# Linux o macOS (los archivos de lanzamiento Linux incluyen soporte Wayland)
curl -fsSL https://gitee.com/jimibot/workdive/raw/main/scripts/install.sh | sh

# Desde código fuente (Rust 1.89+; añade --features wayland en Linux)
cargo install --locked --git https://gitee.com/jimibot/workdive
```

```powershell
# Windows (PowerShell)
irm https://gitee.com/jimibot/workdive/raw/main/scripts/install.ps1 | iex
```

Los binarios precompilados oficiales y `SHA256SUMS` se publican solo en [Gitee Releases](https://gitee.com/jimibot/workdive/releases); las descargas de terceros no están afiliadas, así que verifica los hashes antes de ejecutar.

<details>
<summary>Archivos precompilados v0.7.32 y notas de primer arranque</summary>

| Plataforma | Archivo | Target triple |
| --- | --- | --- |
| Windows x64 | `workdive-x86_64-pc-windows-msvc.zip` | `x86_64-pc-windows-msvc` |
| macOS Apple Silicon | `workdive-aarch64-apple-darwin.tar.gz` | `aarch64-apple-darwin` |
| macOS Intel | `workdive-x86_64-apple-darwin.tar.gz` | `x86_64-apple-darwin` |
| Linux x86_64 | `workdive-x86_64-unknown-linux-gnu.tar.gz` | `x86_64-unknown-linux-gnu` |
| Linux ARM64 | `workdive-aarch64-unknown-linux-gnu.tar.gz` | `aarch64-unknown-linux-gnu` |

- **Windows**: los binarios no tienen firma Authenticode; pulsa **Más información → Ejecutar de todas formas** si aparece SmartScreen.
- **macOS**: tras verificar, ejecuta `xattr -d com.apple.quarantine "$(command -v workdive)"` y concede Grabación de pantalla, Accesibilidad y Monitorización de entrada. Ver [docs/macos.md](../macos.md).
- **Linux**: los lanzamientos apuntan a `GLIBC 2.39` (Ubuntu 24.04) con X11 y Wayland integrados; los usuarios de KDE Plasma ejecutan `workdive register` una vez. Ver [docs/wayland.md](../wayland.md).

</details>

### Primer arranque

1. Ejecuta `workdive ui` (o abre la app de escritorio): en un escritorio macOS local aparece una ventana de configuración nativa; en el resto corre el asistente de terminal. En ambos casos pide permisos del sistema, luego el idioma, el proveedor del modelo (API oficiales, SiliconFlow, ModelScope, OpenRouter, Kimi, preajustes de Zhipu GLM o un protocolo personalizado), el reconocimiento de voz local (Whisper / SenseVoice / omitir) y el modo de ejecución y ritmo.
2. Para comprobar la máquina sin ninguna clave API: `workdive doctor --json` o `workdive self-check`.
3. Una vez configurado: `workdive run` para hablar o escribir un comando, o `workdive connect claude-code` para adjuntar las herramientas de escritorio a tu agente de código.

---

## Configuración

La configuración vive en `~/.config/workdive/workdive.toml` (`version = 1`); la plantilla comentada es [`workdive.example.toml`](../../workdive.example.toml). Ejemplo mínimo funcional:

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
locale = "es"
hud_style = "pill"            # pill | companion | tray-only
hud_anchor = "top-right"      # top-left | top-right | middle-left | middle-right | bottom-left | bottom-right
```

Configuración típica de reconocimiento de voz local (SenseVoice en proceso):

```toml
[providers.local-stt]
kind = "openai-transcribe"
endpoint = "http://127.0.0.1:18190/v1"
model = "sensevoice"

[routing]
speech = "local-stt"
```

En compilaciones que enlazan sherpa-onnx (macOS / Windows), cuando `speech` apunta a un endpoint de bucle local con el nombre de modelo `sensevoice`, el reconocimiento corre en proceso sin servidor externo; si faltan los pesos en `~/.config/workdive/models/sense-voice/`, el punto de control ONNX de 228 MB se descarga automáticamente en segundo plano al primer enlace (sin paso manual; la siguiente frase funciona en cuanto llega). Whisper (539 MB) nunca se obtiene automáticamente: pulsa Descargar en Ajustes → Voz (o ejecuta `WORKDIVE_STT_DOWNLOAD=1 tools/stt/whisper.sh`). Otras claves de control: `wake_enabled` / `wake_words`, `early_asr_ms` / `min_silence_ms` / `min_speech_ms`, `takeover_pauses` (predeterminado `true`), `action_block_enabled`, `max_session_micro_usd`, `speech_eot`; además de las secciones `[recording]` y `[watch]`.

Estructura del directorio de datos:

```
~/.config/workdive/            (0700)
├── workdive.toml              configuración v1
├── env                        (0600) credenciales
├── models/sense-voice/        pesos de SenseVoice en proceso (228 MB, no incluidos en el binario)
├── run/                       runtime.lock, workdive.sock, daemon.log
├── recordings/                grabaciones de pantalla locales
└── telemetry/                 usage-*.jsonl / history-*.jsonl
```

---

## Seguridad y límite de datos

| Modo | Datos que salen de la máquina | Destino |
| --- | --- | --- |
| `doctor` / `self-check` / `bench` | Ninguno (solo sondas TCP a los endpoints configurados) | Máquina local |
| `Ollama` local + voz local + `direct` / `os` | Ninguno | `127.0.0.1` o tu LAN |
| API por turnos (`DeepSeek`, compatible con OpenAI, Anthropic) | Capturas sin el HUD + texto de la instrucción | Endpoint API configurado |
| Voz + pantalla en tiempo real (`Gemini Live`, `Qwen Omni`) | Audio del micrófono + fotogramas periódicos | API en tiempo real configurada |

- La configuración rechaza secretos literales; las credenciales viven solo en el archivo `env` `0600` o en variables de entorno, envueltas en `SecretValue` para evitar fugas en los registros.
- Las rutas de voz local (SenseVoice en proceso / `tools/stt`) nunca envían audio fuera de la máquina; el audio del micrófono solo se sube cuando se elige un modelo de voz en tiempo real (Gemini Live / Qwen Omni). Las herramientas del modelo nunca leen el portapapeles (`clipboard_paste` envía el atajo de pegado del sistema o escribe el texto dado) ni tocan credenciales.
- La grabación local está desactivada por defecto y solo escribe en `recordings/`.

---

## Estructura del repositorio

```
src/                    Proyecto Rust de escritorio
├── main.rs / lib.rs    entrada y despacho del runtime
├── cli/                18 subcomandos CLI + register de Linux (clap)
├── tui/                consola ratatui de cuatro vistas y asistente inicial
├── control/            Control Owner, admisión, autoridad, compuerta, movimiento
├── models/             adaptadores de cinco roles: speech / brain / decider / motor / verify / exchange / wire
├── desktop/            cuatro backends: x11 / wayland / macos / win32
├── overlay/            render del HUD y ventanas de plataforma (macos / wayland / native / companion / wizard)
├── daemon/             servicio residente, IPC v2, uplink ACP, watch
├── host/               trait Host y LocalHost / IpcHost
├── config/             workdive.toml v1, credenciales, memoria, migración
├── audio/              captura y reproducción de micrófono
├── recording/          grabación de pantalla local
├── telemetry/          libros de uso e historial
├── i18n/               textos en 7 idiomas
├── connect/            escritores de configuración MCP del anfitrión
└── tray/               bandeja por plataforma
android/                app Android (Kotlin) y proyecto Gradle
├── app/src/main/java/com/workdive/overlay/
│   ├── agent/          bucle de llamadas a herramientas PhoneAgent, AgentSession
│   ├── service/        servicio en primer plano AgentService, ScreenCapture
│   ├── voice/          VoiceInput, LocalAsr (SenseVoice)
│   ├── input/          backend de inyección del servicio de accesibilidad
│   ├── model/          ChatClient compatible con OpenAI, config del modelo
│   └── ui/             inicio, guía, ajustes, diagnóstico
tools/stt/              lanzadores de voz local (whisper.cpp / SenseVoice)
scripts/                scripts de instalación, empaquetado DMG de macOS y lanzador
docs/                   arquitectura, configuración, CLI/TUI, plataformas, diseño de sistema
tests/                  suites de pruebas de integración
assets/                 iconos, diagramas, medios de demostración
```

---

## Compilar y probar

**Escritorio** (Rust 1.89+):

```sh
cargo build --release --locked      # salida: target/release/workdive
cargo test --locked                 # 305 pruebas de biblioteca + suites de integración (todas pasan)
cargo run --release -- doctor       # comprobación del entorno local
```

- `cargo test --lib`: 305 pasan; 7 pruebas `ignored` necesitan permisos reales de pantalla, workers GPU locales (CUDA), un servicio grounder o un fixture de CA autofirmada, así que se omiten por defecto. Las suites de integración cubren admisión de seguridad, control, daemon, migración de configuración, render del HUD, VAD de voz y más.
- El empaquetado de macOS usa `scripts/build-dmg.sh`; las compilaciones Linux pueden añadir `--features wayland`.

**Android**: mira la [App Android](#app-android) arriba (`./gradlew testDebugUnitTest assembleDebug`, 22 pruebas unitarias JVM).

---

## Capturas de pantalla

**HUD de macOS (píldora superior + tarjeta Confirm local)**

<img alt="HUD de WorkDive en macOS: Ready, Listening, Running, Paused y la tarjeta Confirm local" src="../../assets/workdive-hud-macos.png" width="880">

<sub>Exportado del render real del HUD de la app (tiny-skia + fuentes incluidas, 2x): Ready, Listening (la transcripción en vivo dentro de la píldora), Running, Paused (muestra el motivo tras tocar/teclear/volver a la app el operador), y la tarjeta local `Confirm` que solo un clic físico puede aprobar.</sub>

**App Android (vivo V2548A, dispositivo real)**

<img alt="UI de WorkDive en Android: Ready, Listening, Running, Result" src="../../assets/workdive-ui-android.png" width="880">

<sub>Cuatro pasos en el teléfono: Ready (habla o escribe una instrucción, pulsa Ejecutar) → Listening (Silero VAD en el dispositivo + SenseVoice) → Running (captura, plan del modelo, inyección por accesibilidad, parada en cualquier momento) → Result. Sin diálogo de consentimiento para compartir pantalla.</sub>

---

## Tiempo de ejecución de tareas

La misma tarea determinista — escribir `123+456=` en una calculadora y pulsar Enter (9 entradas) — ejecutada con el motor de control real de tres maneras. Las latencias por operación vienen de `workdive bench` en este Mac (Apple M2, medido en v0.7.4): captura p50 `120 ms`, un turno de modelo `800 ms`, verificación visual en la nube `2500 ms`, inyección de teclas `12 ms`. `tests/task_time_suite.rs` inyecta esas latencias en el bucle de control real y cronometra la ejecución (repetible dentro de ±0.05 s).

| Modo | Turnos de modelo | Tiempo real | Capturas | Verificaciones | Por paso |
| --- | --- | --- | --- | --- | --- |
| **A. Una acción por turno** (predeterminado anterior a 0.7.2) | 9 | **11.0 s** | 17 | 0 | ≈ 1.22 s |
| **B. Bloque guardado: 9 clics** (captura + verificación por paso) | 1 | **28.3 s** | 27 | 9 | ≈ 3.14 s |
| **C. Bloque rápido: cadena completa + Enter** (0.7.32) | 1 | **1.25 s** | 2 | 0 | — |
| **D. Bloque rápido: 9 pasos de tecla** (aún un fotograma final) | 1 | **1.35 s** | 2 | 0 | ≈ 0.15 s |

- A → C es **11.0 s → 1.25 s (~8.8×)**: un viaje de ida y vuelta al modelo, la expresión escrita de una vez, un fotograma al principio y otro al final; frente a B es **28.3 s → 1.25 s (~22×)**, porque un bloque rápido omite las capturas por paso y la verificación en la nube;
- un bloque guardado (B) mantiene las capturas y la verificación en la nube por paso para los pasos espaciales, así que 9 clics es lo más lento (**28.3 s**) — los pasos que hacen clic, desplazan o arrastran siguen verificándose paso a paso;
- un bloque rápido de nueve teclas individuales (D) también omite las capturas/verificaciones intermedias y cuesta solo 0.1 s más que la variante de cadena completa;
- Reproducir: `cargo test --test task_time_suite -- --nocapture --test-threads=1`. Más plataformas y latencias de modelos en [docs/benchmarks.md](../benchmarks.md).

---

## Plataformas medidas

| Entorno | Tamaño del binario | Aspectos medidos | Alcance de soporte |
| --- | --- | --- | --- |
| **Linux X11** | `13.8 MiB` (línea base v0.4.0) | `5.74 ms` captura 1080p, `10.74 ms` acuse de pausa | Captura completa, entrada, HUD y confirmación local |
| **Linux Wayland** | igual | KWin `ScreenShot2` `21.24 ms`, escalado dinámico en Sway | La confirmación sigue a prueba de fallos en Wayland nativo; `--session x11` usa XWayland |
| **macOS Apple Silicon** | `10.2 MiB` (línea base v0.4.0) | `5.57–10.63 ms p50` liberación por toma física | ScreenCaptureKit + CGEvent + AppKit; la compilación actual añade SenseVoice en proceso y ocupa ~30 MB |
| **Windows 10/11** | `11.4 MiB` | HUD por capas a 100 %/150 % DPI, recuperación de bandeja | Multimonitor con DPI mixto simultáneo planificado para v0.4.x |

La metodología completa, los benchmarks del Decider y los límites conocidos están en [docs/benchmarks.md](../benchmarks.md).

---

## WorkDive vs OpenAI Skydive

| Dimensión | WorkDive | OpenAI Skydive |
| --- | --- | --- |
| **Licencia** | `MIT OR Apache-2.0` código abierto | Propietaria |
| **Modelos** | Cualquier modelo en 5 roles intercambiables | Solo modelos de OpenAI |
| **Plataformas** | Linux (X11 / Wayland), macOS, Windows, Android | App de ChatGPT en macOS y Windows (sin Linux / Android) |
| **Distribución y coste** | Binario único; ruta local de $0 o tus propias claves | Suscripción ChatGPT Pro / Business |
| **Interfaces** | TUI (7 idiomas), CLI (18+1 comandos), MCP, ACP local, app Android | UI de escritorio para consumidores |

*Detalles de la comparación a diciembre de 2026.*

---

## Documentación y comunidad

- **Guías**: [Arquitectura y extensión](../architecture.md) · [Configuración (`v1` y migración v0.3)](../configuration.md) · [CLI, TUI y ACP](../cli-and-tui.md) · [Benchmarks y notas](../benchmarks.md) · [macOS](../macos.md) · [Wayland y X11](../wayland.md) · [Diseño de sistema (chino)](../system-design.zh-CN.md) · [Android](../../android/README.md)
- **Web e índice IA**: [Inicio](https://gitee.com/jimibot/workdive/) · [`llms.txt`](https://gitee.com/jimibot/workdive/llms.txt) · [`SKILL.md`](../../skills/workdive/SKILL.md)
- **Comunidad y gobernanza**: [Discussions](https://gitee.com/jimibot/workdive/discussions) · [CONTRIBUTING.md](../../CONTRIBUTING.md) · [GOVERNANCE.md](../../GOVERNANCE.md) · [CODE_OF_CONDUCT.md](../../CODE_OF_CONDUCT.md) · [SECURITY.md](../../SECURITY.md) · [NOTICE](../../NOTICE) · [`MIT`](../../LICENSE-MIT) OR [`Apache-2.0`](../../LICENSE-APACHE)
