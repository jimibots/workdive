use super::*;
use crate::config::{QwenRegion, UplinkConfig, UplinkKind};
use crate::permissions::{
    self, PermissionState, PermissionStatus, RequestOutcome, SystemPermission,
};
use models::{FormEvent, ProviderForm, credential};
use std::{fs, io::Write};

/// The first launch has two stages: system permissions first, then the model.
const STAGES: u8 = 2;

/// Local speech recognizers the wizard can configure. SenseVoice is faster
/// and better for Chinese: its 228 MB ONNX checkpoint downloads automatically
/// the first time it is used. Whisper is multilingual and its 539 MB model is
/// a manual download from the settings window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeechModel {
    Whisper,
    SenseVoice,
}

/// The order the choices render in the wizard: the two engines, then skipping
/// local voice entirely.
pub(crate) const SPEECH_CHOICES: [Option<SpeechModel>; 3] = [
    Some(SpeechModel::Whisper),
    Some(SpeechModel::SenseVoice),
    None,
];

impl SpeechModel {
    pub(crate) fn label(self) -> K {
        match self {
            Self::Whisper => K::SetupSpeechWhisper,
            Self::SenseVoice => K::SetupSpeechSenseVoice,
        }
    }
    pub(crate) fn desc(self) -> K {
        match self {
            Self::Whisper => K::SetupSpeechWhisperDesc,
            Self::SenseVoice => K::SetupSpeechSenseVoiceDesc,
        }
    }
    /// Loopback port of the local server this engine's launcher starts.
    fn port(self) -> u16 {
        match self {
            Self::Whisper => 18180,
            Self::SenseVoice => 18190,
        }
    }
    fn model(self) -> &'static str {
        match self {
            Self::Whisper => "whisper-1",
            Self::SenseVoice => "sensevoice",
        }
    }
    /// Simplified-Chinese style + vocabulary hint for whisper.cpp. SenseVoice
    /// answers in simplified Chinese with punctuation on its own, so it gets
    /// no prompt (see tools/stt/README.md).
    fn prompt(self) -> Option<&'static str> {
        match self {
            Self::Whisper => Some(
                "以下是普通话的句子，使用简体中文，注意常见词：纪要、截图、文件夹、备忘录、计算器、浏览器、窗口。",
            ),
            Self::SenseVoice => None,
        }
    }
}

/// Provider name written to `workdive.toml` for the chosen local recognizer.
const LOCAL_STT_PROVIDER: &str = "local-stt";

