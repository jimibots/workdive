//! The graphical settings window: Models, Speech and Permissions.
//!
//! The window is opened from the gear in the HUD panel header (or from the
//! tray). The left side is a navigation column; the right side shows the
//! selected section. Everything here is plain Rust state plus a tiny-skia
//! renderer, so it is unit-tested without a desktop; `src/overlay/macos/
//! wizard.m` only hosts the pixels in an AppKit window and forwards input.

use std::path::{Path, PathBuf};

use cosmic_text::{Align, Color, FontSystem, SwashCache, Weight};
use crossterm::event::KeyCode;
use tiny_skia::Pixmap;

use super::render::{self, draw_text, face, fill, rounded, stroke};
use crate::config::{
    AppConfig, CredentialsStore, EnvFileStore, PROVIDER_KINDS, ProviderConfig, SecretValue,
};
use crate::desktop::Rect;
use crate::i18n::MsgKey as K;
use crate::local_stt::{self, Engine};
use crate::permissions::{
    self, PermissionState, PermissionStatus, RequestOutcome, SystemPermission,
};
use crate::tui::Editor;

pub const WIDTH: i32 = 820;
pub const HEIGHT: i32 = 640;
const HEADER: i32 = 84;
const NAV_W: i32 = 196;
const PAD: i32 = 24;
const FOOTER: i32 = 64;

const INK: Color = Color::rgb(244, 241, 234);
const MUTED: Color = Color::rgb(194, 191, 184);
const ACCENT: Color = Color::rgb(217, 78, 40);
const ROW: Color = Color::rgb(36, 37, 42);
const ROW_SELECTED: Color = Color::rgb(53, 53, 57);
const ROW_HOVER: Color = Color::rgb(48, 49, 55);
const BORDER: Color = Color::rgba(244, 241, 234, 40);
const WARN: Color = Color::rgb(255, 211, 148);
const OK: Color = Color::rgb(126, 200, 148);

/// Stable section identifier of the left navigation column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Models,
    Speech,
    Permissions,
}

impl Section {
    pub const ALL: [Self; 3] = [Self::Models, Self::Speech, Self::Permissions];

    fn label(self) -> K {
        match self {
            Self::Models => K::SettingsNavModels,
            Self::Speech => K::SettingsNavSpeech,
            Self::Permissions => K::SettingsNavPermissions,
        }
    }
}

/// One clickable region of the rendered window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsHit {
    Section(Section),
    /// A provider row in the models list.
    Model(usize),
    AddModel,
    EditModel,
    DeleteModel,
    /// A field of the open provider form.
    FormField(K),
    FormSave,
    /// A local speech engine row (Whisper / SenseVoice).
    Engine(usize),
    DownloadEngine(usize),
    UseLocal,
    CloudEndpoint,
    CloudModel,
    CloudKey,
    CloudSave,
    /// Voice wake-up toggle and the sensitivity cycle (low/standard/high).
    WakeEnable,
    WakeSensitivity,
    /// A system permission row.
    Permission(usize),
    RequestPermission,
    OpenSettings,
    Recheck,
    Close,
}

/// What a click or key press asks the host window to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsEvent {
    None,
    /// Ask the operating system for this permission (its own prompt).
    RequestPermission(SystemPermission),
    /// Open the System Settings pane for this permission.
    OpenSettings(SystemPermission),
    /// Start downloading a local speech model.
    DownloadEngine(Engine),
    /// Persist the edited speech/cloud model choice.
    Save,
    /// The window should close.
    Close,
}

/// Rendered pixels plus the clickable regions for this frame.
pub struct SettingsScreen {
    pub pixels: Pixmap,
    pub hits: Vec<(Rect, SettingsHit)>,
    pub labels: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Form {
    None,
    Provider {
        original: Option<String>,
        form: Box<ProviderForm>,
    },
}

/// The subset of the provider editor the settings window needs. Mirrors the
/// fields of the terminal editor so both write identical config sections.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderForm {
    pub name: String,
    pub kind: String,
    pub endpoint: String,
    pub model: String,
    pub api_key: String,
    pub credential: Option<String>,
    pub role: &'static str,
}

impl ProviderForm {
    fn new(kind: &str) -> Self {
        let role = role_for_kind(kind);
        let name = match kind {
            "openai-compat" => "custom".to_owned(),
            "openai-responses" => "openai".to_owned(),
            "openai-transcribe" => "cloud-speech".to_owned(),
            "openai-decisions" => "decisions".to_owned(),
            "openai-grounding" => "grounding".to_owned(),
            other => other.to_owned(),
        };
        Self {
            name,
            kind: kind.to_owned(),
            endpoint: String::new(),
            model: String::new(),
            api_key: String::new(),
            credential: None,
            role,
        }
    }
    fn to_provider(&self) -> ProviderConfig {
        let p = ProviderConfig {
            kind: self.kind.clone(),
            endpoint: (!self.endpoint.trim().is_empty()).then(|| self.endpoint.trim().to_owned()),
            model: (!self.model.trim().is_empty()).then(|| self.model.trim().to_owned()),
            credential_name: self.credential.clone(),
            ..Default::default()
        };
        p
    }
}

/// Reduce pasted key text to one key: when every whitespace-separated piece is
/// the same key (the key was pasted twice), keep one copy; otherwise return
/// the trimmed text so the caller can reject whitespace or line breaks.
pub fn single_key(raw: &str) -> &str {
    let trimmed = raw.trim();
    let mut pieces = trimmed.split_whitespace();
    if let Some(first) = pieces.next()
        && pieces.all(|piece| piece == first)
    {
        return first;
    }
    trimmed
}

/// Index of the three sensitivity presets around a configured threshold:
/// 0 = high sensitivity (low threshold), 1 = standard, 2 = low sensitivity.
fn wake_sensitivity_index(threshold: f32) -> usize {
    if threshold <= 0.205 {
        0
    } else if threshold >= 0.295 {
        2
    } else {
        1
    }
}

/// Flatten pasted text onto one field line: line breaks and tabs become
/// spaces and other control characters are dropped, so a copy that carries a
/// trailing newline (or wraps across lines) still lands in the field.
pub fn single_line(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '\r' | '\n' | '\t') {
            out.push(' ');
        } else if !ch.is_control() {
            out.push(ch);
        }
    }
    out
}

/// Which role treats a provider kind as its natural home.
fn role_for_kind(kind: &str) -> &'static str {
    match kind {
        "openai-transcribe" | "whisper" => "speech",
        "openai-grounding" | "vla-msgpack" => "motor",
        "openai-decisions" => "decide",
        _ => "brain",
    }
}

#[derive(Clone, Debug)]
enum SpeechCloud {
    None,
    Done { endpoint: String, model: String },
}

pub struct SettingsWindow {
    pub section: Section,
    pub locale: crate::i18n::Locale,
    config_path: PathBuf,
    store: EnvFileStore,
    cfg: AppConfig,
    providers: Vec<(String, ProviderConfig)>,
    selected_model: usize,
    form: Form,
    editor: Option<(K, Editor)>,
    pub permissions: Vec<PermissionStatus>,
    permission_cursor: usize,
    engines: [Engine; 2],
    download_child: Option<std::process::Child>,
    /// Last section of the provider form that was submitted.
    notice: Option<String>,
    saved_ok: Option<bool>,
    cloud: SpeechCloud,
    cloud_key: Option<String>,
    hover: Option<SettingsHit>,
    last: Vec<(Rect, SettingsHit)>,
    last_labels: Vec<String>,
    scale: f32,
    scroll: i32,
    scroll_max: i32,
    fonts: Option<FontSystem>,
    cache: Option<SwashCache>,
    width: i32,
    height: i32,
}

impl SettingsWindow {
    pub fn new(root: &Path, config_path: &Path) -> Self {
        let store = EnvFileStore::new(root.join("env"));
        let cfg =
            AppConfig::from_file(config_path).unwrap_or_else(|_| AppConfig::builtin_default());
        let providers: Vec<(String, ProviderConfig)> = cfg
            .providers
            .iter()
            .map(|(n, p)| (n.clone(), p.clone()))
            .collect();
        Self {
            section: Section::Models,
            locale: crate::i18n::Locale::detect_system(),
            config_path: config_path.to_path_buf(),
            store,
            cfg,
            providers,
            selected_model: 0,
            form: Form::None,
            editor: None,
            permissions: permissions::probe_all(),
            permission_cursor: 0,
            engines: [Engine::Whisper, Engine::SenseVoice],
            download_child: None,
            notice: None,
            saved_ok: None,
            cloud: SpeechCloud::None,
            cloud_key: None,
            hover: None,
            last: Vec::new(),
            last_labels: Vec::new(),
            scale: 1.,
            scroll: 0,
            scroll_max: 0,
            fonts: Some(render::font_system()),
            cache: Some(SwashCache::new()),
            width: WIDTH,
            height: HEIGHT,
        }
    }

