//! Versioned provider settings. Runtime v0.3 routing remains in `models`.

use crate::{
    control::{ActionPacing, ControlConfig, ControlValidation, ExecutionMode},
    desktop::Rect,
    models::{ModelError, ProfileConfig, RoutingConfig},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

pub mod credentials;
pub mod legacy;
pub mod memory;
pub mod migrate;
pub mod persist;

pub use credentials::{CredentialsStore, EnvFileStore, SecretSource, SecretValue};
pub use memory::{
    EpochSnapshot, MemoryConfig, MemoryProfileId, MemoryRevision, MemorySnapshot, MemoryStore,
};

pub fn default_config_dir() -> Option<PathBuf> {
    std::env::home_dir().map(|home| home.join(".config").join("workdive"))
}

/// Built-in model used when no configuration exists yet: DeepSeek's official
/// API with `deepseek-chat`. No key is embedded; the provider only references
/// `DEEPSEEK_API_KEY` (environment or `~/.config/workdive/env`).
pub const DEFAULT_PROVIDER: &str = "deepseek";
pub const DEFAULT_MODEL_ENDPOINT: &str = "https://api.deepseek.com";
pub const DEFAULT_MODEL_ID: &str = "deepseek-chat";
pub const DEFAULT_API_KEY_ENV: &str = "DEEPSEEK_API_KEY";

// These names are single directory entries on every supported platform.
macro_rules! local_id {
    ($name:ident) => {
        #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String")]
        pub struct $name(String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self("default".into())
            }
        }

        impl TryFrom<String> for $name {
            type Error = &'static str;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                if !(1..=48).contains(&value.len())
                    || !value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                    || $crate::config::looks_secret(&value)
                {
                    return Err(concat!("Invalid ", stringify!($name)));
                }
                Ok(Self(value))
            }
        }

        impl std::str::FromStr for $name {
            type Err = &'static str;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                Self::try_from(value.to_owned())
            }
        }
    };
}
use local_id;

local_id!(SkinId);

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppConfig {
    pub version: Option<u32>,
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderConfig>,
    pub routing: RoleRoutes,
    #[serde(default)]
    pub control: ControlSettings,
    #[serde(default)]
    pub wake: WakeSettings,
    #[serde(default)]
    pub ui: UiSettings,
    #[serde(default)]
    pub memory: MemoryConfig,
    #[serde(default)]
    pub recording: RecordingSettings,
    #[serde(default)]
    pub watch: WatchConfig,
    #[serde(default)]
    pub policy: PolicySettings,
    #[serde(default)]
    pub privacy: PrivacySettings,
    #[serde(default)]
    pub uplinks: BTreeMap<String, UplinkConfig>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: Some(1),
            providers: BTreeMap::new(),
            routing: RoleRoutes::default(),
            control: ControlSettings::default(),
            wake: WakeSettings::default(),
            ui: UiSettings::default(),
            memory: MemoryConfig::default(),
            recording: RecordingSettings::default(),
            watch: WatchConfig::default(),
            policy: PolicySettings::default(),
            privacy: PrivacySettings::default(),
            uplinks: BTreeMap::new(),
        }
    }
}

impl AppConfig {
    /// The configuration a fresh install starts from: the DeepSeek official
    /// API provider (`deepseek-chat` at `https://api.deepseek.com`) bound as
    /// the brain, with an empty key that is read from `DEEPSEEK_API_KEY`.
    /// Every other role keeps its zero-model built-in.
    pub fn builtin_default() -> Self {
        let mut providers = BTreeMap::new();
        providers.insert(
            DEFAULT_PROVIDER.to_owned(),
            ProviderConfig {
                kind: "deepseek-chat".into(),
                endpoint: Some(DEFAULT_MODEL_ENDPOINT.into()),
                model: Some(DEFAULT_MODEL_ID.into()),
                api_key_env: Some(DEFAULT_API_KEY_ENV.into()),
                ..Default::default()
            },
        );
        let mut routing = RoleRoutes::default();
        routing.brain = RoleRoute::Named(DEFAULT_PROVIDER.into());
        Self {
            version: Some(1),
            providers,
            routing,
            control: ControlSettings::default(),
            wake: WakeSettings::default(),
            ui: UiSettings::default(),
            memory: MemoryConfig::default(),
            recording: RecordingSettings::default(),
            watch: WatchConfig::default(),
            policy: PolicySettings::default(),
            privacy: PrivacySettings::default(),
            uplinks: BTreeMap::new(),
        }
    }
}

/// Names a public effect class, so policy lists describe what an action does
/// rather than which JSON field carried it.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ActionClass {
    Move,
    #[default]
    Click,
    Drag,
    Scroll,
    Key,
    Text,
    FocusWindow,
    LaunchApp,
    OpenUrl,
    ClipboardPaste,
    Annotate,
}