pub fn detect_config(path: &Path) -> io::Result<Option<AppConfig>> {
    match fs::read_to_string(path) {
        Ok(raw) => AppConfig::from_toml_str(&raw)
            .map(Some)
            .map_err(|_| io::ErrorKind::InvalidData.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Preset {
    SglangOmni,
    Ollama,
    DeepSeek,
    /// Cloud OpenAI-compatible APIs serving open-weight models.
    SiliconFlow,
    ModelScope,
    OpenRouter,
    Kimi,
    Zhipu,
    OpenAI,
    Anthropic,
    Gemini,
    GeminiHttp,
    DashScope(QwenRegion),
    Acp(PathBuf),
    Custom,
    Skip,
}
impl Preset {
    pub fn choices() -> Vec<Self> {
        let mut list = vec![
            Self::DeepSeek,
            Self::SglangOmni,
            Self::Ollama,
            Self::SiliconFlow,
            Self::ModelScope,
            Self::OpenRouter,
            Self::Kimi,
            Self::Zhipu,
            Self::OpenAI,
            Self::Anthropic,
            Self::Gemini,
            Self::GeminiHttp,
            Self::DashScope(QwenRegion::Beijing),
        ];
        let path = std::env::var_os("PATH").unwrap_or_default();
        for name in [
            "codex-acp",
            "claude-agent-acp",
            "qwen",
            "gemini",
            "qodercli",
        ] {
            let bin = format!("{name}{}", std::env::consts::EXE_SUFFIX);
            if let Some(file) = std::env::split_paths(&path)
                .map(|dir| dir.join(&bin))
                .find(|p| p.is_file())
            {
                list.push(Self::Acp(file));
            }
        }
        list.extend([Self::Custom, Self::Skip]);
        list
    }
    fn kind(&self) -> &'static str {
        match self {
            Self::SglangOmni => "sglang-omni",
            Self::Ollama => "ollama",
            Self::OpenAI => "openai-responses",
            Self::Anthropic => "anthropic",
            Self::DeepSeek => "deepseek-chat",
            Self::Gemini => "gemini-live",
            Self::GeminiHttp => "gemini-http",
            Self::DashScope(_) => "qwen-omni-realtime",
            Self::SiliconFlow | Self::ModelScope | Self::OpenRouter | Self::Kimi | Self::Zhipu => {
                "openai-compat"
            }
            _ => "",
        }
    }
    /// Cloud OpenAI-compatible endpoint that serves open-weight models.
    fn endpoint(&self) -> Option<&'static str> {
        Some(match self {
            Self::DeepSeek => crate::config::DEFAULT_MODEL_ENDPOINT,
            Self::SiliconFlow => "https://api.siliconflow.cn/v1",
            Self::ModelScope => "https://api-inference.modelscope.cn/v1",
            Self::OpenRouter => "https://openrouter.ai/api/v1",
            Self::Kimi => "https://api.moonshot.cn/v1",
            Self::Zhipu => "https://open.bigmodel.cn/api/paas/v4",
            _ => return None,
        })
    }
    /// Environment variable holding the preset's API key.
    fn api_key_env(&self) -> Option<&'static str> {
        Some(match self {
            Self::DeepSeek => crate::config::DEFAULT_API_KEY_ENV,
            Self::SiliconFlow => "SILICONFLOW_API_KEY",
            Self::ModelScope => "MODELSCOPE_API_KEY",
            Self::OpenRouter => "OPENROUTER_API_KEY",
            Self::Kimi => "MOONSHOT_API_KEY",
            Self::Zhipu => "ZHIPUAI_API_KEY",
            _ => return None,
        })
    }
    /// Default `[providers.<name>]` key so preset names never collide.
    fn provider_name(&self) -> Option<&'static str> {
        Some(match self {
            Self::DeepSeek => crate::config::DEFAULT_PROVIDER,
            Self::SiliconFlow => "siliconflow",
            Self::ModelScope => "modelscope",
            Self::OpenRouter => "openrouter",
            Self::Kimi => "kimi",
            Self::Zhipu => "zhipu",
            _ => return None,
        })
    }
    pub(super) fn label(&self, ui: Ui) -> String {
        match self {
            Self::Acp(bin) => ui.text(K::SetupDetectedAcp).replace(
                "{name}",
                &ui.safe(&bin.file_name().unwrap_or_default().to_string_lossy()),
            ),
            Self::Custom => ui.text(K::SetupCustom).into(),
            Self::Skip => ui.text(K::SetupStep2Skip).into(),
            Self::SiliconFlow => ui.text(K::PresetSiliconFlow).into(),
            Self::ModelScope => ui.text(K::PresetModelScope).into(),
            Self::OpenRouter => ui.text(K::PresetOpenRouter).into(),
            Self::Kimi => ui.text(K::PresetKimi).into(),
            Self::Zhipu => ui.text(K::PresetZhipu).into(),
            _ => models::protocol(self.kind(), ui),
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Step {
    /// First launch, stage 1: grant the system permissions WorkDive needs.
    #[default]
    Permissions,
    /// Stage 2: language, model provider, local speech model, execution mode.
    Language,
    Model,
    /// Choose which local speech recognizer to download and use.
    Speech,
    Mode,
}
impl Step {
    /// Which of the two first-launch stages this step belongs to (1 or 2).
    pub fn stage(self) -> u8 {
        match self {
            Self::Permissions => 1,
            Self::Language | Self::Model | Self::Speech | Self::Mode => 2,
        }
    }
}
pub struct Wizard {
    pub step: Step,
    pub locale: Locale,
    pub presets: Vec<Preset>,
    pub selected: usize,
    pub mode: ExecutionMode,
    pub pacing: ActionPacing,
    pub display: Display,
    pub notice: Option<K>,
    pub permissions: Vec<PermissionStatus>,
    pub permission_cursor: usize,
    /// Chosen local speech engine; `None` means skip local voice.
    pub speech: Option<SpeechModel>,
    pub(super) checks: Checks,
    pub(super) store: EnvFileStore,
    pub(super) form: Option<ProviderForm>,
    pub(super) custom: Option<usize>,
    scroll: Scroll,
}
impl Default for Wizard {
    fn default() -> Self {
        Self::new(&crate::config::default_config_dir().unwrap_or_default())
    }
}
#[derive(PartialEq, Eq, Debug)]
pub enum WizardAction {
    Continue,
    SelfCheck,
    /// Ask the operating system for this permission (shows its prompt).
    RequestPermission(SystemPermission),
    /// Open the System Settings pane for this permission.
    OpenSettings(SystemPermission),
    Save,
    Quit,
}
impl Wizard {
    pub fn new(root: &Path) -> Self {
        Self::with_permissions(root, permissions::probe_all())
    }
    /// Build the wizard from an explicit permission snapshot. Production probes
    /// the operating system through [`Wizard::new`]; tests pass a fixed list so
    /// the first-launch flow is deterministic regardless of host permissions.
    pub fn with_permissions(root: &Path, permissions: Vec<PermissionStatus>) -> Self {
        // A machine with nothing left to grant, or a platform without these
        // permissions at all (every entry unsupported), starts at the model
        // stage.
        let step = if permissions
            .iter()
            .any(|s| s.state == PermissionState::Denied)
        {
            Step::Permissions
        } else {
            Step::Language
        };
        Self {
            step,
            locale: Locale::detect_system(),
            presets: Preset::choices(),
            selected: 0,
            mode: ExecutionMode::Standard,
            pacing: ActionPacing::Standard,
            display: Display::detect(),
            form: None,
            custom: None,
            notice: None,
            permissions,
            permission_cursor: 0,
            speech: Some(SpeechModel::Whisper),
            checks: Checks::default(),
            store: EnvFileStore::new(root.join("env")),
            scroll: Scroll::default(),
        }
    }
    /// Re-probe every permission. Read-only: never prompts.
    pub fn refresh_permissions(&mut self) {
        self.refresh_permission_states(permissions::probe_all());
    }
    /// Replace the permission snapshot without touching the operating system.
    pub fn refresh_permission_states(&mut self, permissions: Vec<PermissionStatus>) {
        self.permissions = permissions;
        if self.permission_cursor >= self.permissions.len() {
            self.permission_cursor = self.permissions.len().saturating_sub(1);
        }
    }
    /// Record the outcome of a permission request issued by the run loop.
    pub fn permission_requested(&mut self, outcome: RequestOutcome) {
        self.refresh_permissions();
        self.notice = Some(match outcome {
            RequestOutcome::Unsupported => K::SetupPermitUnsupported,
            _ if permissions::all_required_granted(&self.permissions) => K::SetupPermitDone,
            _ => K::SetupPermitRequested,
        });
    }
    /// The permission under the cursor, if any.
    pub fn selected_permission(&self) -> Option<PermissionStatus> {
        self.permissions.get(self.permission_cursor).copied()
    }
    pub(super) fn refresh_notice(&self) -> K {
        if permissions::all_required_granted(&self.permissions) {
            K::SetupPermitDone
        } else {
            K::SetupPermitRequested
        }
    }
    /// The model stage leads to the speech-model stage unless the provider
    /// already supplies speech (realtime voice models route `speech` to
    /// `passthrough` in `save`).
    pub(super) fn after_model(&self) -> Step {
        if self.speech_is_passthrough() {
            Step::Mode
        } else {
            Step::Speech
        }
    }
    pub(super) fn speech_is_passthrough(&self) -> bool {
        let Some(form) = &self.form else {
            return false;
        };
        matches!(
            crate::models::Catalog
                .resolve_protocol(&form.prepared())
                .ok(),
            Some(
                crate::models::WireProtocol::DashScopeRealtime
                    | crate::models::WireProtocol::GeminiLive
                    | crate::models::WireProtocol::OpenAiRealtime
            )
        )
    }
    pub(super) fn begin_form(&mut self, kind: &str) {
        let mut form = ProviderForm::new(kind, true);
        if let Preset::DashScope(r) = self.presets[self.selected] {
            form.provider.region = Some(r)
        }
        // Cloud open-weight APIs prefill their own endpoint, key reference
        // and provider name so the form only needs the model ID and a key.
        if let Some(preset) = self.presets.get(self.selected) {
            if let Some(endpoint) = preset.endpoint() {
                form.provider.endpoint = Some(endpoint.into())
            }
            if let Some(env) = preset.api_key_env() {
                form.provider.api_key_env = Some(env.into())
            }
            if let Some(name) = preset.provider_name() {
                form.name = name.into()
            }
            // The default model is DeepSeek's official API: prefill the model
            // ID too, and the key may stay empty until the user adds one.
            if matches!(preset, Preset::DeepSeek) {
                form.provider.model = Some(crate::config::DEFAULT_MODEL_ID.into());
            }
        }
        form.refresh_source(&self.store, &AppConfig::default());
        self.form = Some(form)
    }
    pub(super) fn paste(&mut self, text: &str) {
        if self.step == Step::Model
            && let Some(form) = &mut self.form
        {
            form.paste(text)
        }
    }
    pub fn handle(&mut self, key: KeyCode) -> WizardAction {
        use WizardAction::*;
        self.notice = None;
        let page = self.scroll.page.get().max(1);
        if key == Char('h')
            && self.step != Step::Permissions
            && !self.form.as_ref().is_some_and(ProviderForm::writing)
            && !self.checks.running
        {
            self.checks = Checks {
                running: true,
                ..Default::default()
            };
            return SelfCheck;
        }
        match self.step {
            Step::Permissions => {
                if self.permissions.is_empty() {
                    self.step = Step::Language;
                } else if key == Esc {
                    return Quit;
                } else if key == Char('r') {
                    self.refresh_permissions();
                    let ready = self.refresh_notice();
                    self.notice = Some(ready);
                } else if navigate(
                    key,
                    &mut self.permission_cursor,
                    self.permissions.len(),
                    page,
                ) {
                    // Moved the cursor over the permission list.
                } else if key == Char('o') || key == Char('O') {
                    if let Some(status) = self.selected_permission()
                        && status.state == PermissionState::Denied
                    {
                        return OpenSettings(status.permission);
                    }
                } else if key == Enter {
                    match self.selected_permission() {
                        Some(status) if status.state == PermissionState::Denied => {
                            return RequestPermission(status.permission);
                        }
                        Some(status) if status.state == PermissionState::Granted => {
                            // Enter on an already granted row advances when the
                            // required set is complete.
                            if permissions::all_required_granted(&self.permissions) {
                                self.step = Step::Language
                            } else {
                                self.notice = Some(self.refresh_notice());
                            }
                        }
                        _ if permissions::all_required_granted(&self.permissions) => {
                            self.step = Step::Language
                        }
                        _ => self.notice = Some(self.refresh_notice()),
                    }
                } else if key == Char('c') {
                    if permissions::all_required_granted(&self.permissions) {
                        self.step = Step::Language
                    } else {
                        self.notice = Some(self.refresh_notice());
                    }
                }
            }
            Step::Language => {
                let mut i = index(&Locale::ALL, &self.locale);
                if navigate(key, &mut i, Locale::ALL.len(), page) {
                    self.locale = Locale::ALL[i]
                } else if key == Esc {
                    return Quit;
                } else if key == Enter {
                    self.step = Step::Model
                }
            }
            Step::Model => {
                if let Some(form) = &mut self.form {
                    match form.handle(
                        key,
                        self.display.ui(self.locale),
                        &AppConfig::default(),
                        &self.store,
                        page,
                    ) {
                        Ok(FormEvent::Save) => self.step = self.after_model(),
                        Ok(FormEvent::Close) => self.form = None,
                        Err(k) => self.notice = Some(k),
                        _ => {}
                    }
                } else if let Some(i) = &mut self.custom {
                    if key == Esc {
                        self.custom = None
                    } else if key == Enter {
                        let kind = models::kinds()[*i];
                        self.custom = None;
                        self.begin_form(kind);
                    } else {
                        navigate(key, i, models::kinds().len(), page);
                    }
                } else if key == Esc {
                    self.step = Step::Language
                } else if key == Enter {
                    match &self.presets[self.selected] {
                        Preset::Custom => self.custom = Some(0),
                        Preset::Skip | Preset::Acp(_) => self.step = self.after_model(),
                        p => self.begin_form(p.kind()),
                    }
                } else {
                    navigate(key, &mut self.selected, self.presets.len(), page);
                }
            }
            Step::Speech => {
                let mut i = index(&SPEECH_CHOICES, &self.speech);
                if navigate(key, &mut i, SPEECH_CHOICES.len(), page) {
                    self.speech = SPEECH_CHOICES[i]
                } else if key == Esc {
                    self.step = Step::Model
                } else if key == Enter {
                    self.step = Step::Mode
                }
            }
            Step::Mode => {
                if key == Esc {
                    self.step = if self.speech_is_passthrough() {
                        Step::Model
                    } else {
                        Step::Speech
                    }
                } else if key == Char('c') {
                    self.pacing = PACING[(index(&PACING, &self.pacing) + 1) % PACING.len()]
                } else if key == Enter {
                    return Save;
                } else {
                    let mut i = index(&MODES, &self.mode);
                    navigate(key, &mut i, MODES.len(), page);
                    self.mode = MODES[i]
                }
            }
        }
        Continue
    }
    pub fn save(&self, path: &Path, store: &EnvFileStore) -> Result<AppConfig, Error> {
        let mut cfg = AppConfig::default();
        cfg.ui.locale = Some(self.locale.tag().into());
        cfg.ui.onboarding_completed = true;
        cfg.control.execution_mode = self.mode;
        cfg.control.pacing = self.pacing;
        let mut pending = None;
        if let Some(form) = &self.form {
            let p = form.prepared();
            *models::route_mut(&mut cfg, form.role) = form.name.as_str().into();
            if matches!(
                crate::models::Catalog.resolve_protocol(&p)?,
                crate::models::WireProtocol::DashScopeRealtime
                    | crate::models::WireProtocol::GeminiLive
                    | crate::models::WireProtocol::OpenAiRealtime
            ) {
                cfg.routing.speech = "passthrough".into()
            }
            if let Some(key) = &form.secret {
                let name =
                    credential(&p).ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
                if store
                    .lookup(&name)?
                    .is_some_and(|existing| existing.expose() != key.expose())
                {
                    return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
                }
                pending = Some((name, key));
            } else if let Err(error) = store.resolve(&p) {
                // The default DeepSeek preset may be saved with an empty key:
                // the provider only references DEEPSEEK_API_KEY, which the
                // user can add later (env or `workdive credential set`).
                if !(form.allows_blank_key()
                    && matches!(error, crate::models::ModelError::MissingEnv { .. }))
                {
                    return Err(error.into());
                }
            }
            cfg.providers.insert(form.name.clone(), p);
        } else if let Preset::Acp(bin) = &self.presets[self.selected] {
            let name = bin
                .file_stem()
                .and_then(|s| s.to_str())
                .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
            cfg.uplinks.insert(
                name.into(),
                UplinkConfig {
                    enabled: true,
                    kind: UplinkKind::Acp,
                    executable: bin.to_string_lossy().into_owned(),
                    argv: crate::daemon::acp::AcpPreset::argv_for_binary(name),
                },
            );
        } else if self.presets[self.selected] != Preset::Skip {
            return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
        }
        // Local speech: only when the user picked an engine and no realtime
        // model already owns the speech role (`passthrough`).
        if cfg.routing.speech.provider() != "passthrough"
            && let Some(speech) = self.speech
        {
            cfg.providers.insert(
                LOCAL_STT_PROVIDER.into(),
                crate::config::ProviderConfig {
                    kind: "openai-transcribe".into(),
                    endpoint: Some(format!("http://127.0.0.1:{}/v1", speech.port())),
                    model: Some(speech.model().into()),
                    prompt: speech.prompt().map(str::to_owned),
                    ..Default::default()
                },
            );
            cfg.routing.speech = LOCAL_STT_PROVIDER.into();
        }
        let raw = toml::to_string(&cfg)?;
        let validated = AppConfig::from_toml_str(&raw)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?
        }
        let mut file = fs::File::create_new(path)?;
        let result = (|| -> Result<(), Error> {
            file.write_all(raw.as_bytes())?;
            file.sync_all()?;
            if let Some((name, key)) = pending {
                store.store(&name, key)?
            }
            Ok(())
        })();
        drop(file);
        if result.is_err() {
            let _ = fs::remove_file(path);
        }
        result?;
        Ok(validated)
    }
    pub fn render(&self, frame: &mut Frame<'_>, notice: &str) {
        let ui = self.display.ui(self.locale);
        let t = |k| ui.text(k);
        let mut page = Page::new(ui, frame.area().width);
        match self.step {
            Step::Permissions => {
                page.body.heading(t(K::SetupPermissions));
                page.body.blank();
                for (i, status) in self.permissions.iter().enumerate() {
                    let permission = status.permission;
                    let marker = match status.state {
                        PermissionState::Granted => "[x]",
                        PermissionState::Denied => "[ ]",
                        PermissionState::Unsupported => "[-]",
                    };
                    let state = match status.state {
                        PermissionState::Granted => t(K::SetupPermitGranted),
                        PermissionState::Denied => t(K::SetupPermitMissing),
                        PermissionState::Unsupported => t(K::SetupPermitUnsupported),
                    };
                    let weight = if permission.required() {
                        t(K::SetupPermitRequired)
                    } else {
                        t(K::SetupPermitOptional)
                    };
                    let selected = i == self.permission_cursor;
                    page.body.item(
                        selected,
                        format!(
                            "{marker} {}  [{}]  {}",
                            t(permission.label_key()),
                            weight,
                            state
                        ),
                    );
                    if selected {
                        page.body
                            .push(format!("      {}", t(permission.reason_key())));
                        if status.state == PermissionState::Denied && !permission.required() {
                            page.body
                                .push(format!("      {}", t(K::SetupPermitWarning)));
                        }
                    }
                }
                page.body.blank();
                page.body
                    .push(if permissions::all_required_granted(&self.permissions) {
                        t(K::SetupPermitDone)
                    } else {
                        t(K::SetupPermitRequested)
                    });
                page.hints.extend([
                    ("Enter", K::SetupPermitOpen),
                    ("o", K::SetupPermitSettings),
                    ("r", K::SetupPermitRecheck),
                    ("c", K::SetupPermitContinue),
                    ("Esc", K::TuiBack),
                ]);
            }
            Step::Language => page.menu(
                K::SetupStep1,
                Locale::ALL.map(|l| ui.language(l).into()),
                index(&Locale::ALL, &self.locale),
            ),
            Step::Model => {
                if let Some(form) = &self.form {
                    form.render(&mut page)
                } else if let Some(i) = self.custom {
                    page.menu(
                        K::ModelsProtocol,
                        models::kinds()
                            .into_iter()
                            .map(|kind| models::protocol(kind, ui)),
                        i,
                    )
                } else {
                    page.menu(
                        K::SetupStep2,
                        self.presets.iter().map(|p| p.label(ui)),
                        self.selected,
                    )
                }
            }
            Step::Speech => {
                page.body.heading(t(K::SetupSpeech));
                page.body.blank();
                for choice in SPEECH_CHOICES {
                    let selected = choice == self.speech;
                    let label = match choice {
                        Some(m) => t(m.label()),
                        None => t(K::SetupStep2Skip),
                    };
                    page.body.item(selected, label);
                    if selected && let Some(m) = choice {
                        page.body.push(format!("      {}", t(m.desc())));
                    }
                }
                page.body.blank();
                page.body.push(t(K::SetupSpeechDownload));
                page.hints.extend([SELECT, BACK]);
            }
            Step::Mode => {
                page.body.heading(t(K::SetupStep3));
                page.body.blank();
                page.body.push(self.form.as_ref().map_or_else(
                    || self.presets[self.selected].label(ui),
                    |f| ui.safe(&f.name),
                ));
                page.body.blank();
                for mode in MODES {
                    page.body.item(mode == self.mode, t(mode_keys(mode).0))
                }
                page.body.blank();
                page.body.push(t(mode_keys(self.mode).1));
                page.body.blank();
                page.body.push(format!(
                    "[c] {}   {}",
                    t(K::PanelPacing),
                    t(pacing_key(self.pacing))
                ));
                page.hints.extend([("Enter", K::SetupFinish), BACK]);
            }
        }
        if self.step != Step::Permissions && !self.form.as_ref().is_some_and(ProviderForm::writing)
        {
            page.hints.push(("h", K::SelfCheckBtn))
        }
        page.notice = if let Some(k) = self.notice {
            t(k).into()
        } else if !notice.is_empty() {
            ui.safe(notice)
        } else {
            self.checks.lines(ui).join("   /   ")
        };
        let header = Line::styled(
            format!("{}    {}/{}", t(K::SetupTitle), self.step.stage(), STAGES),
            Style::default().bold(),
        );
        page.draw(frame, header, &self.scroll)
    }
}
/// One selectable model entry in the graphical first-launch window.
/// Presets map to a wizard preset index; the custom protocol kinds each
/// become their own entry so the window needs no separate protocol menu.
pub(crate) struct GuiModelChoice {
    pub(crate) label: String,
    pub(crate) preset_index: usize,
    pub(crate) custom_kind: Option<usize>,
}

/// One editable row of the provider form as the graphical window sees it.
pub(crate) struct GuiFormRow {
    pub(crate) key: K,
    pub(crate) label: String,
    pub(crate) value: String,
}

/// A row the graphical window just opened for text entry.
pub(crate) struct GuiFormEdit {
    pub(crate) key: K,
    pub(crate) initial: String,
}

impl Wizard {
    /// Model choices the graphical window lists for the current locale.
    pub(crate) fn gui_model_choices(&self) -> Vec<GuiModelChoice> {
        let ui = self.display.ui(self.locale);
        let mut out = Vec::new();
        for (index, preset) in self.presets.iter().enumerate() {
            match preset {
                Preset::Custom => {
                    for (kind_index, kind) in models::kinds().into_iter().enumerate() {
                        out.push(GuiModelChoice {
                            label: models::protocol(kind, ui),
                            preset_index: index,
                            custom_kind: Some(kind_index),
                        });
                    }
                }
                _ => out.push(GuiModelChoice {
                    label: preset.label(ui),
                    preset_index: index,
                    custom_kind: None,
                }),
            }
        }
        out
    }
    /// Which model-list row is currently selected, if any.
    pub(crate) fn gui_current_choice(&self, choices: &[GuiModelChoice]) -> Option<usize> {
        if self.form.is_some() {
            return None;
        }
        choices.iter().position(|choice| {
            choice.preset_index == self.selected && choice.custom_kind == self.custom
        })
    }
    /// Pick a model entry clicked in the graphical window and run the same
    /// transition the terminal wizard performs on Enter.
    pub(crate) fn gui_pick_model(&mut self, choice: &GuiModelChoice) {
        self.notice = None;
        self.selected = choice.preset_index;
        self.custom = choice.custom_kind;
        if matches!(self.presets[self.selected], Preset::Custom) && self.custom.is_none() {
            return;
        }
        self.handle(KeyCode::Enter);
    }
    /// Whether a provider form is open.
    pub(crate) fn gui_form_open(&self) -> bool {
        self.form.is_some()
    }
    /// Heading and protocol label for the open provider form.
    pub(crate) fn gui_form_title(&self) -> (String, String) {
        let ui = self.display.ui(self.locale);
        let Some(form) = &self.form else {
            return (String::new(), String::new());
        };
        (
            ui.text(K::ModelsAdd).to_owned(),
            models::protocol(form.gui_kind(), ui),
        )
    }
    /// Rows the graphical window shows while a provider form is open.
    pub(crate) fn gui_form_rows(&self) -> Vec<GuiFormRow> {
        let ui = self.display.ui(self.locale);
        self.form.as_ref().map_or_else(Vec::new, |form| {
            form.gui_fields(ui)
                .into_iter()
                .map(|(key, label, value)| GuiFormRow { key, label, value })
                .collect()
        })
    }
    /// Begin editing a row: its key and the text to prime the editor with.
    /// Password-style rows always start empty.
    pub(crate) fn gui_form_edit(&mut self, key: K) -> Option<GuiFormEdit> {
        let form = self.form.as_mut()?;
        if !to_editable(key) {
            return None;
        }
        Some(GuiFormEdit {
            key,
            initial: form.gui_edit_value(key),
        })
    }
    /// Commit text the graphical window's editor collected for `key`.
    pub(crate) fn gui_form_commit(&mut self, key: K, text: &str) -> Result<(), K> {
        let form = self.form.as_mut().ok_or(K::TuiSaveFailed)?;
        let cfg = AppConfig::default();
        let result = form.gui_apply_text(key, text, &cfg, &self.store);
        self.notice = result.err();
        result
    }
    /// Submit the open provider form (the window's save button).
    pub(crate) fn gui_form_save(&mut self) -> Result<(), K> {
        let page = self.scroll.page.get().max(1);
        let ui = self.display.ui(self.locale);
        let cfg = AppConfig::default();
        let Some(form) = self.form.as_mut() else {
            return Ok(());
        };
        form.select(K::TuiSave);
        match form.handle(KeyCode::Enter, ui, &cfg, &self.store, page) {
            Ok(FormEvent::Save) => {
                self.notice = None;
                self.step = self.after_model();
                Ok(())
            }
            Ok(_) => Ok(()),
            Err(key) => {
                self.notice = Some(key);
                Err(key)
            }
        }
    }
    /// Highlight a permission row under the pointer.
    pub(crate) fn gui_focus_permission(&mut self, index: usize) {
        if index < self.permissions.len() {
            self.permission_cursor = index;
        }
    }
    /// Re-probe every permission and keep the notice in sync (button).
    pub(crate) fn gui_recheck_permissions(&mut self) {
        self.refresh_permissions();
        self.notice = Some(self.refresh_notice());
    }
    /// Advance from the permission stage when allowed; otherwise show the
    /// same hint the terminal does.
    pub(crate) fn gui_continue_permissions(&mut self) -> bool {
        if permissions::all_required_granted(&self.permissions) {
            self.notice = None;
            self.step = Step::Language;
            true
        } else {
            self.notice = Some(self.refresh_notice());
            false
        }
    }
    /// Pick a language row and advance to the model step.
    pub(crate) fn gui_pick_locale(&mut self, index: usize) {
        let Some(locale) = Locale::ALL.get(index) else {
            return;
        };
        self.locale = *locale;
        if self.step == Step::Language {
            self.step = Step::Model;
        }
    }
    /// Select a local speech engine choice (index into SPEECH_CHOICES).
    pub(crate) fn gui_pick_speech(&mut self, index: usize) {
        if let Some(choice) = SPEECH_CHOICES.get(index) {
            self.speech = *choice;
        }
    }
    /// Advance from the speech step to the execution mode step.
    pub(crate) fn gui_continue_speech(&mut self) {
        if self.step == Step::Speech {
            self.step = Step::Mode;
        }
    }
    /// Select an execution mode row.
    pub(crate) fn gui_pick_mode(&mut self, index: usize) {
        if let Some(mode) = MODES.get(index) {
            self.mode = *mode;
        }
    }
    /// Select a pacing row.
    pub(crate) fn gui_pick_pacing(&mut self, index: usize) {
        if let Some(pacing) = PACING.get(index) {
            self.pacing = *pacing;
        }
    }
    /// Mode titles and descriptions the graphical window lists.
    pub(crate) fn gui_modes() -> [(K, K); 4] {
        MODES.map(mode_keys)
    }
    pub(crate) fn gui_pacings() -> [K; 3] {
        PACING.map(pacing_key)
    }
    /// Step back one screen; returns whether a previous screen exists.
    pub(crate) fn gui_back(&mut self) -> bool {
        self.notice = None;
        match self.step {
            Step::Permissions | Step::Language => false,
            Step::Model => {
                if self.form.is_some() {
                    self.form = None;
                    self.custom = None;
                } else if self.custom.is_some() {
                    self.custom = None;
                } else {
                    self.step = Step::Language;
                }
                true
            }
            Step::Speech => {
                self.step = Step::Model;
                true
            }
            Step::Mode => {
                self.step = if self.speech_is_passthrough() {
                    Step::Model
                } else {
                    Step::Speech
                };
                true
            }
        }
    }
    /// Stage label for the graphical window header: (stage, total).
    pub(crate) fn gui_stage(&self) -> (u8, u8) {
        (self.step.stage(), STAGES)
    }
    /// Current speech choice as an index into SPEECH_CHOICES.
    pub(crate) fn gui_speech_index(&self) -> usize {
        SPEECH_CHOICES
            .iter()
            .position(|choice| *choice == self.speech)
            .unwrap_or(0)
    }
    /// Current locale index into Locale::ALL.
    pub(crate) fn gui_locale_index(&self) -> usize {
        Locale::ALL
            .iter()
            .position(|locale| *locale == self.locale)
            .unwrap_or(0)
    }
    /// Current execution mode index into MODES.
    pub(crate) fn gui_mode_index(&self) -> usize {
        MODES.iter().position(|m| *m == self.mode).unwrap_or(0)
    }
    /// Current pacing index into PACING.
    pub(crate) fn gui_pacing_index(&self) -> usize {
        PACING.iter().position(|p| *p == self.pacing).unwrap_or(1)
    }
    /// Clear the transient notice.
    pub(crate) fn gui_clear_notice(&mut self) {
        self.notice = None;
    }
    /// Localized label for the notice, or None.
    pub(crate) fn gui_notice_text(&self) -> Option<&'static str> {
        self.notice
            .map(|key| self.display.ui(self.locale).text(key))
    }
    /// Localized text lookup in the wizard's current locale.
    pub(crate) fn gui_text(&self, key: K) -> &'static str {
        self.display.ui(self.locale).text(key)
    }
    /// Label of a permissions row's state.
    pub(crate) fn gui_permission_state_label(state: PermissionState) -> K {
        match state {
            PermissionState::Granted => K::SetupPermitGranted,
            PermissionState::Denied => K::SetupPermitMissing,
            PermissionState::Unsupported => K::SetupPermitUnsupported,
        }
    }
    /// Speech engine label for a choice row.
    pub(crate) fn gui_speech_label(choice: Option<SpeechModel>) -> K {
        match choice {
            Some(model) => model.label(),
            None => K::SetupStep2Skip,
        }
    }
    pub(crate) fn gui_speech_desc(choice: Option<SpeechModel>) -> Option<K> {
        choice.map(SpeechModel::desc)
    }
    /// "Provider" line shown on the execution mode screen.
    pub(crate) fn gui_model_summary(&self) -> String {
        let ui = self.display.ui(self.locale);
        self.form.as_ref().map_or_else(
            || self.presets[self.selected].label(ui),
            |form| ui.safe(&form.name),
        )
    }
}

fn to_editable(key: K) -> bool {
    matches!(
        key,
        K::ModelsName | K::ModelsEndpoint | K::ModelsModelId | K::ModelsApiKey
    )
}