    pub fn config(&self) -> &AppConfig {
        &self.cfg
    }
    #[cfg(test)]
    fn root_env(&self) -> PathBuf {
        self.store.path.clone()
    }
    pub fn reload_config(&mut self) {
        self.cfg = AppConfig::from_file(&self.config_path).unwrap_or_default();
        self.providers = self
            .cfg
            .providers
            .iter()
            .map(|(n, p)| (n.clone(), p.clone()))
            .collect();
    }
    pub fn set_locale(&mut self, locale: crate::i18n::Locale) {
        self.locale = locale;
    }
    pub fn set_size(&mut self, width: i32, height: i32) {
        self.width = width.max(680);
        self.height = height.max(460);
    }
    pub fn size(&self) -> (i32, i32) {
        (self.width, self.height)
    }
    pub fn set_section(&mut self, section: Section) {
        self.section = section;
    }
    pub fn set_permissions(&mut self, permissions: Vec<PermissionStatus>) {
        self.permissions = permissions;
        if self.permission_cursor >= self.permissions.len() {
            self.permission_cursor = self.permissions.len().saturating_sub(1);
        }
    }
    pub fn refresh_permissions(&mut self) {
        self.permissions = permissions::probe_all();
    }
    fn ui(&self) -> Ui {
        Ui {
            locale: self.locale,
        }
    }
    fn text(&self, key: K) -> &'static str {
        self.ui().text(key)
    }

    /// Localized "Version x.y.z" label for the footer.
    pub fn version_text(&self) -> String {
        self.text(K::SettingsVersion)
            .replace("{version}", env!("CARGO_PKG_VERSION"))
    }

    /// Frame a provider list and select row `index` without a `SettingsWindow`
    /// slice on the caller: test helper for deterministic lists.
    pub fn selected_provider(&self) -> Option<&(String, ProviderConfig)> {
        self.providers.get(self.selected_model)
    }

    // ----------------------------------------------------------------- input

    pub fn hover_at(&mut self, x: i32, y: i32) -> bool {
        let next = self.hit_at(x, y);
        if next == self.hover {
            return false;
        }
        self.hover = next;
        if let Some(SettingsHit::Permission(index)) = next
            && index < self.permissions.len()
        {
            self.permission_cursor = index;
        }
        true
    }
    fn hit_at(&self, x: i32, y: i32) -> Option<SettingsHit> {
        let px = (x as f32 * self.scale).round() as i32;
        let py = (y as f32 * self.scale).round() as i32;
        self.last
            .iter()
            .find(|(rect, _)| {
                px >= rect.x
                    && py >= rect.y
                    && px < rect.x + rect.width as i32
                    && py < rect.y + rect.height as i32
            })
            .map(|(_, hit)| *hit)
    }
    pub fn scroll_by(&mut self, delta: i32) -> bool {
        let next = (self.scroll + delta).clamp(0, self.scroll_max.max(0));
        if next == self.scroll {
            return false;
        }
        self.scroll = next;
        true
    }
    pub fn click(&mut self, x: i32, y: i32) -> SettingsEvent {
        let Some(hit) = self.hit_at(x, y) else {
            // A click on empty space also finishes the field being edited.
            if self.editor.is_some() {
                self.commit_editor();
            }
            return SettingsEvent::None;
        };
        self.hover = Some(hit);
        if let Some(open) = self.editor.as_ref().map(|(key, _)| *key) {
            let target = match hit {
                SettingsHit::FormField(key) => Some(key),
                SettingsHit::CloudEndpoint => Some(K::ModelsEndpoint),
                SettingsHit::CloudModel => Some(K::ModelsModelId),
                SettingsHit::CloudKey => Some(K::ModelsApiKey),
                _ => None,
            };
            if target == Some(open) {
                return SettingsEvent::None;
            }
            if target.is_some() || matches!(hit, SettingsHit::FormSave | SettingsHit::CloudSave) {
                // Switching fields or saving commits first; a rejected value
                // keeps the editor open instead of moving on.
                let _ = self.commit_editor();
                if self.editor.is_some() {
                    return SettingsEvent::None;
                }
            }
        }
        self.activate(hit)
    }
    pub fn key(&mut self, key: KeyCode) -> SettingsEvent {
        if self.editor.is_some() {
            match key {
                KeyCode::Enter => {
                    let _ = self.commit_editor();
                    return SettingsEvent::None;
                }
                KeyCode::Esc => {
                    self.editor = None;
                    return SettingsEvent::None;
                }
                KeyCode::Tab | KeyCode::BackTab if matches!(self.form, Form::Provider { .. }) => {
                    let forward = key == KeyCode::Tab;
                    let Some((current, _)) = self.editor.as_ref() else {
                        return SettingsEvent::None;
                    };
                    let current = *current;
                    let _ = self.commit_editor();
                    if self.editor.is_none() {
                        self.focus_sibling_field(current, forward);
                    }
                    return SettingsEvent::None;
                }
                _ => {
                    if let Some((_, editor)) = &mut self.editor {
                        editor.key(key);
                    }
                    return SettingsEvent::None;
                }
            }
        }
        match key {
            KeyCode::Esc => {
                if !matches!(self.form, Form::None) {
                    self.form = Form::None;
                } else {
                    return SettingsEvent::Close;
                }
            }
            _ => {}
        }
        SettingsEvent::None
    }
    pub fn paste(&mut self, text: &str) -> bool {
        let Some((key, editor)) = &mut self.editor else {
            return false;
        };
        let flat = single_line(text);
        let piece = if *key == K::ModelsApiKey {
            // A pasted key fills the field: one copy when the same key was
            // copied twice (two lines), and replacing whatever was typed
            // before so two keys never run together. Anything else is kept
            // whole so the commit step can refuse it with a message.
            single_key(&flat).to_owned()
        } else {
            flat.trim().to_owned()
        };
        if piece.is_empty() {
            return true;
        }
        if *key == K::ModelsApiKey {
            editor.replace(&piece);
        } else {
            editor.insert(&piece);
        }
        true
    }
    /// Text the host should place on the clipboard for Cmd+C, if a field is
    /// open. The API key field is a secret and is never copied out.
    pub fn copy_text(&self) -> Option<&str> {
        self.editor
            .as_ref()
            .filter(|(key, _)| *key != K::ModelsApiKey)
            .map(|(_, e)| e.value())
    }
    pub fn editing(&self) -> bool {
        self.editor.is_some()
    }
    pub fn editor_text(&self) -> Option<&str> {
        self.editor.as_ref().map(|(_, e)| e.value())
    }
    pub fn download_active(&self) -> bool {
        self.download_child.is_some()
    }

    fn refresh_providers(&mut self) {
        self.providers = self
            .cfg
            .providers
            .iter()
            .map(|(n, p)| (n.clone(), p.clone()))
            .collect();
        if self.selected_model >= self.providers.len() {
            self.selected_model = self.providers.len().saturating_sub(1);
        }
    }
    fn persist_provider(&mut self, original: Option<&str>, name: &str, provider: ProviderConfig) {
        let edit = match original {
            Some(original) => crate::config::ModelEdit::Edit {
                original: original.to_owned(),
                name: name.to_owned(),
                provider,
            },
            None => crate::config::ModelEdit::Add {
                name: name.to_owned(),
                provider,
            },
        };
        match crate::config::persist::save_model_edit(&self.config_path, edit) {
            Ok(updated) => {
                self.cfg = updated;
                self.refresh_providers();
                self.saved_ok = Some(true);
                self.notice = Some(self.text(K::SettingsSaved).to_owned());
                self.form = Form::None;
                self.editor = None;
            }
            Err(error) => {
                self.saved_ok = Some(false);
                let msg = if error.kind() == std::io::ErrorKind::InvalidInput {
                    self.text(K::ModelsNameTaken).to_owned()
                } else if error.kind() == std::io::ErrorKind::NotFound {
                    self.text(K::SettingsSaveFailed).to_owned()
                } else {
                    format!("{} ({})", self.text(K::SettingsSaveFailed), error.kind())
                };
                self.notice = Some(msg);
            }
        }
    }
    fn commit_editor(&mut self) -> SettingsEvent {
        let Some((key, editor)) = self.editor.take() else {
            return SettingsEvent::None;
        };
        let value = single_line(editor.value());
        if matches!(self.form, Form::None) {
            return self.commit_speech_field(key, value);
        }
        let Form::Provider { form, .. } = &mut self.form else {
            return SettingsEvent::None;
        };
        match key {
            K::ModelsName => {
                if value.trim().is_empty() {
                    self.notice = Some(self.text(K::ModelsRequired).to_owned());
                    self.editor = Some((key, Editor::new(&value)));
                    return SettingsEvent::None;
                }
                form.name = value.trim().to_owned();
            }
            K::ModelsEndpoint => form.endpoint = value.trim().to_owned(),
            K::ModelsModelId => form.model = value.trim().to_owned(),
            K::ModelsApiKey => {
                // A single-line field turns a pasted line break into a space, so
                // the same key copied twice arrives as two whitespace-separated
                // copies: keep one. An empty field leaves the stored key as it
                // is; anything else with whitespace is refused and the editor
                // stays open with the text so it can be fixed.
                let key = single_key(&value);
                if key.is_empty() {
                    self.notice = None;
                    return SettingsEvent::None;
                }
                if key.contains(char::is_whitespace) {
                    self.notice = Some(self.text(K::ModelsKeyInvalid).to_owned());
                    self.editor = Some((K::ModelsApiKey, Editor::new(key)));
                    return SettingsEvent::None;
                }
                if form.credential.is_none() {
                    form.credential = Some(format!("WORKDIVE_{}", uuid::Uuid::new_v4().simple()));
                }
                let credential = form.credential.clone().unwrap();
                if self
                    .store
                    .store(&credential, &SecretValue::new(key))
                    .is_err()
                {
                    self.notice = Some(self.text(K::ModelsKeyError).to_owned());
                    self.editor = Some((K::ModelsApiKey, Editor::new(key)));
                    return SettingsEvent::None;
                }
                form.api_key = "********".to_owned();
            }
            _ => {}
        }
        self.notice = None;
        SettingsEvent::None
    }
    /// Commit a cloud speech field or the cloud key. Text stays in the
    /// pending `cloud` state until the save button writes the provider.
    fn commit_speech_field(&mut self, key: K, value: String) -> SettingsEvent {
        let trimmed = value.trim().to_owned();
        let (endpoint, model) = match &self.cloud {
            SpeechCloud::Done { endpoint, model } => (endpoint.clone(), model.clone()),
            SpeechCloud::None => (
                if key == K::ModelsEndpoint {
                    trimmed.clone()
                } else {
                    self.cloud_endpoint()
                },
                if key == K::ModelsModelId {
                    trimmed.clone()
                } else {
                    self.cloud_model()
                },
            ),
        };
        match key {
            K::ModelsEndpoint => {
                if trimmed.is_empty() {
                    self.notice = Some(self.text(K::ModelsRequired).to_owned());
                    self.editor = Some((key, Editor::new(&trimmed)));
                    return SettingsEvent::None;
                }
                self.cloud = SpeechCloud::Done {
                    endpoint: trimmed,
                    model,
                };
            }
            K::ModelsModelId => {
                if trimmed.is_empty() {
                    self.notice = Some(self.text(K::ModelsRequired).to_owned());
                    self.editor = Some((key, Editor::new(&trimmed)));
                    return SettingsEvent::None;
                }
                self.cloud = SpeechCloud::Done {
                    endpoint,
                    model: trimmed,
                };
            }
            K::ModelsApiKey => {
                // Leaving the cloud key empty keeps an existing key unchanged.
                if trimmed.is_empty() {
                    self.notice = None;
                    return SettingsEvent::None;
                }
                self.cloud_key = Some(trimmed);
            }
            _ => {}
        }
        self.notice = None;
        SettingsEvent::None
    }
    fn begin_edit(&mut self, key: K) -> bool {
        let Form::Provider { form, .. } = &self.form else {
            return false;
        };
        let initial = match key {
            K::ModelsName => form.name.clone(),
            K::ModelsEndpoint => form.endpoint.clone(),
            K::ModelsModelId => form.model.clone(),
            K::ModelsApiKey => String::new(),
            _ => return false,
        };
        self.editor = Some((key, Editor::new(&initial)));
        self.notice = None;
        true
    }
    /// Move from the just-committed field to the next (`forward`) or previous
    /// one in the provider form, opening its editor.
    fn focus_sibling_field(&mut self, from: K, forward: bool) {
        const ORDER: [K; 4] = [
            K::ModelsName,
            K::ModelsEndpoint,
            K::ModelsModelId,
            K::ModelsApiKey,
        ];
        let Some(index) = ORDER.iter().position(|key| *key == from) else {
            return;
        };
        let next = if forward {
            ORDER.get(index + 1)
        } else {
            index.checked_sub(1).and_then(|i| ORDER.get(i))
        };
        if let Some(next) = next.copied() {
            self.begin_edit(next);
        }
    }
    fn save_form(&mut self) -> SettingsEvent {
        // Commit whatever field is open first; a rejected value keeps the
        // editor open and stops the save so nothing typed is lost.
        if self.editor.is_some() {
            let _ = self.commit_editor();
            if self.editor.is_some() {
                return SettingsEvent::None;
            }
        }
        let Form::Provider { original, form } = &self.form else {
            return SettingsEvent::None;
        };
        let original = original.clone();
        let name = form.name.trim().to_owned();
        let provider = form.to_provider();
        let role = form.role.to_owned();
        let valid = !name.is_empty()
            && !matches!(
                name.as_str(),
                "disabled" | "local" | "direct" | "os" | "passthrough"
            )
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
        if !valid {
            self.notice = Some(self.text(K::ModelsRequired).to_owned());
            return SettingsEvent::None;
        }
        if original.as_ref() != Some(&name) && self.providers.iter().any(|(n, _)| *n == name) {
            self.notice = Some(self.text(K::ModelsNameTaken).to_owned());
            return SettingsEvent::None;
        }
        // Bind the freshly created provider to its natural role so the new
        // entry takes effect (the Models section of the panel shows roles).
        self.persist_provider(original.as_deref(), &name, provider);
        if self.saved_ok == Some(true) {
            let bind = crate::config::ModelEdit::Bind {
                role,
                route: crate::config::RoleRoute::Named(name.clone()),
            };
            if let Ok(updated) = crate::config::persist::save_model_edit(&self.config_path, bind) {
                self.cfg = updated;
            }
            self.notice = Some(self.text(K::SettingsSaved).to_owned());
        }
        SettingsEvent::None
    }
    fn delete_selected(&mut self) {
        let Some((name, _)) = self.providers.get(self.selected_model).cloned() else {
            return;
        };
        match crate::config::persist::save_model_edit(
            &self.config_path,
            crate::config::ModelEdit::Remove { name },
        ) {
            Ok(updated) => {
                self.cfg = updated;
                self.refresh_providers();
                self.notice = Some(self.text(K::SettingsSaved).to_owned());
            }
            Err(_) => {
                self.notice = Some(self.text(K::ModelsInUse).to_owned());
            }
        }
    }
    fn start_download(&mut self, index: usize) -> SettingsEvent {
        let Some(engine) = self.engines.get(index).copied() else {
            return SettingsEvent::None;
        };
        if self.download_child.is_none() {
            match local_stt::download(engine) {
                Ok(child) => {
                    self.download_child = Some(child);
                }
                Err(_) => {
                    self.notice = Some(self.text(K::SettingsSaveFailed).to_owned());
                }
            }
        }
        // The event lets the host start the launcher on a worker thread too.
        SettingsEvent::DownloadEngine(engine)
    }
    fn poll_download(&mut self) {
        if let Some(child) = &mut self.download_child
            && matches!(child.try_wait(), Ok(Some(_)) | Err(_))
        {
            self.download_child = None;
        }
    }
    /// Toggle the acoustic wake word on or off and persist `[wake]`. Turning
    /// it on with no words yet presets the first built-in phrase, and the
    /// legacy `[control] wake_enabled` is let go so the new section owns the
    /// behaviour from then on.
    fn toggle_wake(&mut self) -> SettingsEvent {
        let enabled = !self.cfg.wake.enabled;
        self.apply_wake(enabled, None)
    }

    fn cycle_wake_sensitivity(&mut self) -> SettingsEvent {
        let next = match wake_sensitivity_index(self.cfg.wake.threshold) {
            0 => 0.35,
            1 => 0.18,
            _ => 0.25,
        };
        self.apply_wake(self.cfg.wake.enabled, Some(next))
    }

    fn apply_wake(&mut self, enabled: bool, threshold: Option<f32>) -> SettingsEvent {
        let mut next = self.cfg.clone();
        next.wake.enabled = enabled;
        if threshold.is_some() {
            next.wake.threshold = threshold.unwrap();
        }
        if enabled && next.wake.words.is_empty() {
            next.wake.words = vec!["你好小迪".to_owned()];
        }
        match crate::config::persist::save_wake_settings(&self.config_path, &next.wake) {
            Ok(updated) => {
                self.cfg = updated;
                self.saved_ok = Some(true);
                self.notice = Some(self.text(K::SettingsSaved).to_owned());
            }
            Err(error) => {
                self.saved_ok = Some(false);
                self.notice = Some(format!("{} ({error})", self.text(K::SettingsSaveFailed)));
            }
        }
        SettingsEvent::None
    }

    fn activate(&mut self, hit: SettingsHit) -> SettingsEvent {
        // Any open field was already committed (or rejected) by `click`, or
        // is being abandoned by a navigation hit.
        if matches!(
            hit,
            SettingsHit::Section(_)
                | SettingsHit::Model(_)
                | SettingsHit::AddModel
                | SettingsHit::EditModel
                | SettingsHit::Close
        ) {
            self.editor = None;
        }
        match hit {
            SettingsHit::Section(section) => {
                self.section = section;
                self.scroll = 0;
                self.form = Form::None;
                self.editor = None;
                if section == Section::Permissions {
                    self.refresh_permissions();
                }
            }
            SettingsHit::Model(index) => {
                if index < self.providers.len() {
                    self.selected_model = index;
                }
                self.form = Form::None;
                self.editor = None;
            }
            SettingsHit::AddModel => {
                self.form = Form::Provider {
                    original: None,
                    form: Box::new(ProviderForm::new("openai-compat")),
                };
                self.editor = None;
                self.notice = None;
            }
            SettingsHit::EditModel => {
                if let Some((name, provider)) = self.providers.get(self.selected_model).cloned() {
                    let mut form = ProviderForm::new(&provider.kind);
                    form.name = name.clone();
                    form.endpoint = provider.endpoint.clone().unwrap_or_default();
                    form.model = provider.model.clone().unwrap_or_default();
                    form.credential = provider.credential_name.clone();
                    self.form = Form::Provider {
                        original: Some(name),
                        form: Box::new(form),
                    };
                    self.editor = None;
                    self.notice = None;
                }
            }
            SettingsHit::DeleteModel => self.delete_selected(),
            SettingsHit::FormField(key) => {
                self.begin_edit(key);
            }
            SettingsHit::FormSave => return self.save_form(),
            SettingsHit::Engine(index) => {
                if index < self.engines.len() {
                    self.cloud = SpeechCloud::None;
                    self.apply_engine(index);
                }
            }
            SettingsHit::DownloadEngine(index) => return self.start_download(index),
            SettingsHit::UseLocal => self.set_local_speech(),
            SettingsHit::CloudEndpoint => {
                self.begin_text_field(K::ModelsEndpoint, self.cloud_endpoint());
            }
            SettingsHit::CloudModel => {
                self.begin_text_field(K::ModelsModelId, self.cloud_model());
            }
            SettingsHit::CloudKey => {
                self.begin_text_field(K::ModelsApiKey, String::new());
            }
            SettingsHit::CloudSave => self.save_cloud_speech(),
            SettingsHit::WakeEnable => return self.toggle_wake(),
            SettingsHit::WakeSensitivity => return self.cycle_wake_sensitivity(),
            SettingsHit::Permission(index) => {
                self.permission_cursor = index;
                self.notice = None;
            }
            SettingsHit::RequestPermission => {
                if let Some(status) = self.permissions.get(self.permission_cursor)
                    && status.state == PermissionState::Denied
                {
                    return SettingsEvent::RequestPermission(status.permission);
                }
                self.refresh_permissions();
            }
            SettingsHit::OpenSettings => {
                if let Some(status) = self.permissions.get(self.permission_cursor) {
                    return SettingsEvent::OpenSettings(status.permission);
                }
            }
            SettingsHit::Recheck => {
                self.refresh_permissions();
                self.notice = (!permissions::all_required_granted(&self.permissions))
                    .then(|| self.text(K::SetupPermitRequested).to_owned());
            }
            SettingsHit::Close => return SettingsEvent::Close,
        }
        SettingsEvent::None
    }
    fn begin_text_field(&mut self, key: K, initial: String) {
        self.editor = Some((key, Editor::new(&initial)));
        self.notice = None;
    }
    fn cloud_endpoint(&self) -> String {
        match &self.cloud {
            SpeechCloud::Done { endpoint, .. } => endpoint.clone(),
            SpeechCloud::None => "https://api.openai.com/v1".to_owned(),
        }
    }
    fn cloud_model(&self) -> String {
        match &self.cloud {
            SpeechCloud::Done { model, .. } => model.clone(),
            SpeechCloud::None => "whisper-1".to_owned(),
        }
    }
    fn active_engine(&self) -> Option<Engine> {
        let provider = self.cfg.providers.get(self.cfg.routing.speech.provider())?;
        let is_local = provider
            .endpoint
            .as_deref()
            .and_then(|ep| url::Url::parse(ep).ok())
            .and_then(|u| u.host_str().map(str::to_owned))
            .is_some_and(|h| h == "127.0.0.1" || h == "localhost");
        if !is_local {
            return None;
        }
        Some(Engine::from_model(
            provider.model.as_deref().unwrap_or("whisper-1"),
        ))
    }
    fn apply_engine(&mut self, index: usize) {
        self.set_local_speech_for(index);
    }
    fn set_local_speech(&mut self) {
        if let SpeechCloud::Done { endpoint, model } = &self.cloud {
            let endpoint = endpoint.clone();
            let model = model.clone();
            let provider = ProviderConfig {
                kind: "openai-transcribe".into(),
                endpoint: Some(endpoint),
                model: Some(model),
                ..Default::default()
            };
            let add = if self.cfg.providers.contains_key("cloud-speech") {
                crate::config::ModelEdit::Edit {
                    original: "cloud-speech".into(),
                    name: "cloud-speech".into(),
                    provider,
                }
            } else {
                crate::config::ModelEdit::Add {
                    name: "cloud-speech".into(),
                    provider,
                }
            };
            let _ = crate::config::persist::save_model_edit(&self.config_path, add);
            let _ = crate::config::persist::save_model_edit(
                &self.config_path,
                crate::config::ModelEdit::Bind {
                    role: "speech".into(),
                    route: crate::config::RoleRoute::Named("cloud-speech".into()),
                },
            );
            self.reload_config();
            return;
        }
        // Pick the active engine row, defaulting to Whisper.
        let engine = self.active_engine().unwrap_or(Engine::Whisper);
        self.set_local_speech_for(if engine == Engine::Whisper { 0 } else { 1 });
    }
    fn set_local_speech_for(&mut self, index: usize) {
        let Some(engine) = self.engines.get(index).copied() else {
            return;
        };
        let name = "local-stt";
        let provider = ProviderConfig {
            kind: "openai-transcribe".into(),
            endpoint: Some(format!(
                "http://127.0.0.1:{}/v1",
                local_stt::port_of(engine)
            )),
            model: Some(
                match engine {
                    Engine::Whisper => "whisper-1",
                    Engine::SenseVoice => "sensevoice",
                }
                .into(),
            ),
            ..Default::default()
        };
        let edit = if self.cfg.providers.contains_key(name) {
            crate::config::ModelEdit::Edit {
                original: name.into(),
                name: name.into(),
                provider,
            }
        } else {
            crate::config::ModelEdit::Add {
                name: name.into(),
                provider,
            }
        };
        if crate::config::persist::save_model_edit(&self.config_path, edit).is_ok() {
            let _ = crate::config::persist::save_model_edit(
                &self.config_path,
                crate::config::ModelEdit::Bind {
                    role: "speech".into(),
                    route: crate::config::RoleRoute::Named(name.into()),
                },
            );
            self.reload_config();
            self.notice = Some(self.text(K::SettingsSaved).to_owned());
        } else {
            self.notice = Some(self.text(K::SettingsSaveFailed).to_owned());
        }
    }
    fn save_cloud_speech(&mut self) {
        if self.editor.is_some() {
            let _ = self.commit_editor();
            if self.editor.is_some() {
                return;
            }
        }
        self.notice = None;
        let endpoint = self.cloud_endpoint();
        let model = self.cloud_model();
        if !(endpoint.starts_with("http://") || endpoint.starts_with("https://")) {
            self.notice = Some(self.text(K::ModelsInvalidEndpoint).to_owned());
            return;
        }
        let credential = if let Some(key) = self.cloud_key.clone() {
            let name = "CLOUD_SPEECH_API_KEY".to_owned();
            if self.store.store(&name, &SecretValue::new(key)).is_err() {
                self.notice = Some(self.text(K::ModelsKeyError).to_owned());
                return;
            }
            Some(name)
        } else {
            // An earlier save may have stored a key under this provider. If
            // there is none and the endpoint is not a local/keyless server,
            // binding this provider would leave the speech route without a
            // credential and the daemon unable to start.
            self.cfg
                .providers
                .get("cloud-speech")
                .and_then(|p| p.credential_name.clone())
        };
        let candidate = ProviderConfig {
            kind: "openai-transcribe".into(),
            endpoint: Some(endpoint.clone()),
            model: Some(model.clone()),
            credential_name: credential.clone(),
            ..Default::default()
        };
        if !matches!(self.store.resolve(&candidate), Ok(_)) {
            self.notice = Some(self.text(K::SettingsCloudKeyRequired).to_owned());
            return;
        }
        self.cloud = SpeechCloud::Done { endpoint, model };
        self.set_local_speech();
        if let Some(credential) = credential
            && let Some(provider) = self.cfg.providers.get_mut("cloud-speech")
        {
            provider.credential_name = Some(credential);
            let edit = crate::config::ModelEdit::Edit {
                original: "cloud-speech".into(),
                name: "cloud-speech".into(),
                provider: provider.clone(),
            };
            if crate::config::persist::save_model_edit(&self.config_path, edit).is_ok() {
                self.reload_config();
            }
        }
        if self.notice.is_none() {
            self.notice = Some(self.text(K::SettingsSaved).to_owned());
        }
    }
}