impl ActionClass {
    /// Every class a list may name. `read_only` is internal and never allowed.
    pub const ALL: [ActionClass; 11] = [
        Self::Move,
        Self::Click,
        Self::Drag,
        Self::Scroll,
        Self::Key,
        Self::Text,
        Self::FocusWindow,
        Self::LaunchApp,
        Self::OpenUrl,
        Self::ClipboardPaste,
        Self::Annotate,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Move => "move",
            Self::Click => "click",
            Self::Drag => "drag",
            Self::Scroll => "scroll",
            Self::Key => "key",
            Self::Text => "text",
            Self::FocusWindow => "focus_window",
            Self::LaunchApp => "launch_app",
            Self::OpenUrl => "open_url",
            Self::ClipboardPaste => "clipboard_paste",
            Self::Annotate => "annotate",
        }
    }
}

/// How much local confirmation Standard execution asks for. Execution mode
/// still bounds what may happen; this only picks which prompts appear.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewPolicy {
    #[default]
    Standard,
    Reduced,
    Unattended,
}

impl ReviewPolicy {
    /// The launch-flag spelling: standard, reduced or unattended.
    pub fn from_flag(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "standard" => Some(Self::Standard),
            "reduced" => Some(Self::Reduced),
            "unattended" => Some(Self::Unattended),
            _ => None,
        }
    }
}

/// Strictness for text entry when macOS cannot positively identify the field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnknownTextFocus {
    #[default]
    Block,
    Confirm,
}

