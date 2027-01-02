<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../../assets/workdive-logo-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="../../assets/workdive-logo-light.png">
  <img alt="WorkDive" src="../../assets/workdive-logo-light.png" width="300">
</picture>

# WorkDive

**Agente nativo de controle de desktop em Rust para Linux / macOS / Windows, mais um app complementar para Android.**
**Fale ou digite uma instrução, deixe qualquer modelo planejar e mantenha a trava de segurança na sua máquina — tomada física do controle, confirmação local, zero Electron.**

<p>
  <a href="../../README.md">English</a> |
  <a href="../../README.zh-CN.md">简体中文</a> |
  <a href="README.ja.md">日本語</a> |
  <a href="README.ko.md">한국어</a> |
  <a href="README.es.md">Español</a> |
  Português |
  <a href="README.ru.md">Русский</a>
</p>

<p>
  <a href="https://gitee.com/jimibot/workdive/releases/tag/v0.7.32"><img alt="Release v0.7.32" src="https://img.shields.io/badge/release-v0.7.32-D94E28?style=flat-square"></a>
  <a href="../../LICENSE-MIT"><img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-111214?style=flat-square"></a>
  <img alt="Platforms" src="https://img.shields.io/badge/platform-Linux%20|%20macOS%20|%20Windows%20|%20Android-555555?style=flat-square">
  <a href="../../skills/workdive/SKILL.md"><img alt="Works with WorkBuddy, DeepSeek Harness, OpenCode" src="https://img.shields.io/badge/works%20with-WorkBuddy%20|%20DeepSeek%20Harness%20|%20OpenCode-111214?style=flat-square"></a>
</p>

<img alt="WorkDive v0.7.32 panorama: o agente de desktop e o app Android compartilham um motor" src="../../assets/workdive-overview.png" width="880">

<img alt="WorkDive v0.7.32 arquitetura: caminhos do runtime de desktop e do agente Android" src="../../assets/workdive-architecture.png" width="880">

<sub>Acima: o agente de desktop e o app Android compartilham um motor (v0.7.32). Abaixo: três faixas de confiança — pontos de entrada, o runtime local de escritor único com sua trava Confirm e os backends de plataforma; no Android, capturas por acessibilidade substituem o diálogo de consentimento de compartilhamento de tela.</sub>

</div>

WorkDive é um agente local de controle de desktop: transforma uma instrução falada ou digitada em captura de tela, controle de ponteiro/teclado e anotação na tela, planejada por qualquer modelo, atrás de uma trava de segurança local independente do modelo. Sem shell Electron e o caminho padrão funciona sem CUDA. O repositório também traz um **app Android** independente (Kotlin, reconhecimento de fala em processo + injeção por acessibilidade).

---

## Conteúdo