#[derive(Clone, Copy)]
struct Ui {
    locale: crate::i18n::Locale,
}
impl Ui {
    fn text(self, key: K) -> &'static str {
        crate::i18n::I18nCatalog::new(self.locale).text(key)
    }
}

impl SettingsWindow {
    // ---------------------------------------------------------------- render

    pub fn render(&mut self, scale: f32) -> SettingsScreen {
        self.poll_download();
        let s = if scale.is_finite() {
            scale.clamp(1., 3.)
        } else {
            1.
        };
        self.scale = s;
        let pw = (self.width as f32 * s).round() as u32;
        let ph = (self.height as f32 * s).round() as u32;
        let mut pixels = Pixmap::new(pw, ph).expect("settings pixmap");
        face(&mut pixels, (16. * s).round() as u32, s, 252);
        let mut fonts = self.fonts.take().unwrap_or_else(render::font_system);
        let mut cache = self.cache.take().unwrap_or_else(SwashCache::new);
        let mut paint = Paint {
            pix: &mut pixels,
            fonts: &mut fonts,
            cache: &mut cache,
            s,
            width: self.width,
            height: self.height,
            hits: Vec::new(),
            labels: Vec::new(),
            hover: self.hover,
            clip: (0, self.height),
        };
        paint.header(self);
        paint.nav(self);
        let body = Rect {
            x: NAV_W + PAD,
            y: HEADER,
            width: (self.width - NAV_W - PAD * 2) as u32,
            height: (self.height - HEADER - FOOTER) as u32,
        };
        paint.clip = (body.y, body.y + body.height as i32 - 4);
        let mut new_scroll_max = self.scroll_max;
        let mut new_scroll = self.scroll;
        match self.section {
            Section::Models => {
                if matches!(self.form, Form::None) {
                    new_scroll_max = paint.models(self, body, self.scroll);
                    new_scroll = self.scroll.clamp(0, new_scroll_max);
                } else {
                    paint.provider_form(self, body, self.editor.as_ref());
                }
            }
            Section::Speech => {
                new_scroll_max = paint.speech(self, body, self.scroll);
                new_scroll = self.scroll.clamp(0, new_scroll_max);
            }
            Section::Permissions => paint.permissions(self, body),
        }
        paint.footer(self);
        let hits = paint.hits;
        let mut labels = paint.labels;
        self.fonts = Some(fonts);
        self.cache = Some(cache);
        self.scroll_max = new_scroll_max;
        self.scroll = new_scroll;
        self.last = hits.clone();
        let version = self.version_text();
        if !labels.iter().any(|label| label.contains(&version)) {
            labels.push(version);
        }
        self.last_labels = labels.clone();
        SettingsScreen {
            pixels,
            hits,
            labels,
        }
    }
}