fn default_denied_apps() -> Vec<String> {
    Vec::new()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PolicySettings {
    /// Block matching app targets even when also allowed.
    pub denied_apps: Vec<String>,
    /// Refuse these effects before review.
    pub denied_actions: Vec<ActionClass>,
    /// Require local confirmation for these effects under every policy.
    pub review_actions: Vec<ActionClass>,
}

impl Default for PolicySettings {
    fn default() -> Self {
        Self {
            denied_apps: default_denied_apps(),
            denied_actions: Vec::new(),
            review_actions: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PrivacySettings {
    /// Withhold observations that show one of these apps.
    pub excluded_apps: Vec<String>,
}

impl Default for PrivacySettings {
    fn default() -> Self {
        Self {
            excluded_apps: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QwenRegion {
    #[default]
    Beijing,
    Singapore,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    pub region: Option<QwenRegion>,
    pub workspace_id: Option<String>,
    pub endpoint: Option<String>,
    pub model: Option<String>,
    pub api_key_env: Option<String>,
    pub credential_name: Option<String>,
    pub thinking: Option<bool>,
    pub reasoning_effort: Option<String>,
    pub vision_max_edge: Option<u32>,
    pub vision_detail: Option<String>,
    /// Style and vocabulary hint for speech transcription (whisper `prompt`).
    /// A simplified-Chinese hint plus the operator's own nouns removes most
    /// traditional-character drift and domain-word errors.
    pub prompt: Option<String>,
    pub cache: Option<ProviderCacheConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderCacheConfig {
    pub prompt_cache_key: Option<String>,
    pub anthropic_breakpoint: Option<bool>,
    pub gemini_prefix: Option<bool>,
    pub cache_prompt: Option<bool>,
    pub id_slot: Option<i32>,
    pub keep_alive: Option<String>,
}

/// A shared provider can serve different models for different roles.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum RoleRoute {
    Named(String),
    WithModel { provider: String, model: String },
}

impl From<&str> for RoleRoute {
    fn from(name: &str) -> Self {
        Self::Named(name.into())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RoleRoutes {
    pub speech: RoleRoute,
    pub brain: RoleRoute,
    pub decide: RoleRoute,
    pub motor: RoleRoute,
    pub verify: RoleRoute,
}

impl Default for RoleRoutes {
    fn default() -> Self {
        Self {
            speech: "disabled".into(),
            brain: "disabled".into(),
            decide: "local".into(),
            motor: "direct".into(),
            verify: "os".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeechVad {
    /// Silero VAD bundled with the binary; falls back to the energy gate when
    /// the model cannot be loaded on this host.
    #[default]
    Silero,
    /// The original adaptive RMS gate, useful for telemetry or comparisons.
    Energy,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ControlSettings {
    pub execution_mode: ExecutionMode,
    pub pacing: ActionPacing,
    pub wake_enabled: bool,
    pub wake_words: Vec<String>,
    pub early_asr_ms: u64,
    pub min_silence_ms: u64,
    pub min_speech_ms: u64,
    pub max_session_micro_usd: Option<u64>,
    /// Cross-session spend cap for the current UTC day (seeded from the ledger).
    pub max_daily_micro_usd: Option<u64>,
    /// Lifetime spend cap across all sessions (seeded from the ledger).
    pub max_total_micro_usd: Option<u64>,
    pub model_timeout_secs: Option<u64>,
    pub monitor_id: Option<String>,
    pub verify_roi: Option<Rect>,
    pub action_block_enabled: bool,
    pub x11_repeat_key_gap_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speech_eot: Option<SpeechEotConfig>,
    /// Acoustic voice detector gating live microphone capture.
    pub speech_vad: SpeechVad,
    /// Whether moving the mouse or typing pauses a running turn. On by
    /// default: the pointer belongs to the operator, so an intentional grab
    /// must stop automation immediately (matching the borrowed-pointer design
    /// of SayHand). A single jitter inside `deadband_px` is ignored, and
    /// Resume returns to the paused turn. Double Escape and the HUD Stop
    /// button always interrupt.
    pub takeover_pauses: bool,
    /// Before a pointer action, capture the target area again and refuse the
    /// action when it changed since the screenshot the model looked at.
    pub verify_before_click: bool,
    /// Which built-in prompts Standard execution asks for. A stricter
    /// execution mode always wins.
    pub review_policy: ReviewPolicy,
    /// What macOS text entry does when it cannot positively identify the
    /// focused field: refuse, or allow a local review for that narrow case.
    pub unknown_text_focus: UnknownTextFocus,
    /// How long the local Confirm card waits for the operator before the
    /// action is cancelled. A longer card (multi-line text) needs reading
    /// time; 30 s by default.
    pub review_timeout_secs: u64,
    /// Pacing for the 2nd and later desktop actions of one instruction. `null`
    /// keeps the configured `pacing` for every step. A continuous multi-step
    /// task can use `standard` or `fast` after its first, cautious click.
    pub burst_pacing: Option<ActionPacing>,
    /// How long a frame already in hand may be reused as the risk evidence of
    /// one admission decision. `0` re-captures for every risk check.
    pub risk_frame_max_age_ms: u64,
    /// Phrases matched locally before any model is called. `core` keeps the
    /// original scroll/zoom/press/type/browser set, `extended` adds opening an
    /// app by name and site searches, `off` sends every phrase to the model.
    pub instant_commands: InstantCommands,
    /// Background frame sampling that wakes post-action and
    /// `wait on screen` waits as soon as the picture changes. `auto` runs it
    /// only while a session is active; `off` keeps the original polling.
    pub frame_stream: FrameStream,
    /// Start the addressability check for a stable interim transcript and
    /// reuse its verdict when the final utterance repeats it. Off by default:
    /// every final still asks the decider once, as before.
    pub partial_addressability: bool,
    /// Offer the semantic text waits (`wait_for` / `wait_gone`) to the model.
    pub wait_text: bool,
    /// Attach local screen-text proof predicates after typing and key actions.
    pub local_proof: bool,
    /// Skip the post-action capture on busy-screen noise (input actions never skip).
    pub busy_skip: bool,
    /// Do not re-upload an unchanged frame in the same chat epoch.
    pub frame_dedup: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameStream {
    /// Sample the screen in the background while a session is Running. Now
    /// the default: waits wake on a change signal instead of fixed polling.
    #[default]
    Auto,
    /// The owner captures exactly as before (fixed polling); the sampler is
    /// not started.
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstantCommands {
    Core,
    #[default]
    Extended,
    Off,
}

impl Default for ControlSettings {
    fn default() -> Self {
        Self {
            execution_mode: ExecutionMode::default(),
            pacing: ActionPacing::default(),
            wake_enabled: false,
            wake_words: Vec::new(),
            early_asr_ms: 250,
            min_silence_ms: 600,
            min_speech_ms: 100,
            max_session_micro_usd: None,
            max_daily_micro_usd: None,
            max_total_micro_usd: None,
            model_timeout_secs: None,
            monitor_id: None,
            verify_roi: None,
            action_block_enabled: true,
            x11_repeat_key_gap_ms: None,
            speech_eot: None,
            speech_vad: SpeechVad::default(),
            takeover_pauses: true,
            verify_before_click: true,
            review_policy: ReviewPolicy::default(),
            unknown_text_focus: UnknownTextFocus::default(),
            review_timeout_secs: 30,
            burst_pacing: None,
            risk_frame_max_age_ms: 100,
            instant_commands: InstantCommands::default(),
            frame_stream: FrameStream::default(),
            partial_addressability: false,
            wait_text: true,
            local_proof: true,
            busy_skip: true,
            frame_dedup: true,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SpeechEotConfig {
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold: Option<f32>,
}

/// Acoustic wake-word engine. `kws` runs a small streaming keyword spotter
/// in-process before any recognizer sees the audio; `transcript` is the
/// original behaviour where the recognizer transcribes everything and the
/// wake word is only matched on the text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeEngine {
    #[default]
    Kws,
    Transcript,
}

/// How the wake word relates to the instruction. `wake_then_command` waits
/// for the wake word, opens a short command window, and treats the next
/// utterance as the instruction; `same_utterance` keeps the old rule that the
/// wake word must start the same sentence as the command.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeMode {
    #[default]
    WakeThenCommand,
    SameUtterance,
}

pub const WAKE_WINDOW_MIN_MS: u64 = 2_000;
pub const WAKE_WINDOW_MAX_MS: u64 = 15_000;

/// Voice wake-up settings (`[wake]`). The legacy `[control] wake_enabled` /
/// `wake_words` keys still work and mean `engine = "transcript"` with
/// `mode = "same_utterance"`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WakeSettings {
    pub enabled: bool,
    pub engine: WakeEngine,
    pub mode: WakeMode,
    pub words: Vec<String>,
    pub command_window_ms: u64,
    pub threshold: f32,
    pub score: f32,
}

impl Default for WakeSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            engine: WakeEngine::default(),
            mode: WakeMode::default(),
            words: Vec::new(),
            command_window_ms: 6_000,
            threshold: 0.25,
            score: 1.0,
        }
    }
}

/// What the control layer actually runs, after folding the legacy
/// `[control] wake_*` keys into `[wake]`.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectiveWake {
    pub enabled: bool,
    pub engine: WakeEngine,
    pub mode: WakeMode,
    pub words: Vec<String>,
    pub command_window_ms: u64,
    pub threshold: f32,
    pub score: f32,
}

impl Default for EffectiveWake {
    fn default() -> Self {
        let wake = WakeSettings::default();
        Self {
            enabled: false,
            engine: wake.engine,
            mode: wake.mode,
            words: wake.words,
            command_window_ms: wake.command_window_ms,
            threshold: wake.threshold,
            score: wake.score,
        }
    }
}

impl EffectiveWake {
    /// True when the acoustic gate verifies the wake word, so the transcript
    /// that follows is an instruction even without a leading wake word.
    pub fn gated_then_command(&self) -> bool {
        self.enabled && self.engine == WakeEngine::Kws && self.mode == WakeMode::WakeThenCommand
    }

    /// True when recognised transcripts must start with a wake word.
    pub fn needs_prefix(&self) -> bool {
        self.enabled && !self.gated_then_command()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WatchConfig {
    pub enabled: bool,
    pub interval_ms: u64,
    pub allow_remote: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_calls: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
}

impl Default for WatchConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_ms: 2_000,
            allow_remote: false,
            max_calls: None,
            condition: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HudAnchor {
    TopLeft,
    #[default]
    TopRight,
    MiddleLeft,
    MiddleRight,
    BottomLeft,
    BottomRight,
}

/// Free HUD placement in physical pixels relative to the selected display's
/// work area. Absent when the HUD sits on one of the six dock anchors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HudPosition {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HudStyle {
    Companion,
    #[default]
    Pill,
    TrayOnly,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiSettings {
    pub locale: Option<String>,
    pub hud_scale: Option<f32>,
    pub skin: SkinId,
    pub motion_trail: bool,
    pub hud_anchor: HudAnchor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hud_position: Option<HudPosition>,
    pub hud_style: HudStyle,
    pub onboarding_completed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RecordingSettings {
    pub output_dir: Option<String>,
    pub include_hud: bool,
    pub max_disk_mb: Option<u64>,
}

impl Default for RecordingSettings {
    fn default() -> Self {
        Self {
            output_dir: None,
            include_hud: true,
            max_disk_mb: None,
        }
    }
}

impl RecordingSettings {
    pub fn resolved_dir(&self) -> Option<PathBuf> {
        self.output_dir
            .as_deref()
            .map(PathBuf::from)
            .or_else(|| default_config_dir().map(|dir| dir.join("recordings")))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UplinkKind {
    Acp,
    LocalStream,
    CodexAppServer,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UplinkConfig {
    #[serde(default)]
    pub enabled: bool,
    pub kind: UplinkKind,
    pub executable: String,
    #[serde(default)]
    pub argv: Vec<String>,
}

fn invalid(message: &str) -> ModelError {
    ModelError::Config(message.into())
}

fn looks_secret(value: &str) -> bool {
    value
        .split(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '/' | '='
                        | ':'
                        | '#'
                        | '?'
                        | '&'
                        | '('
                        | ')'
                        | '['
                        | ']'
                        | '{'
                        | '}'
                        | '\''
                        | '"'
                        | ','
                        | ';'
                        | '`'
                )
        })
        .any(|part| {
            let part = part.to_ascii_lowercase();
            part == "bearer"
                || [
                    "sk-",
                    "sk_live_",
                    "sk_test_",
                    "ghp_",
                    "github_pat_",
                    "xoxb-",
                    "aiza",
                    "eyj",
                ]
                .iter()
                .any(|prefix| part.starts_with(prefix))
        })
}

fn reference(name: &str, env: bool) -> Result<(), ModelError> {
    if name.is_empty()
        || looks_secret(name)
        || (env && name.starts_with(|c: char| c.is_ascii_digit()))
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || (!env && matches!(b, b'.' | b'-')))
    {
        return Err(invalid(
            "Expected a credential reference, never a literal secret",
        ));
    }
    Ok(())
}

pub const PROVIDER_KINDS: [&str; 15] = [
    "openai-compat",
    "openai-responses",
    "anthropic",
    "deepseek-chat",
    "gemini-live",
    "gemini-http",
    "qwen-omni-realtime",
    "ollama",
    "sglang-omni",
    "systemone",
    "openai-decisions",
    "openai-transcribe",
    "openai-grounding",
    "vla-msgpack",
    "aggregate",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelEdit {
    Add {
        name: String,
        provider: ProviderConfig,
    },
    Edit {
        original: String,
        name: String,
        provider: ProviderConfig,
    },
    Remove {
        name: String,
    },
    Bind {
        role: String,
        route: RoleRoute,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeStatus {
    Ok,
    AuthRequired,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeStage {
    Endpoint,
    Dns,
    Tcp,
    Tls,
    Http,
    Websocket,
    Timeout,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderProbeResult {
    pub status: ProbeStatus,
    pub latency_ms: Option<u64>,
    pub stage: ProbeStage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
}

pub fn effective_model_id(provider: &ProviderConfig) -> Option<&str> {
    crate::models::Catalog::builtin().effective_model(provider)
}

impl ProviderConfig {
    pub fn supports_role(&self, role: &str) -> bool {
        crate::models::CapabilityRole::from_name(role)
            .is_some_and(|r| crate::models::Catalog::builtin().supports_role(self, r))
    }

    pub fn profile(&self) -> ProfileConfig {
        let adapter = if let Some(proto) = self.protocol.as_deref()
            && let Some(wire) = crate::models::WireProtocol::from_name(proto)
        {
            wire.profile_adapter()
        } else {
            match self.kind.as_str() {
                "openai" | "openai-compatible" | "llama.cpp" | "llama-cpp" | "llamacpp"
                | "vllm" | "vllm-omni" | "sglang" | "seppia" | "strata" => "openai-compat",
                "sglang-omni" => "sglang-omni",
                "deepseek" => "deepseek-chat",
                "gemini" => {
                    if self
                        .endpoint
                        .as_deref()
                        .and_then(|url| url::Url::parse(url).ok())
                        .is_some_and(|url| matches!(url.scheme(), "http" | "https"))
                    {
                        "gemini-http"
                    } else {
                        "gemini-live"
                    }
                }
                "whisper" => "openai-transcribe",
                "dexter" => "vla-msgpack",
                "vlx" | "opencode" | "opencode-systemone" => "systemone",
                kind => kind,
            }
        };
        let engine = crate::models::EnginePresetId::from_kind(self.kind.trim());
        ProfileConfig {
            adapter: adapter.into(),
            model: self.model.clone(),
            cache: self.cache.clone(),
            endpoint: if self.endpoint.is_none() && engine.is_known_local_engine() {
                crate::models::Catalog::builtin()
                    .resolve_protocol(self)
                    .and_then(|protocol| {
                        crate::models::catalog::resolve_endpoint(self, engine, protocol)
                    })
                    .ok()
                    .map(|endpoint| endpoint.0)
            } else if adapter == "qwen-omni-realtime" {
                crate::models::brain::qwen_omni_realtime::endpoint(self)
            } else {
                self.endpoint.clone()
            },
            api_key_env: self.api_key_env.clone(),
            thinking: self.thinking,
            reasoning_effort: self.reasoning_effort.clone(),
            timeout_secs: self.timeout_secs,
            vision_max_edge: self.vision_max_edge,
            prompt: self.prompt.clone(),
        }
    }

    fn validate_references(&self) -> Result<(), ModelError> {
        if let Some(name) = &self.api_key_env {
            reference(name, true)?;
        }
        if let Some(name) = &self.credential_name {
            reference(name, false)?;
        }
        Ok(())
    }

    fn validate(&self) -> Result<(), ModelError> {
        let cache = self.cache.as_ref();
        if [
            Some(self.kind.as_str()),
            self.protocol.as_deref(),
            self.workspace_id.as_deref(),
            self.model.as_deref(),
            self.endpoint.as_deref(),
            self.reasoning_effort.as_deref(),
            self.vision_detail.as_deref(),
            self.prompt.as_deref(),
            cache.and_then(|c| c.prompt_cache_key.as_deref()),
            cache.and_then(|c| c.keep_alive.as_deref()),
        ]
        .into_iter()
        .flatten()
        .any(looks_secret)
        {
            return Err(invalid("Remove literal credentials from provider settings"));
        }
        self.validate_references()?;
        if self.kind.trim().is_empty()
            || self.model.as_ref().is_some_and(|s| s.trim().is_empty())
            || self.vision_max_edge == Some(0)
            || self.timeout_secs == Some(0)
            || self.prompt.as_ref().is_some_and(|p| p.trim().is_empty())
        {
            return Err(invalid(
                "Invalid provider kind, model, timeout, vision size or prompt",
            ));
        }
        if let Some(protocol) = self.protocol.as_deref()
            && (protocol.trim().is_empty()
                || crate::models::WireProtocol::from_name(protocol).is_none())
        {
            return Err(invalid("Unsupported wire protocol"));
        }
        if let Some(endpoint) = &self.endpoint {
            let url = url::Url::parse(endpoint).map_err(|_| invalid("Invalid endpoint"))?;
            if !matches!(url.scheme(), "http" | "https" | "ws" | "wss")
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err(invalid(
                    "Expected HTTP(S) or WS(S) endpoint without credentials, query or fragment",
                ));
            }
        }
        Ok(())
    }
}

impl RoleRoutes {
    pub fn iter(&self) -> impl Iterator<Item = (&'static str, &RoleRoute)> {
        [
            ("speech", &self.speech),
            ("brain", &self.brain),
            ("decide", &self.decide),
            ("motor", &self.motor),
            ("verify", &self.verify),
        ]
        .into_iter()
    }

    /// The route currently bound to one of `speech`, `brain`, `decide`,
    /// `motor` or `verify`.
    pub fn get(&self, role: &str) -> Option<&RoleRoute> {
        match role {
            "speech" => Some(&self.speech),
            "brain" => Some(&self.brain),
            "decide" => Some(&self.decide),
            "motor" => Some(&self.motor),
            "verify" => Some(&self.verify),
            _ => None,
        }
    }

    pub fn set(&mut self, role: &str, route: RoleRoute) -> bool {
        match role {
            "speech" => self.speech = route,
            "brain" => self.brain = route,
            "decide" => self.decide = route,
            "motor" => self.motor = route,
            "verify" => self.verify = route,
            _ => return false,
        }
        true
    }
}

/// The active brain route, formatted as `provider` or `provider/model`.
pub fn active_route_label(app: &AppConfig) -> Option<String> {
    match crate::models::RoutePlan::resolve(app, &crate::models::Catalog::builtin())
        .ok()?
        .brain
    {
        crate::models::BrainPlan::Disabled => None,
        crate::models::BrainPlan::Remote(route) => Some(match route.model {
            Some(model) => format!("{}/{model}", route.provider_name),
            None => route.provider_name,
        }),
    }
}

impl RoleRoute {
    pub fn provider(&self) -> &str {
        match self {
            Self::Named(name) | Self::WithModel { provider: name, .. } => name,
        }
    }
}

/// Runtime-only. The provider keeps its credential references, never the value.
#[derive(Debug)]
pub struct ResolvedRole {
    pub provider: ProviderConfig,
    pub credential: Option<SecretValue>,
    pub source: SecretSource,
    pub timeout: Duration,
}

/// Keep unversioned v0.3 profiles and v1-only sections on the same parser
/// regardless of whether the caller needs the full app or only the routes.
pub(crate) fn is_v1(doc: &toml_edit::DocumentMut) -> bool {
    !doc.contains_key("profiles")
        && !doc.contains_key("verify_roi")
        && ([
            "version",
            "providers",
            "control",
            "wake",
            "ui",
            "memory",
            "recording",
            "watch",
            "policy",
            "privacy",
            "uplinks",
        ]
        .iter()
        .any(|key| doc.contains_key(key))
            || doc
                .get("routing")
                .and_then(toml_edit::Item::as_table_like)
                .is_some_and(|routing| routing.contains_key("decide")))
}

impl AppConfig {
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, ModelError> {
        let source = fs::read_to_string(path)
            .map_err(|e| invalid(&format!("Cannot read configuration ({})", e.kind())))?;
        Self::from_toml_str(&source)
    }

    pub fn from_toml_str(source: &str) -> Result<Self, ModelError> {
        let doc = source
            .parse::<toml_edit::DocumentMut>()
            .map_err(|_| invalid("Invalid configuration TOML"))?;
        if !is_v1(&doc) {
            return legacy::normalize_v03(&RoutingConfig::from_toml_str(source)?);
        }
        let mut config: Self =
            toml::from_str(source).map_err(|_| invalid("Invalid configuration fields"))?;
        config.version.get_or_insert(1);
        if config.control.review_policy == ReviewPolicy::Unattended {
            return Err(invalid(
                "review_policy = \"unattended\" cannot be set in the file; pass --review-policy unattended at launch",
            ));
        }
        config.validate()?;
        Ok(config)
    }

    /// Fold `[wake]` and the legacy `[control] wake_*` keys into one
    /// effective setting: `[wake].enabled` wins; otherwise a legacy
    /// `control.wake_enabled` maps to the transcript engine with
    /// same-utterance matching, preserving the old behaviour exactly.
    pub fn wake_effective(&self) -> EffectiveWake {
        if self.wake.enabled {
            return EffectiveWake {
                enabled: true,
                engine: self.wake.engine,
                mode: self.wake.mode,
                words: self.wake.words.clone(),
                command_window_ms: self.wake.command_window_ms,
                threshold: self.wake.threshold,
                score: self.wake.score,
            };
        }
        if self.control.wake_enabled {
            let defaults = WakeSettings::default();
            return EffectiveWake {
                enabled: true,
                engine: WakeEngine::Transcript,
                mode: WakeMode::SameUtterance,
                words: self.control.wake_words.clone(),
                command_window_ms: defaults.command_window_ms,
                threshold: defaults.threshold,
                score: defaults.score,
            };
        }
        EffectiveWake::default()
    }

    pub fn validate(&self) -> Result<(), ModelError> {
        if self.version.is_some_and(|v| v != 1) {
            return Err(invalid("Unsupported configuration version"));
        }
        if self.wake.enabled {
            if self.wake.words.is_empty()
                || self.wake.words.iter().any(|word| {
                    let word = word.trim();
                    word.is_empty()
                        || word.chars().count() < 2
                        || word.chars().count() > 16
                        || word.chars().any(char::is_control)
                        || looks_secret(word)
                })
            {
                return Err(invalid("Invalid wake words"));
            }
            if self.wake.engine == WakeEngine::Kws
                && self
                    .wake
                    .words
                    .iter()
                    .any(|word| !crate::models::speech::kws::is_builtin(word))
            {
                return Err(invalid("Wake word is not in the built-in list"));
            }
            if !(WAKE_WINDOW_MIN_MS..=WAKE_WINDOW_MAX_MS).contains(&self.wake.command_window_ms) {
                return Err(invalid("Invalid wake command window"));
            }
            if !self.wake.threshold.is_finite()
                || !(0.05..=0.95).contains(&self.wake.threshold)
                || !self.wake.score.is_finite()
                || !(0.1..=10.0).contains(&self.wake.score)
            {
                return Err(invalid("Invalid wake thresholds"));
            }
        }
        ControlValidation::model_timeout_secs(self.control.model_timeout_secs)
            .map_err(|_| invalid("model_timeout_secs must be positive"))?;
        if self.control.review_timeout_secs == 0 {
            return Err(invalid("review_timeout_secs must be positive"));
        }
        if self
            .control
            .verify_roi
            .is_some_and(|r| r.width == 0 || r.height == 0)
            || self.ui.hud_scale.is_some_and(|s| !s.is_finite() || s <= 0.)
        {
            return Err(invalid(
                "Verification dimensions and HUD scale must be positive",
            ));
        }
        if self.control.monitor_id.as_deref().is_some_and(looks_secret)
            || self.ui.locale.as_deref().is_some_and(looks_secret)
            || self
                .control
                .wake_words
                .iter()
                .any(|word| looks_secret(word))
        {
            return Err(invalid("Remove literal credentials from settings"));
        }
        if self.control.wake_enabled && self.control.wake_words.is_empty()
            || self
                .control
                .wake_words
                .iter()
                .any(|word| word.trim().is_empty())
            || self.control.early_asr_ms > self.control.min_silence_ms
            || self.control.min_speech_ms == 0
        {
            return Err(invalid("Invalid wake words or speech timing"));
        }
        if self.recording.max_disk_mb == Some(0)
            || self.recording.output_dir.as_deref().is_some_and(|dir| {
                dir.trim().is_empty() || dir.contains(['\0', '\r', '\n']) || looks_secret(dir)
            })
        {
            return Err(invalid("Invalid recording settings"));
        }
        if let Some(eot) = &self.control.speech_eot {
            if eot.timeout_ms == Some(0)
                || eot
                    .threshold
                    .is_some_and(|t| !t.is_finite() || !(0.0..=1.0).contains(&t))
            {
                return Err(invalid("Invalid speech EOT settings"));
            }
            if let Some(endpoint) = eot.endpoint.as_deref() {
                let url = url::Url::parse(endpoint)
                    .map_err(|_| invalid("Invalid speech EOT endpoint"))?;
                if !matches!(url.scheme(), "http" | "https")
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || url.query().is_some()
                    || url.fragment().is_some()
                {
                    return Err(invalid("Invalid speech EOT endpoint"));
                }
                // Match the controlled recognizer's loopback-only wake policy.
                let loopback = match url.host() {
                    Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                    Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                    Some(url::Host::Domain("localhost")) => true,
                    _ => false,
                };
                if self.control.wake_enabled && !loopback {
                    return Err(invalid("Wake-enabled speech EOT endpoint must be loopback"));
                }
            } else if eot.enabled {
                return Err(invalid("Speech EOT requires an endpoint"));
            }
        }
        if self.watch.interval_ms == 0
            || self.watch.max_calls == Some(0)
            || self
                .watch
                .condition
                .as_deref()
                .is_some_and(|c| c.trim().is_empty() || c.contains('\0') || looks_secret(c))
        {
            return Err(invalid("Invalid watch settings"));
        }
        let app_id_ok = |list: &[String]| {
            list.iter().all(|id| {
                let id = id.trim();
                !id.is_empty()
                    && !id.chars().any(|c| {
                        c.is_control()
                            || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                    })
            })
        };
        if !app_id_ok(&self.policy.denied_apps) || !app_id_ok(&self.privacy.excluded_apps) {
            return Err(invalid(
                "App IDs must be nonempty and free of control or bidi characters",
            ));
        }
        for (name, uplink) in &self.uplinks {
            if name.trim().is_empty()
                || uplink.executable.trim().is_empty()
                || [name, &uplink.executable]
                    .into_iter()
                    .chain(&uplink.argv)
                    .any(|s| s.contains(['\0', '\r', '\n']) || looks_secret(s))
            {
                return Err(invalid("Invalid uplink name, executable or arguments"));
            }
        }
        for (name, provider) in &self.providers {
            if name.trim().is_empty() || looks_secret(name) {
                return Err(invalid("Invalid provider name"));
            }
            provider.validate()?;
        }
        crate::models::RoutePlan::resolve(self, &crate::models::Catalog::builtin())?;
        Ok(())
    }

    pub fn active_provider(
        &self,
        role: &str,
        route: &RoleRoute,
    ) -> Result<Option<ProviderConfig>, ModelError> {
        let name = route.provider();
        if matches!(
            (role, name),
            (_, "disabled")
                | ("speech", "passthrough")
                | ("decide", "local")
                | ("motor", "direct")
                | ("verify", "os")
        ) {
            return match route {
                RoleRoute::Named(_) => Ok(None),
                _ => Err(invalid("Built-in routes do not accept model overrides")),
            };
        }
        let mut provider = self
            .providers
            .get(name)
            .ok_or_else(|| invalid("Route refers to an unknown provider"))?
            .clone();
        if let RoleRoute::WithModel { model, .. } = route {
            provider.model = Some(model.clone());
        }
        provider.validate()?;
        if provider.protocol.is_none()
            && matches!(
                (role, provider.kind.as_str()),
                (_, "disabled")
                    | ("speech", "passthrough")
                    | ("decide", "local")
                    | ("motor", "direct")
                    | ("verify", "os")
            )
        {
            return match route {
                RoleRoute::Named(_) => Ok(Some(provider)),
                _ => Err(invalid("Built-in routes do not accept model overrides")),
            };
        }
        let role_kind = crate::models::CapabilityRole::from_name(role)
            .ok_or_else(|| invalid("Unknown role"))?;
        let resolved =
            crate::models::Catalog::builtin().resolve_provider(name, &provider, role_kind)?;
        provider.endpoint = Some(resolved.endpoint.0);
        Ok(Some(provider))
    }

    pub fn resolve_role(
        &self,
        role: &str,
        store: &dyn CredentialsStore,
    ) -> Result<Option<ResolvedRole>, ModelError> {
        self.validate()?;
        let (_, route) = self
            .routing
            .iter()
            .find(|(key, _)| *key == role)
            .ok_or_else(|| invalid("Unknown role"))?;
        let Some(provider) = self.active_provider(role, route)? else {
            return Ok(None);
        };
        let (credential, source) = store.resolve(&provider)?;
        let timeout = provider
            .timeout_secs
            .or(self.control.model_timeout_secs)
            .map(Duration::from_secs)
            .unwrap_or_else(|| ControlConfig::default().model_timeout);
        Ok(Some(ResolvedRole {
            provider,
            credential,
            source,
            timeout,
        }))
    }
}

// Public fields can be edited after parsing. Check again at the persistence boundary.
impl Serialize for AppConfig {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::{ser::Error, ser::SerializeStruct};
        self.validate().map_err(S::Error::custom)?;
        let mut state = serializer.serialize_struct("AppConfig", 12)?;
        state.serialize_field("version", &self.version)?;
        state.serialize_field("providers", &self.providers)?;
        state.serialize_field("routing", &self.routing)?;
        state.serialize_field("control", &self.control)?;
        state.serialize_field("wake", &self.wake)?;
        state.serialize_field("ui", &self.ui)?;
        state.serialize_field("memory", &self.memory)?;
        state.serialize_field("recording", &self.recording)?;
        state.serialize_field("watch", &self.watch)?;
        state.serialize_field("policy", &self.policy)?;
        state.serialize_field("privacy", &self.privacy)?;
        state.serialize_field("uplinks", &self.uplinks)?;
        state.end()
    }
}