- [Capacidades](#capacidades)
- [Arquitetura](#arquitetura)
- [Guia de recursos](#guia-de-recursos)
- [App Android](#app-android)
- [Início rápido](#início-rápido)
- [Configuração](#configuração)
- [Segurança e limite de dados](#segurança-e-limite-de-dados)
- [Estrutura do repositório](#estrutura-do-repositório)
- [Compilar e testar](#compilar-e-testar)
- [Capturas de tela](#capturas-de-tela)
- [Tempo de execução de tarefas](#tempo-de-execução-de-tarefas)
- [Plataformas medidas](#plataformas-medidas)
- [WorkDive vs OpenAI Skydive](#workdive-vs-openai-skydive)
- [Documentação e comunidade](#documentação-e-comunidade)

---

## Capacidades

| Capacidade | Detalhes |
| --- | --- |
| **Qualquer modelo, cinco papéis intercambiáveis** | `Speech / Brain / Decide / Motor / Verify` são configurados de forma independente; só `Brain` é obrigatório e os padrões (`decide=local`, `motor=direct`, `verify=os`) dispensam CUDA. |
| **Um binário, sem Electron** | Toda a interface é desenhada em Rust (tiny-skia + cosmic-text) e as janelas nativas são só cascas; o binário de release atual para macOS tem ~30 MB incluindo o runtime SenseVoice em processo, com os pesos do modelo baixados à parte. |
| **Trava de segurança local** | Modos de execução (`standard` / `step_confirm` / `dry_run` / `guide`), ritmo de ações (`calm` / `standard` / `fast`), cartão local `Confirm`, guardas de repetição e de falta de progresso, e limite de gasto por sessão. |
| **Interação por voz** | Reconhecimento de fala local: builds de macOS / Windows executam o SenseVoice em processo via sherpa-onnx (sem Python, confirmando nas pausas); Linux ou modelo ausente usam os scripts `tools/stt` (whisper.cpp / SenseVoice) ou qualquer endpoint de transcrição compatível com OpenAI. Modelos de voz em tempo real (Gemini Live / Qwen Omni) usam `passthrough`. |
| **Uma superfície de controle, muitas entradas** | O console `workdive ui`, os 18 subcomandos CLI gerais (todos com `--json`), um servidor MCP (6 ferramentas de desktop), uplinks ACP locais e o HUD/bandeja nativos acionam o mesmo `Host` / IPC do daemon. |
| **Quatro backends de desktop** | Linux X11, Linux Wayland (KWin / wlroots), macOS (ScreenCaptureKit + CGEvent + AppKit), Windows (GDI + SendInput + HUD em camadas). |
| **App Android** | Roda sozinho no celular: o SenseVoice no dispositivo reconhece a instrução, um laço de captura + chamadas de ferramenta planeja e um serviço de acessibilidade injeta toques e texto. |

---

## Arquitetura

<img alt="Arquitetura do WorkDive: uma instrução, três faixas de confiança (runtime de desktop e app Android)" src="../../assets/workdive-architecture.png" width="880">

<sub>Uma instrução, três faixas de confiança — os pontos de entrada nunca tocam seu teclado, os modelos nunca tocam seu desktop e só o runtime local o faz, sempre interrompível à mão. Esquerda: o runtime de desktop (um binário Rust: daemon + HUD + CLI). Direita: o app Android (Kotlin: serviço em primeiro plano + injeção por acessibilidade, sem diálogo de compartilhamento de tela).</sub>

---

## Guia de recursos

### 1. Pontos de entrada

| Superfície | Como iniciar | O que você obtém |
| --- | --- | --- |
| **Console de terminal** | `workdive ui` | Assistente inicial em duas etapas (permissões do sistema e depois configuração do modelo); quatro telas `Live` / `Models` / `Activity` / `System`; 7 idiomas. |
| **Sessão direta** | `workdive run [--prompt TEXT] [--text-only] [--headless]` | Controle do desktop por voz ou texto; a fala local é pré-aquecida na inicialização; `quit` encerra. |
| **MCP para agentes de código** | `workdive connect claude-code` (`codex` / `opencode` / `cursor` / `antigravity`) | Adiciona ou remove só a entrada MCP do próprio WorkDive, sem tocar na configuração de provedores existente; expõe 6 ferramentas. |
| **Uplinks ACP locais** | `workdive uplink list / prompt / cancel / steer / progress` | Aciona agentes CLI locais (`claude-agent-acp`, `codex-acp`, `qwen --acp`, `gemini --acp`, `qodercli --acp`) e encaminha pedidos de permissão ao cartão de confirmação nativo. |
| **Daemon residente** | `workdive daemon run / start / stop / status / logs` | Processo em segundo plano de escritor único que possui a sessão de desktop e o IPC; outras entradas se conectam ao mesmo controle. |
| **HUD / bandeja nativos** | Abrir `WorkDive.app` ou `daemon run` | Três estilos de HUD (Pill / Companion / só bandeja); o painel troca modelo e estilo, pausa/retoma, grava e sai. |

**18 subcomandos CLI gerais**: `config`, `provider`, `credential`, `ui`, `daemon`, `memory`, `session`, `record`, `uplink`, `connect`, `disconnect`, `usage`, `history`, `self-check`, `run`, `doctor`, `bench`, `mcp`; builds Linux com o recurso `wayland` adicionam `register` (19 no total). Todos aceitam `--json`.

**Seis ferramentas MCP**:

| Ferramenta | Propósito |
| --- | --- |
| `desktop_observe` | Captura um JPEG sem o HUD mais a geometria dos monitores; aceita `monitor_id`, `max_size`, `roi`, `since_observation_id`. |
| `desktop_act` | Envia uma ação, um Update ou um `workflow` protegido (1–12 passos, cada um admitido por si, `checkpoints` opcionais) com o envelope de observação; `return_observation` anexa o quadro posterior. `guide` bloqueia a entrada do desktop, `dry_run` devolve um plano, e `step_confirm` e ações destrutivas exigem confirmação local. |
| `overlay_annotate` | Anexa até 64 formas — `circle`, `ellipse`, `box`, `arrow`, `line`, `curve` (spline suave por 2–64 pontos), `label` (notas multilinha), `formula` (matemática LaTeX composta localmente com RaTeX) — cada uma aceitando `color` opcional (`ink`, `red`, `orange`, `yellow`, `green`, `blue`, `purple`, `pink`, `brown`, `white`, `black`, `grey`, `cyan`) e preenchimento `fill` translúcido; lista vazia limpa a tela; disponível só no modo `guide`. |
| `session_status` | Lê o estado atual da sessão e os contadores de revisão. |
| `session_resume` | Verificação somente leitura de se o controle retomou; não limpa pausa, parada, edição nem revisão pendente. |
| `session_stop` | Para a automação, solta entradas presas e esvazia o áudio. |

### 2. Núcleo de controle e trava de segurança

- **Escritor único**: `DesktopClaim` pega uma trava consultiva em `~/.config/workdive/run/runtime.lock` para que no máximo um processo opere o desktop por vez; `Control Owner` é o único escritor do estado da sessão e as outras entradas só mandam mensagens.
- **Máquina de estados da sessão**: `Ready → Listening → Running → Paused / Editing / Reviewing / Terminated`. `Editing` é a entrada de texto dentro do HUD; `Reviewing` aguarda a confirmação local.
- **Modos de execução** (`[control].execution_mode`):
  - `standard` (padrão): ações rotineiras rodam direto; ações arriscadas param no cartão local `Confirm`.
  - `step_confirm`: toda ação exige confirmação local antes.
  - `dry_run`: gera um plano de execução sem injetar entrada.
  - `guide`: permite só anotação na tela; bloqueia toda a entrada do desktop.
- **Ritmo de ações** (`[control].pacing`): `calm` (300 ms de espera, cancela se o ponteiro desviar ≥ 3 px antes de pressionar) / `standard` / `fast`.
- **Tomada física do controle** (`[control].takeover_pauses = true`, ativo por padrão): mover o ponteiro além da faixa morta ou apertar qualquer tecla pausa a sessão e solta as entradas presas, porque o ponteiro pertence ao operador; um pequeno tremor dentro de `deadband_px` é ignorado. Ponha `false` quando entrada acidental não puder interromper um turno observado; `Esc` e o botão Stop sempre funcionam.
- **Parada instantânea**: um `Esc` pausa, dois `Esc` encerram na hora (`Terminated`); o botão de pausa/reprodução no fim do HUD ou `Space` alternam pausa/retomada.
- **Confirmação local**: ações arriscadas param no cartão `Confirm`, que só um clique físico ou um atalho exclusivo podem aprovar; MCP, eventos sintéticos e o próprio modelo não conseguem aprovar. No Wayland, quando o backend não consegue verificar a origem da entrada, o cartão devolve `Unavailable` (fail-closed).
- **Guardas**: `RepeatGuard` bloqueia ações idênticas repetidas, `ProgressGuard` pausa após 3 capturas seguidas sem progresso de tela/foco, e `SessionMeter` + `BudgetGuard` interrompem chamadas pagas antes de estourar o limite da sessão.
- **Exclusão do HUD**: o WorkDive omite a própria sobreposição dos quadros capturados.

### 3. Roteador de inferência de cinco papéis

| Papel | Função | Padrão embutido (sem modelo) |
| --- | --- | --- |
| `speech` | Fala para texto, ou repassar o áudio cru para modelos em tempo real | `disabled` (`passthrough` para modelos em tempo real) |
| `brain` | Ler o objetivo e a captura, planejar o próximo passo | **Obrigatório para `run` sozinho** |
| `decide` | Guardas rápidas de sim/não/escolha (direcionamento, escalada de risco, condições de watch) | `local` (regras determinísticas) |
| `motor` | Traduzir um alvo em coordenadas de ponteiro | `direct` (coordenadas diretas, sem CUDA) |
| `verify` | Verificar se uma ação mudou o estado esperado de tela/janela | `os` (predicados instantâneos do sistema operacional, sem CUDA) |

- **15 tipos de provedor**: `openai-compat`, `openai-responses`, `anthropic`, `deepseek-chat`, `gemini-live`, `gemini-http`, `qwen-omni-realtime`, `ollama`, `sglang-omni`, `systemone`, `openai-decisions`, `openai-transcribe`, `openai-grounding`, `vla-msgpack`, `aggregate`.
- **IDs de modelo explícitos**: tipos genéricos/locais sem `model` falham na configuração; só `deepseek-chat`, `gemini-live` e `qwen-omni-realtime` mantêm padrões alinhados.
- **Provedores reutilizáveis**: um provedor pode servir vários papéis, cada um sobrescrevendo `model`.
- **Isolamento de credenciais**: a configuração guarda só referências (`api_key_env` / `credential_name`); chaves literais são rejeitadas. Segredos ficam em `~/.config/workdive/env` (0600), escritos só via stdin.
- **Cobrança e telemetria**: micro-USD estimados por provedor, gravados em `usage-*.jsonl` / `history-*.jsonl` por dia.

### 4. Quatro backends de desktop

| Plataforma | Captura | Injeção de entrada | Sobreposição |
| --- | --- | --- | --- |
| **Linux X11** | MIT-SHM (respaldo por composição) | XTest + monitoramento XI2 | Janela nativa, `overlay/x11.rs` |
| **Linux Wayland** | KWin `ScreenShot2` / portal ScreenCast / wlroots `grim` | ponteiro virtual do portal RemoteDesktop; confirmação só quando a origem física é verificável | `wlr-layer-shell` (`overlay/wayland/`) |
| **macOS** | ScreenCaptureKit (respaldo Quartz em sistemas antigos) | injeção CGEvent com checagens de permissão `CGPreflight*` | Três painéis AppKit `NSPanel`, cientes da área segura |
| **Windows** | GDI BitBlt | SendInput + entrada por área de transferência para CJK | Janela em camadas (DWM, 100% / 150% DPI), a bandeja se recupera em `TaskbarCreated` |

macOS precisa de três permissões: **Gravação de Tela, Acessibilidade e Monitoramento de Entrada**; o assistente gráfico inicial pede cada uma. O HUD suporta escala automática (0.5–3.0), seis âncoras de encaixe, evitar o notch com `--hud-top-offset` e pode ser arrastado para qualquer posição e salvo em `ui.hud_position`.

---

## App Android

O projeto `android/` é um app instalável independente (Kotlin, pacote `com.workdive.overlay`, `minSdk 33` / `targetSdk 36`) que não depende do daemon de desktop.

```
microfone (instrução de voz) ──► trava Silero VAD (APK assets/vad) ──► SenseVoice no dispositivo (sherpa-onnx, em processo)
campo de texto / botão Executar ────────────────────────────────────────┤ instrução de texto reconhecida
                                                                          ▼
                                  AgentService (serviço em primeiro plano, tipo microfone)
                                                                          │
              ScreenCapture (AccessibilityService.takeScreenshot() → Bitmap, lado maior ≤1056)
                                                                          │
              PhoneAgent (laço de chamadas de função Chat Completions compatível com OpenAI, 7 ferramentas, ≤12 passos)
                                                                          │ tap / long_press / swipe / input_text / press_key / open_app / scroll
                                                                          ▼
              InputBackend (AccessibilityService injeta toques e texto)
```

- **Transcrição ao vivo enquanto fala**: o `VoiceInput` decodifica uma janela deslizante dos últimos 7 s a cada 500 ms numa thread de fundo (primeiro tick 350 ms após detectar fala) e mostra 「听到：…」 na tela inicial; após 900 ms de silêncio final, a última frase substitui por 「指令：…」 e inicia o agente.
- **VAD**: um modelo Silero VAD embutido (1.8 MB, MIT, `assets/models/silero-vad/silero_vad.onnx` enviado no APK via Gradle `vadAssets`) decide se há fala; o limiar RMS só é respaldo quando o detector não abre.
- **Reconhecimento de fala no dispositivo**: o modelo SenseVoice-Small int8 (~228 MB) **não vem no APK**; é baixado automaticamente em segundo plano na primeira execução do ModelScope (CDN nacional) com espelhos de respaldo, 4 conexões HTTP Range em paralelo com retomada e verificação SHA-256, e então carregado pelo sherpa-onnx. Ajustes → 语音识别 mostra o progresso e oferece pausar/tentar de novo/apagar.
- **Capturas sem diálogos de consentimento**: a captura usa `AccessibilityService.takeScreenshot()` (API 31+, `canTakeScreenshot="true"`), então não há prompt do MediaProjection nem indicador de compartilhamento de tela; tenta de novo uma vez após 350 ms se for limitada. Janelas `FLAG_SECURE` não podem ser capturadas.
- **Modelos**: os padrões apontam para a API oficial da DeepSeek (`https://api.deepseek.com/chat/completions` · `deepseek-chat`) com **chave de API vazia**; informe sua chave em 「设置 → 模型配置」, que também edita endpoint, ID do modelo e um proxy HTTP opcional para chamadas.
- **Diagnóstico**: 「设置 → 诊断与测试」 roda o reconhecimento no dispositivo com um WAV de exemplo embutido e mostra os logs, separando “modelo ruim” de “o microfone nunca ouviu nada”.
- **Permissões**: microfone + serviço de acessibilidade (gestos, texto, capacidade de captura) + notificações; sem permissão de sobreposição e sem consentimento de compartilhamento de tela.
- **Guarda contra auto-toques**: enquanto o agente roda, toques na própria interface do WorkDive são bloqueados (para o modelo não apertar Stop) e barras de status/navegação são puladas.

Compilação e testes unitários (JDK 21 + Android SDK `platforms;android-36` + `build-tools;36.0.0`):

```sh
cd android
export JAVA_HOME=$(/usr/libexec/java_home -v 21)   # ou o caminho do seu JDK 21
./gradlew --no-daemon testDebugUnitTest assembleDebug
# saída: app/build/outputs/apk/debug/app-debug.apk (~17 MB; o modelo de voz de 228 MB é baixado depois de instalar)
```

O valor embutido no `BuildConfig` é a API oficial da DeepSeek (`https://api.deepseek.com/chat/completions` · `deepseek-chat`) e **não inclui chave**; uma compilação local pode sobrescrevê-lo com `android/secrets.properties` (**ignorado pelo git**; `DEFAULT_MODEL_ENDPOINT` / `DEFAULT_MODEL_ID` / `DEFAULT_MODEL_API_KEY`, vazio ou ausente = padrão embutido). Veja [android/README.md](../../android/README.md) para notas de uso mais completas.

---

## Início rápido

### Opção 1: deixe seu agente de código instalar

Cole isto no WorkBuddy, DeepSeek Harness ou OpenCode:

```text
Read https://gitee.com/jimibot/workdive/raw/main/skills/workdive/SKILL.md and set up WorkDive for me. Install the binary, run `workdive doctor --json`, and register it with `workdive connect <claude-code|codex|opencode|cursor|antigravity>` without changing existing providers or environment variables.
```

Outros hospedeiros (`workdive connect <claude-code|codex|opencode|cursor|antigravity>`) continuam funcionando.

### Opção 2: instalação por script ou do código-fonte (desktop)

```sh
# Linux ou macOS (os arquivos de release do Linux incluem suporte a Wayland)
curl -fsSL https://gitee.com/jimibot/workdive/raw/main/scripts/install.sh | sh

# Do código-fonte (Rust 1.89+; adicione --features wayland no Linux)
cargo install --locked --git https://gitee.com/jimibot/workdive
```

```powershell
# Windows (PowerShell)
irm https://gitee.com/jimibot/workdive/raw/main/scripts/install.ps1 | iex
```

Os binários pré-compilados oficiais e o `SHA256SUMS` são publicados só no [Gitee Releases](https://gitee.com/jimibot/workdive/releases); downloads de terceiros não têm vínculo, então verifique os hashes antes de executar.

<details>
<summary>Arquivos pré-compilados v0.7.32 e notas de primeira execução</summary>

| Plataforma | Arquivo | Target triple |
| --- | --- | --- |
| Windows x64 | `workdive-x86_64-pc-windows-msvc.zip` | `x86_64-pc-windows-msvc` |
| macOS Apple Silicon | `workdive-aarch64-apple-darwin.tar.gz` | `aarch64-apple-darwin` |
| macOS Intel | `workdive-x86_64-apple-darwin.tar.gz` | `x86_64-apple-darwin` |
| Linux x86_64 | `workdive-x86_64-unknown-linux-gnu.tar.gz` | `x86_64-unknown-linux-gnu` |
| Linux ARM64 | `workdive-aarch64-unknown-linux-gnu.tar.gz` | `aarch64-unknown-linux-gnu` |

- **Windows**: os binários não têm assinatura Authenticode; clique em **Mais informações → Executar assim mesmo** se o SmartScreen aparecer.
- **macOS**: após verificar, execute `xattr -d com.apple.quarantine "$(command -v workdive)"` e conceda Gravação de Tela, Acessibilidade e Monitoramento de Entrada. Veja [docs/macos.md](../macos.md).
- **Linux**: as releases miram `GLIBC 2.39` (Ubuntu 24.04) com X11 e Wayland embutidos; usuários de KDE Plasma executam `workdive register` uma vez. Veja [docs/wayland.md](../wayland.md).

</details>

### Primeira execução

1. Execute `workdive ui` (ou abra o app de desktop): num desktop macOS local aparece uma janela de configuração nativa; nos demais, roda o assistente de terminal. Em ambos os casos pede permissões do sistema, depois idioma, provedor do modelo (APIs oficiais, SiliconFlow, ModelScope, OpenRouter, Kimi, predefinições Zhipu GLM ou protocolo personalizado), reconhecimento de fala local (Whisper / SenseVoice / pular) e modo de execução e ritmo.
2. Para checar a máquina sem nenhuma chave de API: `workdive doctor --json` ou `workdive self-check`.
3. Depois de configurar: `workdive run` para falar ou digitar um comando, ou `workdive connect claude-code` para anexar as ferramentas de desktop ao seu agente de código.

---

## Configuração

A configuração fica em `~/.config/workdive/workdive.toml` (`version = 1`); o modelo comentado é [`workdive.example.toml`](../../workdive.example.toml). Exemplo mínimo funcional:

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
locale = "pt-BR"
hud_style = "pill"            # pill | companion | tray-only
hud_anchor = "top-right"      # top-left | top-right | middle-left | middle-right | bottom-left | bottom-right
```

Configuração típica de reconhecimento de fala local (SenseVoice em processo):

```toml
[providers.local-stt]
kind = "openai-transcribe"
endpoint = "http://127.0.0.1:18190/v1"
model = "sensevoice"

[routing]
speech = "local-stt"
```

Em builds que ligam o sherpa-onnx (macOS / Windows), quando `speech` aponta para um endpoint de loopback com o nome de modelo `sensevoice`, o reconhecimento roda em processo sem servidor externo; se faltarem os pesos em `~/.config/workdive/models/sense-voice/`, o checkpoint ONNX de 228 MB é baixado automaticamente em segundo plano no primeiro vínculo (sem passo manual; a próxima fala já funciona quando ele chega). O Whisper (539 MB) nunca é buscado automaticamente: clique em Baixar em Ajustes → Voz (ou rode `WORKDIVE_STT_DOWNLOAD=1 tools/stt/whisper.sh`). Outras chaves de controle: `wake_enabled` / `wake_words`, `early_asr_ms` / `min_silence_ms` / `min_speech_ms`, `takeover_pauses` (padrão `true`), `action_block_enabled`, `max_session_micro_usd`, `speech_eot`; além das seções `[recording]` e `[watch]`.

Estrutura do diretório de dados:

```
~/.config/workdive/            (0700)
├── workdive.toml              configuração v1
├── env                        (0600) credenciais
├── models/sense-voice/        pesos do SenseVoice em processo (228 MB, não incluídos no binário)
├── run/                       runtime.lock, workdive.sock, daemon.log
├── recordings/                gravações de tela locais
└── telemetry/                 usage-*.jsonl / history-*.jsonl
```

---

## Segurança e limite de dados

| Modo | Dados que saem da máquina | Destino |
| --- | --- | --- |
| `doctor` / `self-check` / `bench` | Nenhum (apenas sondas TCP aos endpoints configurados) | Máquina local |
| `Ollama` local + fala local + `direct` / `os` | Nenhum | `127.0.0.1` ou sua LAN |
| API por turnos (`DeepSeek`, compatível com OpenAI, Anthropic) | Capturas sem o HUD + texto da instrução | Endpoint de API configurado |
| Voz + tela em tempo real (`Gemini Live`, `Qwen Omni`) | Áudio do microfone + quadros periódicos | API em tempo real configurada |

- A configuração rejeita segredos literais; credenciais ficam só no arquivo `env` `0600` ou em variáveis de ambiente, envolvidas em `SecretValue` para evitar vazamento nos logs.
- Os caminhos de fala local (SenseVoice em processo / `tools/stt`) nunca enviam áudio para fora da máquina; o áudio do microfone só é enviado ao escolher um modelo de voz em tempo real (Gemini Live / Qwen Omni). As ferramentas do modelo nunca leem a área de transferência (`clipboard_paste` envia o atalho de colar do sistema ou digita o texto dado) nem tocam em credenciais.
- A gravação local vem desligada por padrão e grava só em `recordings/`.

---

## Estrutura do repositório

```
src/                    Projeto Rust de desktop
├── main.rs / lib.rs    entrada e despacho do runtime
├── cli/                18 subcomandos CLI + register do Linux (clap)
├── tui/                console ratatui de quatro telas e assistente inicial
├── control/            Control Owner, admissão, autoridade, trava, movimento
├── models/             adaptadores de cinco papéis: speech / brain / decider / motor / verify / exchange / wire
├── desktop/            quatro backends: x11 / wayland / macos / win32
├── overlay/            render do HUD e janelas de plataforma (macos / wayland / native / companion / wizard)
├── daemon/             serviço residente, IPC v2, uplink ACP, watch
├── host/               trait Host e LocalHost / IpcHost
├── config/             workdive.toml v1, credenciais, memória, migração
├── audio/              captura e reprodução de microfone
├── recording/          gravação de tela local
├── telemetry/          livros de uso e histórico
├── i18n/               textos em 7 idiomas
├── connect/            escritores de configuração MCP do hospedeiro
└── tray/               bandeja por plataforma
android/                app Android (Kotlin) e projeto Gradle
├── app/src/main/java/com/workdive/overlay/
│   ├── agent/          laço de chamadas de ferramenta PhoneAgent, AgentSession
│   ├── service/        serviço em primeiro plano AgentService, ScreenCapture
│   ├── voice/          VoiceInput, LocalAsr (SenseVoice)
│   ├── input/          backend de injeção do serviço de acessibilidade
│   ├── model/          ChatClient compatível com OpenAI, config do modelo
│   └── ui/             início, guia, ajustes, diagnóstico
tools/stt/              lançadores de fala local (whisper.cpp / SenseVoice)
scripts/                scripts de instalação, empacotamento DMG do macOS e lançador
docs/                   arquitetura, configuração, CLI/TUI, plataformas, desenho de sistema
tests/                  suítes de testes de integração
assets/                 ícones, diagramas, mídia de demonstração
```

---

## Compilar e testar

**Desktop** (Rust 1.89+):

```sh
cargo build --release --locked      # saída: target/release/workdive
cargo test --locked                 # 305 testes de biblioteca + suítes de integração (todos passam)
cargo run --release -- doctor       # checagem do ambiente local
```

- `cargo test --lib`: 305 passam; 7 testes `ignored` precisam de permissões reais de tela, workers GPU locais (CUDA), um serviço grounder ou um fixture de CA autoassinada, então são pulados por padrão. As suítes de integração cobrem admissão de segurança, controle, daemon, migração de configuração, render do HUD, VAD de voz e mais.
- O empacotamento do macOS usa `scripts/build-dmg.sh`; builds Linux podem adicionar `--features wayland`.

**Android**: veja o [App Android](#app-android) acima (`./gradlew testDebugUnitTest assembleDebug`, 22 testes unitários JVM).

---

## Capturas de tela

**HUD do macOS (pílula no topo + cartão Confirm local)**

<img alt="HUD do WorkDive no macOS: Ready, Listening, Running, Paused e o cartão Confirm local" src="../../assets/workdive-hud-macos.png" width="880">

<sub>Exportado do render real do HUD do app (tiny-skia + fontes embutidas, 2x): Ready, Listening (transcrição ao vivo dentro da pílula), Running, Paused (mostra o motivo depois que o operador toca/digita/volta ao app) e o cartão local `Confirm` que só um clique físico aprova.</sub>

**App Android (vivo V2548A, aparelho real)**

<img alt="UI do WorkDive no Android: Ready, Listening, Running, Result" src="../../assets/workdive-ui-android.png" width="880">

<sub>Quatro passos no celular: Ready (fale ou digite uma instrução, toque em Executar) → Listening (Silero VAD no dispositivo + SenseVoice) → Running (captura, plano do modelo, injeção por acessibilidade, parada a qualquer momento) → Result. Sem diálogo de consentimento de compartilhamento de tela.</sub>

---

## Tempo de execução de tarefas

A mesma tarefa determinística — digitar `123+456=` numa calculadora e apertar Enter (9 entradas) — rodada pelo motor de controle real de três maneiras. As latências por operação vêm do `workdive bench` neste Mac (Apple M2, medido na v0.7.4): captura p50 `120 ms`, um turno de modelo `800 ms`, verificação visual na nuvem `2500 ms`, injeção de teclas `12 ms`. `tests/task_time_suite.rs` injeta essas latências no laço de controle real e cronometra a execução (repetível dentro de ±0.05 s).

| Modo | Turnos de modelo | Tempo real | Capturas | Verificações | Por passo |
| --- | --- | --- | --- | --- | --- |
| **A. Uma ação por turno** (padrão anterior à 0.7.2) | 9 | **11.0 s** | 17 | 0 | ≈ 1.22 s |
| **B. Bloco protegido: 9 cliques** (captura + verificação por passo) | 1 | **28.3 s** | 27 | 9 | ≈ 3.14 s |
| **C. Bloco rápido: string completa + Enter** (0.7.32) | 1 | **1.25 s** | 2 | 0 | — |
| **D. Bloco rápido: 9 passos de tecla** (ainda um quadro final) | 1 | **1.35 s** | 2 | 0 | ≈ 0.15 s |

- A → C é **11.0 s → 1.25 s (~8.8×)**: uma ida e volta ao modelo, a expressão digitada de uma vez, um quadro no começo e um no fim; contra B é **28.3 s → 1.25 s (~22×)**, porque um bloco rápido pula as capturas por passo e a verificação na nuvem;
- um bloco protegido (B) mantém capturas e verificação na nuvem por passo para os passos espaciais, então 9 cliques é o mais lento (**28.3 s**) — passos que clicam, rolam ou arrastam continuam verificados passo a passo;
- um bloco rápido de nove teclas individuais (D) também pula capturas/verificações intermediárias e custa só 0.1 s a mais que a variante de string completa;
- Reproduza: `cargo test --test task_time_suite -- --nocapture --test-threads=1`. Mais plataformas e latências de modelos em [docs/benchmarks.md](../benchmarks.md).

---

## Plataformas medidas

| Ambiente | Tamanho do binário | Destaques medidos | Escopo de suporte |
| --- | --- | --- | --- |
| **Linux X11** | `13.8 MiB` (base v0.4.0) | `5.74 ms` captura 1080p, `10.74 ms` confirmação de pausa | Captura, entrada, HUD e confirmação local completos |
| **Linux Wayland** | igual | KWin `ScreenShot2` `21.24 ms`, escala dinâmica no Sway | A confirmação segue fail-closed no Wayland nativo; `--session x11` usa XWayland |
| **macOS Apple Silicon** | `10.2 MiB` (base v0.4.0) | `5.57–10.63 ms p50` soltura na tomada física | ScreenCaptureKit + CGEvent + AppKit; o build atual adiciona SenseVoice em processo e tem ~30 MB |
| **Windows 10/11** | `11.4 MiB` | HUD em camadas a 100% / 150% DPI, recuperação da bandeja | Multimonitor com DPI misto simultâneo planejado para v0.4.x |

Metodologia completa, benchmarks do Decider e limites conhecidos em [docs/benchmarks.md](../benchmarks.md).

---

## WorkDive vs OpenAI Skydive

| Dimensão | WorkDive | OpenAI Skydive |
| --- | --- | --- |
| **Licença** | `MIT OR Apache-2.0` código aberto | Proprietária |
| **Modelos** | Qualquer modelo em 5 papéis intercambiáveis | Só modelos OpenAI |
| **Plataformas** | Linux (X11 / Wayland), macOS, Windows, Android | App do ChatGPT no macOS e Windows (sem Linux / Android) |
| **Distribuição e custo** | Binário único; caminho local de $0 ou suas chaves | Assinatura ChatGPT Pro / Business |
| **Interfaces** | TUI (7 idiomas), CLI (18+1 comandos), MCP, ACP local, app Android | UI de desktop para consumidor |

*Detalhes da comparação em dezembro de 2026.*

---

## Documentação e comunidade

- **Guias**: [Arquitetura e extensão](../architecture.md) · [Configuração (`v1` e migração v0.3)](../configuration.md) · [CLI, TUI e ACP](../cli-and-tui.md) · [Benchmarks e notas](../benchmarks.md) · [macOS](../macos.md) · [Wayland e X11](../wayland.md) · [Desenho de sistema (chinês)](../system-design.zh-CN.md) · [Android](../../android/README.md)
- **Web e índice IA**: [Início](https://gitee.com/jimibot/workdive/) · [`llms.txt`](https://gitee.com/jimibot/workdive/llms.txt) · [`SKILL.md`](../../skills/workdive/SKILL.md)
- **Comunidade e governança**: [Discussions](https://gitee.com/jimibot/workdive/discussions) · [CONTRIBUTING.md](../../CONTRIBUTING.md) · [GOVERNANCE.md](../../GOVERNANCE.md) · [CODE_OF_CONDUCT.md](../../CODE_OF_CONDUCT.md) · [SECURITY.md](../../SECURITY.md) · [NOTICE](../../NOTICE) · [`MIT`](../../LICENSE-MIT) OR [`Apache-2.0`](../../LICENSE-APACHE)