struct Paint<'a> {
    pix: &'a mut Pixmap,
    fonts: &'a mut FontSystem,
    cache: &'a mut SwashCache,
    s: f32,
    width: i32,
    height: i32,
    hits: Vec<(Rect, SettingsHit)>,
    labels: Vec<String>,
    hover: Option<SettingsHit>,
    clip: (i32, i32),
}

impl Paint<'_> {
    fn clipped(&self, y: i32, h: i32) -> bool {
        y + h <= self.clip.0 || y >= self.clip.1
    }
    fn px(&self, v: f32) -> i32 {
        (v * self.s).round() as i32
    }
    fn rect(&self, x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect {
            x: self.px(x as f32),
            y: self.px(y as f32),
            width: (self.px((x + w) as f32) - self.px(x as f32)).max(0) as u32,
            height: (self.px((y + h) as f32) - self.px(y as f32)).max(0) as u32,
        }
    }
    fn fill_box(&mut self, x: i32, y: i32, w: i32, h: i32, radius: f32, color: Color) {
        if w <= 0 || h <= 0 {
            return;
        }
        let b = self.rect(x, y, w, h);
        if let Some(path) = rounded(b, radius * self.s) {
            fill(self.pix, &path, color);
        }
    }
    fn outline_box(&mut self, x: i32, y: i32, w: i32, h: i32, radius: f32, color: Color) {
        if w <= 0 || h <= 0 {
            return;
        }
        let b = self.rect(x, y, w, h);
        if let Some(path) = rounded(b, radius * self.s) {
            stroke(self.pix, &path, color, self.s);
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn text(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        text: &str,
        color: Color,
        size: f32,
        weight: Weight,
        align: Align,
    ) {
        if text.is_empty() || w <= 0 || h <= 0 {
            return;
        }
        let b = self.rect(x, y, w, h);
        let (pix, fonts, cache) = (&mut *self.pix, &mut *self.fonts, &mut *self.cache);
        draw_text(
            (fonts, cache),
            pix,
            b,
            text,
            color,
            (size * self.s, weight, align),
            false,
        );
    }
    fn text_width(&mut self, text: &str, size: f32) -> i32 {
        let w = crate::i18n::measure::measure_width(self.fonts, text, size * self.s);
        (w / self.s).ceil() as i32
    }
    fn add_hit(&mut self, x: i32, y: i32, w: i32, h: i32, hit: SettingsHit, label: &str) {
        if w <= 0 || h <= 0 {
            return;
        }
        self.hits.push((
            Rect {
                x: self.px(x as f32),
                y: self.px(y as f32),
                width: (self.px((x + w) as f32) - self.px(x as f32)).max(1) as u32,
                height: (self.px((y + h) as f32) - self.px(y as f32)).max(1) as u32,
            },
            hit,
        ));
        self.labels.push(label.to_owned());
    }
    fn header(&mut self, window: &SettingsWindow) {
        let title = window.text(K::SettingsTitle);
        self.text(
            PAD,
            24,
            self.width - PAD * 2 - 96,
            30,
            title,
            INK,
            20.,
            Weight::BOLD,
            Align::Left,
        );
        // Close button at the top right.
        let label = window.text(K::TuiClose);
        let bw = self.text_width(label, 14.) + 32;
        let bx = self.width - PAD - bw;
        let hit = SettingsHit::Close;
        let hovered = self.hover == Some(hit);
        self.fill_box(bx, 20, bw, 32, 10., if hovered { ROW_HOVER } else { ROW });
        self.outline_box(bx, 20, bw, 32, 10., BORDER);
        self.text(
            bx,
            27,
            bw,
            20,
            label,
            INK,
            14.,
            Weight::SEMIBOLD,
            Align::Center,
        );
        self.add_hit(bx, 20, bw, 32, hit, label);
        self.fill_box(PAD, HEADER - 8, self.width - PAD * 2, 1, 0., BORDER);
    }
    fn nav(&mut self, window: &SettingsWindow) {
        let top = HEADER + 16;
        let mut y = top;
        for section in Section::ALL {
            let label = window.text(section.label());
            let selected = window.section == section;
            let hit = SettingsHit::Section(section);
            let x = 14;
            let w = NAV_W - 28;
            let h = 44;
            self.fill_box(x, y, w, h, 10., if selected { ROW_SELECTED } else { ROW });
            if !selected && self.hover == Some(hit) {
                self.fill_box(x, y, w, h, 10., ROW_HOVER);
            }
            if selected {
                self.fill_box(x, y, 4, h, 2., ACCENT);
                self.text(
                    x + 22,
                    y + 11,
                    24,
                    22,
                    "✓",
                    ACCENT,
                    14.,
                    Weight::BOLD,
                    Align::Left,
                );
            }
            self.text(
                x + 48,
                y + 11,
                w - 60,
                22,
                label,
                INK,
                14.5,
                Weight::SEMIBOLD,
                Align::Left,
            );
            self.add_hit(x, y, w, h, hit, label);
            y += h + 8;
        }
    }
    fn footer(&mut self, window: &SettingsWindow) {
        let top = self.height - FOOTER;
        self.fill_box(PAD, top, self.width - PAD * 2, 1, 0., BORDER);
        let notice = window.notice.as_deref().or_else(|| {
            window
                .download_active()
                .then_some(window.text(K::SettingsDownloading))
        });
        // The version sits at the right edge; a notice keeps the left side.
        let version = window.version_text();
        let version_w = self.text_width(&version, 12.5) + 4;
        let version_x = self.width - PAD - version_w;
        if let Some(text) = notice {
            let color = if window.saved_ok == Some(false) {
                WARN
            } else {
                MUTED
            };
            self.text(
                PAD,
                top + 14,
                (version_x - 16 - PAD).max(0),
                20,
                text,
                color,
                12.5,
                Weight::MEDIUM,
                Align::Left,
            );
        }
        self.text(
            version_x,
            top + 14,
            version_w,
            20,
            &version,
            MUTED,
            12.5,
            Weight::NORMAL,
            Align::Right,
        );
    }

    /// Models section when no form is open: list the configured providers.
    fn models(&mut self, window: &SettingsWindow, body: Rect, scroll: i32) -> i32 {
        let x = body.x as i32;
        let w = body.width as i32;
        let row_h = 58;
        let step = row_h + 8;
        let header_h = 42;
        let view_top = body.y as i32;
        let view_bottom = view_top + body.height as i32;
        let total = window.providers.len() as i32 * step + header_h + 8;
        let max_scroll = (total - body.height as i32).max(0);
        let scroll = scroll.clamp(0, max_scroll);
        let mut y = view_top - scroll;
        // Section title + hint
        let hint = window.text(K::SettingsModelHint);
        self.text(x, y, w, 20, hint, MUTED, 13., Weight::NORMAL, Align::Left);
        // Add model button on the title row.
        let add = window.text(K::SettingsAddModel);
        let add_w = self.text_width(add, 14.) + 32;
        let add_x = x + w - add_w;
        let add_hovered = self.hover == Some(SettingsHit::AddModel);
        self.fill_box(
            add_x,
            y - 6,
            add_w,
            32,
            10.,
            if add_hovered {
                Color::rgb(230, 92, 54)
            } else {
                ACCENT
            },
        );
        self.text(
            add_x,
            y + 1,
            add_w,
            20,
            add,
            Color::rgb(255, 250, 245),
            14.,
            Weight::SEMIBOLD,
            Align::Center,
        );
        self.add_hit(add_x, y - 6, add_w, 32, SettingsHit::AddModel, add);
        // Edit and Delete act on the selected provider row.
        let has_selection = !window.providers.is_empty();
        let mut bx = add_x - 8;
        for (key, hit) in [
            (K::SettingsDeleteModel, SettingsHit::DeleteModel),
            (K::SettingsEditModel, SettingsHit::EditModel),
        ] {
            let label = window.text(key);
            let bw = self.text_width(label, 13.5) + 28;
            bx -= bw;
            let enabled = has_selection;
            let hovered = enabled && self.hover == Some(hit);
            self.fill_box(
                bx,
                y - 6,
                bw,
                32,
                10.,
                if hovered { ROW_HOVER } else { ROW },
            );
            self.outline_box(bx, y - 6, bw, 32, 10., BORDER);
            self.text(
                bx,
                y + 1,
                bw,
                20,
                label,
                if enabled { INK } else { MUTED },
                13.5,
                Weight::SEMIBOLD,
                Align::Center,
            );
            if enabled {
                self.add_hit(bx, y - 6, bw, 32, hit, label);
            }
            bx -= 8;
        }
        y += header_h;
        if window.providers.is_empty() {
            self.text(x, y, w, 22, "", MUTED, 14., Weight::NORMAL, Align::Left);
            return max_scroll;
        }
        for (index, (name, provider)) in window.providers.iter().enumerate() {
            let top = y.max(view_top);
            let bottom = (y + row_h).min(view_bottom);
            if bottom - top >= 16 {
                let selected = index == window.selected_model;
                let hit = SettingsHit::Model(index);
                self.fill_box(
                    x,
                    top,
                    w,
                    bottom - top,
                    10.,
                    if selected { ROW_SELECTED } else { ROW },
                );
                if !selected && self.hover == Some(hit) {
                    self.fill_box(x, top, w, bottom - top, 10., ROW_HOVER);
                }
                let center = y + row_h / 2;
                if center >= view_top + 10 && center <= view_bottom - 10 {
                    if selected {
                        self.fill_box(x, top, 4, bottom - top, 2., ACCENT);
                    }
                    let kind_label = if PROVIDER_KINDS.contains(&provider.kind.as_str()) {
                        provider.kind.clone()
                    } else {
                        "openai-realtime".to_owned()
                    };
                    let model = provider
                        .model
                        .clone()
                        .or_else(|| crate::config::effective_model_id(provider).map(str::to_owned))
                        .unwrap_or_default();
                    self.text(
                        x + 22,
                        y + 9,
                        (w - 44).max(60) / 2,
                        22,
                        name,
                        INK,
                        15.,
                        Weight::SEMIBOLD,
                        Align::Left,
                    );
                    self.text(
                        x + 22,
                        y + 32,
                        w - 44,
                        20,
                        &kind_label,
                        MUTED,
                        12.5,
                        Weight::NORMAL,
                        Align::Left,
                    );
                    if !model.is_empty() {
                        let mw = self.text_width(&model, 12.5);
                        self.text(
                            x + w - mw - 18,
                            y + 20,
                            mw + 4,
                            20,
                            &model,
                            MUTED,
                            12.5,
                            Weight::MEDIUM,
                            Align::Right,
                        );
                    }
                }
                self.add_hit(x, top, w, bottom - top, hit, name);
            }
            y += step;
        }
        max_scroll
    }
    fn provider_form(&mut self, window: &SettingsWindow, body: Rect, editor: Option<&(K, Editor)>) {
        let x = body.x as i32;
        let w = body.width as i32;
        let Form::Provider { form, .. } = &window.form else {
            return;
        };
        let editing_existing = matches!(
            &window.form,
            Form::Provider {
                original: Some(_),
                ..
            }
        );
        let title = window.text(if editing_existing {
            K::SettingsEditModel
        } else {
            K::SettingsAddModel
        });
        let mut y = body.y as i32;
        self.text(x, y, w - 96, 26, title, INK, 16., Weight::BOLD, Align::Left);
        // Cancel back to the list.
        let back = window.text(K::TuiBack);
        let bw = self.text_width(back, 13.5) + 28;
        let bx = x + w - bw;
        self.fill_box(bx, y - 2, bw, 30, 10., ROW);
        self.outline_box(bx, y - 2, bw, 30, 10., BORDER);
        self.text(
            bx,
            y + 4,
            bw,
            20,
            back,
            INK,
            13.5,
            Weight::SEMIBOLD,
            Align::Center,
        );
        self.add_hit(bx, y - 2, bw, 30, SettingsHit::Model(0), back);
        y += 40;
        let rows: [(K, String, &str); 4] = [
            (
                K::ModelsName,
                form.name.clone(),
                if form.name.is_empty() { "" } else { "text" },
            ),
            (K::ModelsEndpoint, form.endpoint.clone(), "text"),
            (K::ModelsModelId, form.model.clone(), "text"),
            (
                K::ModelsApiKey,
                if form.api_key.is_empty() {
                    window.text(K::ModelsKeySet).to_owned()
                } else {
                    form.api_key.clone()
                },
                "password",
            ),
        ];
        for (key, value, _) in &rows {
            let editing = editor.is_some_and(|(k, _)| k == key);
            let hovered = self.hover == Some(SettingsHit::FormField(*key));
            let row_h = 58;
            self.fill_box(
                x,
                y,
                w,
                row_h,
                10.,
                if editing { ROW_SELECTED } else { ROW },
            );
            if hovered && !editing {
                self.fill_box(x, y, w, row_h, 10., ROW_HOVER);
            }
            if editing {
                self.fill_box(x, y, 4, row_h, 2., ACCENT);
            }
            self.text(
                x + 18,
                y + 7,
                w - 36,
                18,
                window.text(*key),
                MUTED,
                12.,
                Weight::MEDIUM,
                Align::Left,
            );
            if editing {
                let text = editor
                    .map(|(_, e)| e.value().to_owned())
                    .unwrap_or_default();
                let shown = if *key == K::ModelsApiKey {
                    "•".repeat(text.chars().count())
                } else {
                    text
                };
                let with_caret = format!("{shown}_");
                let color = if *key == K::ModelsApiKey { WARN } else { INK };
                self.text(
                    x + 18,
                    y + 28,
                    w - 36,
                    24,
                    &with_caret,
                    color,
                    14.5,
                    Weight::SEMIBOLD,
                    Align::Left,
                );
            } else {
                let (shown, color) = if value.is_empty() {
                    (window.text(K::TuiMissing).to_owned(), MUTED)
                } else {
                    (value.to_string(), INK)
                };
                self.text(
                    x + 18,
                    y + 28,
                    w - 36,
                    24,
                    &shown,
                    color,
                    14.5,
                    Weight::SEMIBOLD,
                    Align::Left,
                );
            }
            self.add_hit(
                x,
                y,
                w,
                row_h,
                SettingsHit::FormField(*key),
                window.text(*key),
            );
            y += row_h + 8;
        }
        // Save button
        let save = window.text(K::TuiSave);
        let sw = self.text_width(save, 14.) + 40;
        let hovered = self.hover == Some(SettingsHit::FormSave);
        self.fill_box(
            x + w - sw,
            y + 8,
            sw,
            38,
            10.,
            if hovered {
                Color::rgb(230, 92, 54)
            } else {
                ACCENT
            },
        );
        self.text(
            x + w - sw,
            y + 17,
            sw,
            22,
            save,
            Color::rgb(255, 250, 245),
            14.,
            Weight::SEMIBOLD,
            Align::Center,
        );
        self.add_hit(x + w - sw, y + 8, sw, 38, SettingsHit::FormSave, save);
    }
    fn speech(&mut self, window: &SettingsWindow, body: Rect, scroll: i32) -> i32 {
        let x = body.x as i32;
        let w = body.width as i32;
        let mut y = body.y as i32 - scroll;
        self.text(
            x,
            y,
            w,
            22,
            window.text(K::SettingsLocalSpeech),
            INK,
            15.,
            Weight::SEMIBOLD,
            Align::Left,
        );
        y += 30;
        let active = window.active_engine();
        for (index, engine) in window.engines.iter().enumerate() {
            let present = local_stt::model_present(*engine);
            // SenseVoice starts its own background download the first time the
            // route is bound; the row shows that progress without a click.
            let downloading = (window.download_child.is_some()
                || local_stt::auto_download_active(*engine))
                && !present;
            let (name, desc) = match engine {
                Engine::Whisper => (
                    window.text(K::SetupSpeechWhisper),
                    window.text(K::SetupSpeechWhisperDesc),
                ),
                Engine::SenseVoice => (
                    window.text(K::SetupSpeechSenseVoice),
                    window.text(K::SetupSpeechSenseVoiceDesc),
                ),
            };
            let row_h = 76;
            if self.clipped(y, row_h) {
                y += row_h + 8;
                continue;
            }
            let is_active = active == Some(*engine);
            let hit_row = SettingsHit::Engine(index);
            let selected = is_active;
            self.fill_box(
                x,
                y,
                w,
                row_h,
                10.,
                if selected { ROW_SELECTED } else { ROW },
            );
            if !selected && self.hover == Some(hit_row) {
                self.fill_box(x, y, w, row_h, 10., ROW_HOVER);
            }
            if selected {
                self.fill_box(x, y, 4, row_h, 2., ACCENT);
            }
            // Checkbox
            let (mark, color) = if present {
                ("✓", OK)
            } else if downloading {
                ("…", WARN)
            } else {
                (" ", WARN)
            };
            self.fill_box(x + 16, y + 18, 24, 24, 12., Color::rgba(244, 241, 234, 22));
            self.outline_box(x + 16, y + 18, 24, 24, 12., BORDER);
            if mark != " " {
                self.text(
                    x + 16,
                    y + 21,
                    24,
                    20,
                    mark,
                    color,
                    14.,
                    Weight::BOLD,
                    Align::Center,
                );
            }
            self.text(
                x + 52,
                y + 10,
                w - 52 - 140,
                22,
                name,
                INK,
                14.5,
                Weight::SEMIBOLD,
                Align::Left,
            );
            self.text(
                x + 52,
                y + 34,
                w - 52 - 140,
                20,
                desc,
                MUTED,
                12.,
                Weight::NORMAL,
                Align::Left,
            );
            // Downloaded state text (with tick)
            let state = if present {
                window.text(K::SettingsDownloaded)
            } else if downloading {
                window.text(K::SettingsDownloading)
            } else {
                window.text(K::SettingsNotDownloaded)
            };
            let sw = self.text_width(state, 12.5);
            let state_x = x + w - 12 - sw;
            self.text(
                state_x,
                y + 8,
                sw + 4,
                18,
                state,
                if present { OK } else { WARN },
                12.5,
                Weight::SEMIBOLD,
                Align::Right,
            );
            // Download button when missing.
            if !present {
                let label = if downloading {
                    window.text(K::SettingsDownloading)
                } else {
                    window.text(K::SettingsDownload)
                };
                let bw = self.text_width(label, 13.) + 28;
                let bx = x + w - 12 - bw;
                let hit = SettingsHit::DownloadEngine(index);
                let hovered = self.hover == Some(hit);
                self.fill_box(
                    bx,
                    y + 36,
                    bw,
                    30,
                    10.,
                    if hovered { ROW_HOVER } else { ROW },
                );
                self.outline_box(bx, y + 36, bw, 30, 10., BORDER);
                self.text(
                    bx,
                    y + 41,
                    bw,
                    20,
                    label,
                    INK,
                    13.,
                    Weight::SEMIBOLD,
                    Align::Center,
                );
                self.add_hit(bx, y + 36, bw, 30, hit, label);
            }
            self.add_hit(x, y, w, row_h, hit_row, name);
            y += row_h + 8;
        }
        y += 6;
        // Cloud speech section
        let cloud = window.text(K::SettingsCloudSpeech);
        self.text(x, y, w, 22, cloud, INK, 15., Weight::SEMIBOLD, Align::Left);
        y += 30;
        let rows: [(K, SettingsHit, String); 3] = [
            (
                K::SettingsCloudEndpoint,
                SettingsHit::CloudEndpoint,
                window.cloud_endpoint(),
            ),
            (
                K::SettingsCloudModel,
                SettingsHit::CloudModel,
                window.cloud_model(),
            ),
            (
                K::SettingsCloudKey,
                SettingsHit::CloudKey,
                if window.cloud_key.is_some() {
                    "********".to_owned()
                } else {
                    String::new()
                },
            ),
        ];
        for (key, hit, value) in rows {
            let editing = window.editor.as_ref().is_some_and(|(k, _)| *k == key);
            let hovered = self.hover == Some(hit);
            let row_h = 52;
            if self.clipped(y, row_h) {
                y += row_h + 8;
                continue;
            }
            self.fill_box(
                x,
                y,
                w,
                row_h,
                10.,
                if editing { ROW_SELECTED } else { ROW },
            );
            if hovered && !editing {
                self.fill_box(x, y, w, row_h, 10., ROW_HOVER);
            }
            if editing {
                self.fill_box(x, y, 4, row_h, 2., ACCENT);
            }
            self.text(
                x + 16,
                y + 5,
                w - 32,
                16,
                window.text(key),
                MUTED,
                11.5,
                Weight::MEDIUM,
                Align::Left,
            );
            let value_empty = value.is_empty();
            let shown = if editing {
                let t = window
                    .editor
                    .as_ref()
                    .map(|(_, e)| e.value().to_owned())
                    .unwrap_or_default();
                if key == K::SettingsCloudKey {
                    "•".repeat(t.chars().count())
                } else {
                    t
                }
            } else if value_empty {
                window.text(K::TuiMissing).to_owned()
            } else {
                value
            };
            self.text(
                x + 16,
                y + 24,
                w - 32,
                22,
                &shown,
                if value_empty && !editing { MUTED } else { INK },
                14.,
                Weight::SEMIBOLD,
                Align::Left,
            );
            self.add_hit(x, y, w, row_h, hit, window.text(key));
            y += row_h + 8;
        }
        // Cloud save button
        let save = window.text(K::TuiSave);
        let sw = self.text_width(save, 14.) + 36;
        let hovered = self.hover == Some(SettingsHit::CloudSave);
        self.fill_box(
            x + w - sw,
            y,
            sw,
            36,
            10.,
            if hovered {
                Color::rgb(230, 92, 54)
            } else {
                ACCENT
            },
        );
        self.text(
            x + w - sw,
            y + 8,
            sw,
            20,
            save,
            Color::rgb(255, 250, 245),
            14.,
            Weight::SEMIBOLD,
            Align::Center,
        );
        self.add_hit(x + w - sw, y, sw, 36, SettingsHit::CloudSave, save);
        y += 50;
        // Voice wake-up: one toggle row and one sensitivity row. The word
        // list stays on the built-in list, so the row shows it instead of an
        // editor; a longer explanation sits below.
        let wake_on = window.cfg.wake.enabled;
        let row_h = 52;
        if !self.clipped(y, row_h) {
            let hit = SettingsHit::WakeEnable;
            let hovered = self.hover == Some(hit);
            self.fill_box(x, y, w, row_h, 10., ROW);
            if hovered {
                self.fill_box(x, y, w, row_h, 10., ROW_HOVER);
            }
            self.text(
                x + 16,
                y + 8,
                w - 200,
                20,
                window.text(K::SettingsWakeEnable),
                INK,
                14.,
                Weight::SEMIBOLD,
                Align::Left,
            );
            let state = if wake_on {
                window.text(K::TuiOn)
            } else {
                window.text(K::TuiOff)
            };
            let sw = self.text_width(state, 13.);
            self.text(
                x + w - 16 - sw,
                y + 8,
                sw + 4,
                20,
                state,
                if wake_on { OK } else { MUTED },
                13.,
                Weight::SEMIBOLD,
                Align::Right,
            );
            self.add_hit(x, y, w, row_h, hit, window.text(K::SettingsWakeEnable));
            y += row_h + 8;
        }
        if !self.clipped(y, row_h) && wake_on {
            let hit = SettingsHit::WakeSensitivity;
            let hovered = self.hover == Some(hit);
            self.fill_box(x, y, w, row_h, 10., ROW);
            if hovered {
                self.fill_box(x, y, w, row_h, 10., ROW_HOVER);
            }
            let (label, color) = match wake_sensitivity_index(window.cfg.wake.threshold) {
                0 => (window.text(K::SettingsWakeSensitivityHigh), OK),
                1 => (window.text(K::SettingsWakeSensitivityStandard), INK),
                _ => (window.text(K::SettingsWakeSensitivityLow), MUTED),
            };
            self.text(
                x + 16,
                y + 8,
                w - 240,
                20,
                window.text(K::SettingsWakeSensitivity),
                INK,
                14.,
                Weight::SEMIBOLD,
                Align::Left,
            );
            let lw = self.text_width(label, 13.);
            self.text(
                x + w - 16 - lw,
                y + 8,
                lw + 4,
                20,
                label,
                color,
                13.,
                Weight::SEMIBOLD,
                Align::Right,
            );
            self.add_hit(x, y, w, row_h, hit, window.text(K::SettingsWakeSensitivity));
            y += row_h + 8;
        }
        if wake_on && !self.clipped(y, 46) {
            let words = window.cfg.wake.words.join(" / ");
            self.text(
                x + 4,
                y,
                w - 8,
                18,
                &words,
                INK,
                13.,
                Weight::SEMIBOLD,
                Align::Left,
            );
            y += 20;
            self.text(
                x + 4,
                y,
                w - 8,
                32,
                window.text(K::SettingsWakeHint),
                MUTED,
                11.5,
                Weight::NORMAL,
                Align::Left,
            );
            y += 36;
        }
        (y + 16 - (body.y as i32 + body.height as i32)).max(0)
    }
    fn permissions(&mut self, window: &SettingsWindow, body: Rect) {
        let x = body.x as i32;
        let w = body.width as i32;
        let mut y = body.y as i32;
        for (index, status) in window.permissions.iter().enumerate() {
            let permission = status.permission;
            let selected = index == window.permission_cursor;
            let hovered = self.hover == Some(SettingsHit::Permission(index));
            let row_h = 74;
            if self.clipped(y, row_h) {
                y += row_h + 8;
                continue;
            }
            self.fill_box(
                x,
                y,
                w,
                row_h,
                10.,
                if selected { ROW_SELECTED } else { ROW },
            );
            if hovered && !selected {
                self.fill_box(x, y, w, row_h, 10., ROW_HOVER);
            }
            if selected {
                self.fill_box(x, y, 4, row_h, 2., ACCENT);
            }
            let (mark, mark_color) = match status.state {
                PermissionState::Granted => ("✓", OK),
                PermissionState::Denied => ("!", WARN),
                PermissionState::Unsupported => ("–", MUTED),
            };
            self.fill_box(x + 16, y + 14, 26, 26, 13., Color::rgba(244, 241, 234, 22));
            self.outline_box(x + 16, y + 14, 26, 26, 13., BORDER);
            self.text(
                x + 16,
                y + 17,
                26,
                22,
                mark,
                mark_color,
                15.,
                Weight::BOLD,
                Align::Center,
            );
            let name = window.text(permission.label_key());
            let state_text = window.text(match status.state {
                PermissionState::Granted => K::SetupPermitGranted,
                PermissionState::Denied => K::SetupPermitMissing,
                PermissionState::Unsupported => K::SetupPermitUnsupported,
            });
            let state_color = match status.state {
                PermissionState::Granted => OK,
                PermissionState::Denied => WARN,
                PermissionState::Unsupported => MUTED,
            };
            let state_w = self.text_width(state_text, 12.5);
            self.text(
                x + 54,
                y + 10,
                w - 54 - state_w - 26,
                22,
                name,
                INK,
                15.,
                Weight::SEMIBOLD,
                Align::Left,
            );
            self.text(
                x + w - 16 - state_w,
                y + 12,
                state_w + 4,
                20,
                state_text,
                state_color,
                12.5,
                Weight::SEMIBOLD,
                Align::Right,
            );
            let reason = window.text(permission.reason_key());
            self.text(
                x + 54,
                y + 36,
                w - 54 - 16,
                20,
                reason,
                MUTED,
                13.,
                Weight::NORMAL,
                Align::Left,
            );
            self.add_hit(x, y, w, row_h, SettingsHit::Permission(index), name);
            y += row_h + 8;
        }
        y += 8;
        // Buttons: Request, Open Settings, Recheck
        let denied = window
            .permissions
            .get(window.permission_cursor)
            .is_some_and(|s| s.state == PermissionState::Denied);
        let mut bx = x;
        let labels: [(K, SettingsHit, bool); 3] = [
            (K::SetupPermitOpen, SettingsHit::RequestPermission, true),
            (K::SetupPermitSettings, SettingsHit::OpenSettings, false),
            (K::SetupPermitRecheck, SettingsHit::Recheck, false),
        ];
        for (key, hit, primary) in labels {
            let label = window.text(key);
            let bw = (self.text_width(label, 14.) + 36).max(96);
            let enabled = hit != SettingsHit::RequestPermission || denied;
            let hovered = self.hover == Some(hit) && enabled;
            let fill = if primary {
                if enabled {
                    if hovered {
                        Color::rgb(230, 92, 54)
                    } else {
                        ACCENT
                    }
                } else {
                    Color::rgb(92, 55, 44)
                }
            } else if hovered {
                ROW_HOVER
            } else {
                ROW
            };
            self.fill_box(bx, y, bw, 38, 10., fill);
            if !primary {
                self.outline_box(bx, y, bw, 38, 10., BORDER);
            }
            self.text(
                bx,
                y + 9,
                bw,
                22,
                label,
                if primary && enabled {
                    Color::rgb(255, 250, 245)
                } else {
                    INK
                },
                14.,
                Weight::SEMIBOLD,
                Align::Center,
            );
            if enabled {
                self.add_hit(bx, y, bw, 38, hit, label);
            }
            bx += bw + 10;
        }
    }
}

impl SettingsWindow {
    /// Request a permission outcome recorded by the host after the OS prompt.
    pub fn permission_requested(&mut self, outcome: RequestOutcome) {
        self.refresh_permissions();
        self.notice = Some(match outcome {
            RequestOutcome::Granted => self.text(K::SetupPermitDone).to_owned(),
            RequestOutcome::Pending => self.text(K::SetupPermitRequested).to_owned(),
            RequestOutcome::Unsupported => self.text(K::SetupPermitUnsupported).to_owned(),
        });
    }
}

/// Title of the settings window, localized for the given locale.
pub fn window_title(locale: crate::i18n::Locale) -> String {
    crate::i18n::I18nCatalog::new(locale)
        .text(K::SettingsTitle)
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, std::path::PathBuf, SettingsWindow) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workdive.toml");
        std::fs::write(
            &path,
            "version = 1\n\n[providers.local-stt]\nkind = \"openai-transcribe\"\nendpoint = \"http://127.0.0.1:18190/v1\"\nmodel = \"sensevoice\"\n\n[routing]\nspeech = \"local-stt\"\n",
        )
        .unwrap();
        let mut w = SettingsWindow::new(dir.path(), &path);
        w.set_size(WIDTH, HEIGHT);
        w.set_locale(crate::i18n::Locale::En);
        (dir, path, w)
    }

    fn rect_of(window: &mut SettingsWindow, hit: SettingsHit) -> Rect {
        window.render(1.);
        window
            .last
            .iter()
            .find(|(_, h)| *h == hit)
            .unwrap_or_else(|| {
                panic!(
                    "missing hit {hit:?}; have {:?}",
                    window.last.iter().map(|(_, h)| h).collect::<Vec<_>>()
                )
            })
            .0
    }

    fn click(window: &mut SettingsWindow, hit: SettingsHit) -> SettingsEvent {
        let r = rect_of(window, hit);
        window.click(r.x + r.width as i32 / 2, r.y + r.height as i32 / 2)
    }

    fn fill(window: &mut SettingsWindow, field: SettingsHit, key: K, value: &str) {
        let _ = key;
        click(window, field);
        window.key(KeyCode::End);
        for _ in 0..64 {
            window.key(KeyCode::Backspace);
        }
        for ch in value.chars() {
            window.key(KeyCode::Char(ch));
        }
        window.key(KeyCode::Enter);
    }

    #[test]
    fn navigation_switches_sections_and_close_quits() {
        let (_dir, _path, mut w) = fixture();
        assert_eq!(w.section, Section::Models);
        assert_eq!(
            click(&mut w, SettingsHit::Section(Section::Speech)),
            SettingsEvent::None
        );
        assert_eq!(w.section, Section::Speech);
        assert_eq!(
            click(&mut w, SettingsHit::Section(Section::Permissions)),
            SettingsEvent::None
        );
        assert_eq!(w.section, Section::Permissions);
        assert_eq!(w.permissions.len(), 3);
        assert_eq!(click(&mut w, SettingsHit::Close), SettingsEvent::Close);
    }

    #[test]
    fn adding_a_custom_model_persists_provider_and_key_to_private_store() {
        let (dir, path, mut w) = fixture();
        assert_eq!(click(&mut w, SettingsHit::AddModel), SettingsEvent::None);
        fill(
            &mut w,
            SettingsHit::FormField(K::ModelsName),
            K::ModelsName,
            "my-custom",
        );
        fill(
            &mut w,
            SettingsHit::FormField(K::ModelsEndpoint),
            K::ModelsEndpoint,
            "https://api.example.com/v1",
        );
        fill(
            &mut w,
            SettingsHit::FormField(K::ModelsModelId),
            K::ModelsModelId,
            "my-model-1",
        );
        fill(
            &mut w,
            SettingsHit::FormField(K::ModelsApiKey),
            K::ModelsApiKey,
            "sk-secret-value",
        );
        assert_eq!(
            click(&mut w, SettingsHit::FormSave),
            SettingsEvent::None,
            "notice={:?}",
            w.notice
        );
        let saved = AppConfig::from_file(&path).unwrap();
        let p = &saved.providers["my-custom"];
        assert_eq!(p.kind, "openai-compat");
        assert_eq!(p.endpoint.as_deref(), Some("https://api.example.com/v1"));
        assert_eq!(p.model.as_deref(), Some("my-model-1"));
        let reference = p.credential_name.clone().expect("credential reference");
        let store = EnvFileStore::new(dir.path().join("env"));
        assert_eq!(
            store.lookup(&reference).unwrap().unwrap().expose(),
            "sk-secret-value"
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("sk-secret-value"));
        assert!(!text.contains("api_key"));
        assert_eq!(saved.routing.brain.provider(), "my-custom");
    }

    #[test]
    fn editing_and_deleting_a_provider_updates_the_list() {
        let (_dir, path, mut w) = fixture();
        assert_eq!(click(&mut w, SettingsHit::AddModel), SettingsEvent::None);
        let r = rect_of(&mut w, SettingsHit::FormSave);
        // Cancel the form via the Back button (which is wired as Model(0))
        click(&mut w, SettingsHit::Model(0));
        assert!(matches!(w.form, Form::None), "form cancels back to list");
        let _ = r;
        // Edit the seeded provider and rename it.
        let idx = w
            .providers
            .iter()
            .position(|(n, _)| n == "local-stt")
            .unwrap();
        click(&mut w, SettingsHit::Model(idx));
        assert_eq!(click(&mut w, SettingsHit::EditModel), SettingsEvent::None);
        click(&mut w, SettingsHit::FormField(K::ModelsName));
        w.key(KeyCode::End);
        for ch in "-2".chars() {
            w.key(KeyCode::Char(ch));
        }
        w.key(KeyCode::Enter);
        click(&mut w, SettingsHit::FormSave);
        let saved = AppConfig::from_file(&path).unwrap();
        assert!(
            saved.providers.contains_key("local-stt-2"),
            "providers={:?}",
            saved.providers.keys().collect::<Vec<_>>()
        );
        assert!(!saved.providers.contains_key("local-stt"));
    }

    #[test]
    fn permissions_show_tick_state_and_buttons_emit_events() {
        let (_dir, _path, mut w) = fixture();
        w.set_section(Section::Permissions);
        w.set_permissions(vec![
            PermissionStatus {
                permission: SystemPermission::ScreenCapture,
                state: PermissionState::Granted,
            },
            PermissionStatus {
                permission: SystemPermission::InputInjection,
                state: PermissionState::Denied,
            },
            PermissionStatus {
                permission: SystemPermission::InputMonitoring,
                state: PermissionState::Denied,
            },
        ]);
        w.permission_cursor = 1;
        assert_eq!(
            click(&mut w, SettingsHit::RequestPermission),
            SettingsEvent::RequestPermission(SystemPermission::InputInjection)
        );
        assert_eq!(
            click(&mut w, SettingsHit::OpenSettings),
            SettingsEvent::OpenSettings(SystemPermission::InputInjection)
        );
        w.permission_requested(RequestOutcome::Granted);
        assert_eq!(w.notice.as_deref(), Some("Permissions ready"));
    }

    #[test]
    fn speech_section_lists_engines_with_downloaded_state_and_local_checkboxes() {
        let (_dir, path, mut w) = fixture();
        w.set_section(Section::Speech);
        w.render(1.);
        match &w.cfg.providers["local-stt"].model.as_deref() {
            Some("sensevoice") => assert_eq!(w.active_engine(), Some(Engine::SenseVoice)),
            _ => assert_eq!(w.active_engine(), Some(Engine::Whisper)),
        }
        // Switching the active engine through the Engine row persists it.
        click(&mut w, SettingsHit::Engine(0));
        let saved = AppConfig::from_file(&path).unwrap();
        assert_eq!(
            saved.providers["local-stt"].model.as_deref(),
            Some("whisper-1")
        );
        assert_eq!(
            saved.providers["local-stt"].endpoint.as_deref(),
            Some("http://127.0.0.1:18180/v1")
        );
        click(&mut w, SettingsHit::Engine(1));
        let saved = AppConfig::from_file(&path).unwrap();
        assert_eq!(
            saved.providers["local-stt"].model.as_deref(),
            Some("sensevoice")
        );
        assert_eq!(saved.routing.speech.provider(), "local-stt");
    }

    #[test]
    fn cloud_speech_configuration_saves_endpoint_model_and_private_key() {
        let (_dir, path, mut w) = fixture();
        w.set_section(Section::Speech);
        // Type into endpoint and model, then save.
        click(&mut w, SettingsHit::CloudEndpoint);
        w.key(KeyCode::End);
        for _ in 0..40 {
            w.key(KeyCode::Backspace);
        }
        for ch in "https://speech.example.com/v1".chars() {
            w.key(KeyCode::Char(ch));
        }
        w.key(KeyCode::Enter);
        click(&mut w, SettingsHit::CloudModel);
        w.key(KeyCode::End);
        for _ in 0..40 {
            w.key(KeyCode::Backspace);
        }
        for ch in "whisper-large-v3".chars() {
            w.key(KeyCode::Char(ch));
        }
        w.key(KeyCode::Enter);
        click(&mut w, SettingsHit::CloudKey);
        for ch in "sk-cloud".chars() {
            w.key(KeyCode::Char(ch));
        }
        w.key(KeyCode::Enter);
        assert_eq!(
            click(&mut w, SettingsHit::CloudSave),
            SettingsEvent::None,
            "notice={:?}",
            w.notice
        );
        let saved = AppConfig::from_file(&path).unwrap();
        let p = &saved.providers["cloud-speech"];
        assert_eq!(p.endpoint.as_deref(), Some("https://speech.example.com/v1"));
        assert_eq!(p.model.as_deref(), Some("whisper-large-v3"));
        assert_eq!(saved.routing.speech.provider(), "cloud-speech");
        let reference = p.credential_name.clone().expect("credential");
        let store = EnvFileStore::new(w.root_env());
        assert_eq!(
            store.lookup(&reference).unwrap().unwrap().expose(),
            "sk-cloud"
        );
        assert!(!std::fs::read_to_string(&path).unwrap().contains("sk-cloud"));
    }

    #[test]
    fn cloud_speech_without_any_key_is_refused_so_the_route_never_fails_at_start() {
        let (_dir, path, mut w) = fixture();
        w.set_section(Section::Speech);
        // Endpoint left at its default OpenAI host, no key typed.
        assert_eq!(click(&mut w, SettingsHit::CloudSave), SettingsEvent::None);
        assert_eq!(
            w.notice.as_deref(),
            Some("Enter an API key first: this cloud speech endpoint needs one.")
        );
        let saved = AppConfig::from_file(&path).unwrap();
        assert!(!saved.providers.contains_key("cloud-speech"));
        assert_eq!(saved.routing.speech.provider(), "local-stt");
        // A local (loopback) endpoint is keyless and still saves.
        w.cloud = SpeechCloud::Done {
            endpoint: "http://127.0.0.1:18190/v1".into(),
            model: "sensevoice".into(),
        };
        assert_eq!(click(&mut w, SettingsHit::CloudSave), SettingsEvent::None);
        assert_eq!(w.notice.as_deref(), Some("Settings saved."));
        let saved = AppConfig::from_file(&path).unwrap();
        assert_eq!(saved.routing.speech.provider(), "cloud-speech");
    }

    #[test]
    fn pasted_key_twice_collapses_to_one_key() {
        let key = "sk-abc123-DEF456-ghi789";
        assert_eq!(single_key(key), key);
        assert_eq!(single_key(&format!("{key} {key}")), key);
        assert_eq!(single_key(&format!("{key}\n{key}")), key);
        assert_eq!(single_key(&format!("  {key}\n")), key);
        assert_eq!(single_key("   "), "");
        // Different pieces are not silently merged; the store rejects them.
        assert_eq!(single_key("first second"), "first second");
        assert_eq!(single_key(&format!("{key} other")), format!("{key} other"));
    }

    #[test]
    fn clicking_another_field_or_save_commits_what_was_typed() {
        let (dir, path, mut w) = fixture();
        click(&mut w, SettingsHit::AddModel);
        // Type each value and move on by clicking the next field (no Enter).
        click(&mut w, SettingsHit::FormField(K::ModelsName));
        for _ in 0..8 {
            w.key(KeyCode::Backspace);
        }
        for ch in "typed-provider".chars() {
            w.key(KeyCode::Char(ch));
        }
        w.render(1.);
        click(&mut w, SettingsHit::FormField(K::ModelsEndpoint));
        for ch in "https://api.example.com/v1".chars() {
            w.key(KeyCode::Char(ch));
        }
        w.render(1.);
        click(&mut w, SettingsHit::FormField(K::ModelsModelId));
        for ch in "typed-model".chars() {
            w.key(KeyCode::Char(ch));
        }
        w.render(1.);
        click(&mut w, SettingsHit::FormField(K::ModelsApiKey));
        for ch in "sk-typed-key".chars() {
            w.key(KeyCode::Char(ch));
        }
        // Save straight from the open key field: everything typed is kept.
        w.render(1.);
        click(&mut w, SettingsHit::FormSave);
        let saved = AppConfig::from_file(&path).unwrap();
        let p = &saved.providers["typed-provider"];
        assert_eq!(p.endpoint.as_deref(), Some("https://api.example.com/v1"));
        assert_eq!(p.model.as_deref(), Some("typed-model"));
        let reference = p.credential_name.clone().expect("credential");
        let store = EnvFileStore::new(dir.path().join("env"));
        assert_eq!(
            store.lookup(&reference).unwrap().unwrap().expose(),
            "sk-typed-key"
        );
    }

    #[test]
    fn pasted_multiline_values_land_in_the_field_as_one_line() {
        let (_dir, _path, mut w) = fixture();
        click(&mut w, SettingsHit::AddModel);
        click(&mut w, SettingsHit::FormField(K::ModelsModelId));
        assert!(w.paste("my-model\r\n"));
        assert_eq!(w.editor_text(), Some("my-model"));
        w.render(1.);
        click(&mut w, SettingsHit::FormField(K::ModelsApiKey));
        assert!(w.paste("sk-pasted-key\n"));
        assert_eq!(w.editor_text(), Some("sk-pasted-key"));
        // A key pasted twice on two lines collapses to one copy while typing.
        assert!(w.paste("sk-pasted-key\nsk-pasted-key\n"));
        assert_eq!(w.editor_text(), Some("sk-pasted-key"));
        // Pasting another key replaces the field content.
        assert!(w.paste("other-token\n"));
        assert_eq!(w.editor_text(), Some("other-token"));
        // Two different keys on separate lines are kept whole so commit can
        // refuse them with a message instead of silently picking one.
        assert!(w.paste("key-one\nkey-two"));
        assert_eq!(w.editor_text(), Some("key-one key-two"));
    }

    #[test]
    fn invalid_key_keeps_the_editor_open_and_save_waits() {
        let (_dir, path, mut w) = fixture();
        click(&mut w, SettingsHit::AddModel);
        click(&mut w, SettingsHit::FormField(K::ModelsName));
        for _ in 0..8 {
            w.key(KeyCode::Backspace);
        }
        for ch in "kept".chars() {
            w.key(KeyCode::Char(ch));
        }
        click(&mut w, SettingsHit::FormField(K::ModelsApiKey));
        // Two different whitespace-separated tokens are not a valid key.
        w.paste("first second");
        click(&mut w, SettingsHit::FormSave);
        assert!(w.editing(), "the rejected key stays in the editor");
        assert_eq!(w.editor_text(), Some("first second"));
        assert!(w.notice.is_some());
        // Nothing was written while the key is invalid.
        let saved = AppConfig::from_file(&path).unwrap();
        assert!(
            !saved.providers.contains_key("kept"),
            "{:?}",
            saved.providers.keys().collect::<Vec<_>>()
        );
    }

    #[test]
    fn copy_only_returns_non_secret_field_text() {
        let (_dir, _path, mut w) = fixture();
        click(&mut w, SettingsHit::AddModel);
        assert_eq!(w.copy_text(), None);
        click(&mut w, SettingsHit::FormField(K::ModelsEndpoint));
        for ch in "https://x.example".chars() {
            w.key(KeyCode::Char(ch));
        }
        assert_eq!(w.copy_text(), Some("https://x.example"));
        click(&mut w, SettingsHit::FormField(K::ModelsApiKey));
        for ch in "sk-secret".chars() {
            w.key(KeyCode::Char(ch));
        }
        assert_eq!(w.copy_text(), None, "the key field is never copied out");
    }

    #[test]
    fn leaving_a_field_with_the_keyboard_starts_editing_the_next_one() {
        let (_dir, _path, mut w) = fixture();
        click(&mut w, SettingsHit::AddModel);
        click(&mut w, SettingsHit::FormField(K::ModelsName));
        for ch in "next-field".chars() {
            w.key(KeyCode::Char(ch));
        }
        // Tab commits the name and opens the endpoint field.
        w.key(KeyCode::Tab);
        assert_eq!(
            w.editor.as_ref().map(|(k, _)| *k),
            Some(K::ModelsEndpoint),
            "Tab moves to the next field"
        );
        for ch in "https://next.example".chars() {
            w.key(KeyCode::Char(ch));
        }
        w.key(KeyCode::Tab);
        assert_eq!(w.editor.as_ref().map(|(k, _)| *k), Some(K::ModelsModelId));
    }

    #[test]
    fn wake_toggle_persists_the_wake_section_and_sets_a_default_word() {
        let (_dir, path, mut w) = fixture();
        w.set_section(Section::Speech);
        // Nothing armed yet: the wake rows are hidden until the switch is on.
        assert!(!w.cfg.wake.enabled);
        click(&mut w, SettingsHit::WakeEnable);
        let saved = AppConfig::from_file(&path).unwrap();
        assert!(saved.wake.enabled);
        assert_eq!(saved.wake.words, ["你好小迪"]);
        assert_eq!(saved.wake.engine, crate::config::WakeEngine::Kws);
        assert_eq!(saved.wake.mode, crate::config::WakeMode::WakeThenCommand);
        // Legacy switch is cleared so the new section owns the behaviour.
        assert!(!saved.control.wake_enabled);
        // The wake rows sit below the engines and the cloud speech form, so
        // scroll them into view before the sensitivity row can be clicked.
        w.scroll_by(600);
        // The sensitivity row cycles standard -> high -> low -> standard.
        click(&mut w, SettingsHit::WakeSensitivity);
        let saved = AppConfig::from_file(&path).unwrap();
        assert!((saved.wake.threshold - 0.18).abs() < 1e-6);
        assert_eq!(wake_sensitivity_index(saved.wake.threshold), 0);
        click(&mut w, SettingsHit::WakeSensitivity);
        assert!((AppConfig::from_file(&path).unwrap().wake.threshold - 0.35).abs() < 1e-6);
        click(&mut w, SettingsHit::WakeSensitivity);
        assert!((AppConfig::from_file(&path).unwrap().wake.threshold - 0.25).abs() < 1e-6);
        // Turning it off keeps the configured words for the next time.
        click(&mut w, SettingsHit::WakeEnable);
        let saved = AppConfig::from_file(&path).unwrap();
        assert!(!saved.wake.enabled);
        assert_eq!(saved.wake.words, ["你好小迪"]);
    }

    #[test]
    fn invalid_wake_word_is_refused_by_the_config_boundary() {
        let mut cfg = AppConfig::builtin_default();
        cfg.wake.enabled = true;
        cfg.wake.words = vec!["你好世界".into()];
        assert!(cfg.validate().is_err());
        cfg.wake.words = vec!["你好小迪".into()];
        assert!(cfg.validate().is_ok());
        // A very short word is refused: it false-triggers too easily.
        cfg.wake.words = vec!["好".into()];
        assert!(cfg.validate().is_err());
        // A mode switch back to same-utterance keeps the legacy prefix rule.
        cfg.wake.mode = crate::config::WakeMode::SameUtterance;
        assert!(!cfg.wake_effective().gated_then_command());
        assert!(cfg.wake_effective().needs_prefix());
        cfg.wake.mode = crate::config::WakeMode::WakeThenCommand;
        assert!(cfg.wake_effective().gated_then_command());
        assert!(!cfg.wake_effective().needs_prefix());
    }

    #[test]
    fn footer_shows_the_build_version_in_every_locale() {
        let version = env!("CARGO_PKG_VERSION");
        for locale in crate::i18n::Locale::ALL {
            let (_dir, _path, mut w) = fixture();
            w.set_locale(locale);
            let expected = w.version_text();
            assert!(expected.contains(version), "{locale:?}: {expected:?}");
            let screen = w.render(1.);
            assert!(
                screen.labels.iter().any(|l| l == &expected),
                "{locale:?}: version label missing from {screen:?}",
                screen = screen.labels
            );
        }
    }

    #[test]
    fn every_section_renders_in_every_locale_and_at_retina_scale() {
        for locale in crate::i18n::Locale::ALL {
            for scale in [1., 2.] {
                let (_dir, _path, mut w) = fixture();
                w.set_locale(locale);
                for section in Section::ALL {
                    w.set_section(section);
                    let screen = w.render(scale);
                    assert!(screen.pixels.width() >= WIDTH as u32);
                    assert!(!screen.hits.is_empty(), "{locale:?} {section:?}");
                }
            }
        }
    }
}
