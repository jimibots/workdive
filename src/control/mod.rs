//! The control owner serializes model, HUD and MCP requests for one session.

use std::{sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::{
    sync::{broadcast, mpsc, oneshot},
    time::Instant,
};

pub mod block;
mod canvas;
pub mod claim;
mod gate;
mod instant;
mod motion;
mod native;
pub(crate) use native::{ScreenText, screen_text as native_screen_text};
mod owner;
mod pump;
pub mod validation;
pub(crate) mod verdict_cache;
mod work;

pub use block::{ActionBlock, ActionBlockStep, BlockOutcome};
pub use claim::{ClaimError, DesktopClaim};
pub use owner::{
    admission::AdmissionDecision,
    authority::{Authority, ExecutionEpoch, GrantId, GrantLease, GrantOwner, ProposalOrigin},
    review::{ReviewApproval, ReviewOrigin},
};
pub use validation::ControlValidation;

use crate::audio::{AudioBackend, AudioError};
use crate::desktop::{
    CaptureRequest, DesktopBackend, DesktopError, MouseButton, NormPoint, Observation, Receipt,
    Rect,
};
use crate::models::{ModelBundle, ModelError, Target, Verdict};
use crate::overlay::{ConfirmPreview, HudTarget, Overlay, OverlayError, OverlayShape};

/// Larger values are more cautious. Combining restrictions uses `max`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    #[default]
    Standard,
    #[serde(alias = "step-confirm")]
    StepConfirm,
    #[serde(alias = "dry-run")]
    DryRun,
    Guide,
}

impl ExecutionMode {
    pub fn is_stricter_than(self, current: Self) -> bool {
        self > current
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionPacing {
    Calm,
    #[default]
    Standard,
    Fast,
}

/// Stamped at ingress, never deserialized from a tool call or IPC payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandOrigin {
    Cli,
    Tui,
    LocalText,
    ProvisionalSpeech,
    CommittedSpeech,
    Model,
    Mcp,
    Acp,
}

impl CommandOrigin {
    pub fn can_remember(self) -> bool {
        matches!(
            self,
            Self::Cli | Self::Tui | Self::LocalText | Self::CommittedSpeech
        )
    }
}

/// Terminal results only. Admission and pending reviews retain the execution grant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandOutcome {
    /// Verified successful completion, eligible for the companion's Done state.
    Completed,
    Planned,
    AppliedUnverified,
    Cancelled,
    Failed,
    Stopped,
}

impl CommandOutcome {
    pub fn is_success(self) -> bool {
        self == Self::Completed
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionResetReason {
    UserRequested,
    ProfileChanged,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionResetOutcome {
    Reset {
        session_id: String,
        reason: SessionResetReason,
    },
    ReviewActive,
    AgentPermissionActive,
}

/// Keep the original generation and scene revision across asynchronous work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub session_id: String,
    pub generation_id: u64,
    pub seq: u64,
    pub command_id: String,
    pub observation_id: Option<u64>,
    pub scene_revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Action,
    SceneDelta,
    SemanticAction,
}

pub type Fragment = String;
pub type Reason = String;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Update {
    Begin(Kind),
    Delta(Fragment),
    Ready(Action),
    Block(ActionBlock),
    Cancelled(Reason),
    SceneDelta {
        base_revision: u64,
        changes: Vec<OverlayShape>,
    },
    SemanticAction {
        intent: String,
        target: String,
        expected_effect: String,
    },
}

fn default_look_back_seconds() -> u64 {
    5
}

/// What a `WaitOn` wait is waiting for (SayHand's `wait for screen|step|user`).
/// The plain numeric `Wait(Duration)` stays unchanged for compatibility.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitOn {
    /// Wait until the screen stops changing (stable frame), or the cap elapses.
    Screen,
    /// Wait for the operator to finish a step by hand (next physical input after
    /// a pause, or Resume), or the cap elapses.
    Step,
    /// Wait only until the user speaks or types again, or the cap elapses.
    User,
    /// Wait until the text appears on screen (active window title, app name
    /// or the focused control's value, case-insensitive), or the cap elapses.
    WaitFor(String),
    /// Wait until the text is gone from screen, or the cap elapses.
    WaitGone(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Move {
        target: Target,
    },
    Click {
        target: Target,
        button: MouseButton,
        count: u8,
    },
    Drag {
        from: Target,
        to: Target,
    },
    Scroll {
        target: Target,
        delta: i32,
    },
    Key {
        chord: Vec<String>,
    },
    Text(String),
    Inspect {
        target: Option<Target>,
    },
    Wait(Duration),
    WaitOn {
        on: WaitOn,
        max_ms: u64,
    },
    /// Name the current task (shown at the top of the screen) or clear it.
    /// `lasting` keeps the task open until the user ends it, however long
    /// nothing is to be done for it.
    Task {
        name: Option<String>,
        #[serde(default)]
        lasting: bool,
    },
    /// Look at a frame the operator saw earlier (a bounded in-memory ring of
    /// recent screens). The past frame is attached for inspection only; a
    /// pointer action on its coordinates is refused as stale until the model
    /// inspects the current screen again.
    LookBack {
        #[serde(default = "default_look_back_seconds")]
        seconds_ago: u64,
    },
    Stop,
    Circle {
        center: NormPoint,
        radius_px: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<crate::overlay::ShapeColor>,
        #[serde(default, skip_serializing_if = "is_false")]
        fill: bool,
    },
    Ellipse {
        center: NormPoint,
        radius_x_px: f64,
        radius_y_px: f64,
        #[serde(default, skip_serializing_if = "is_zero")]
        rotation_deg: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<crate::overlay::ShapeColor>,
        #[serde(default, skip_serializing_if = "is_false")]
        fill: bool,
    },
    Box {
        bounds: Rect,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<crate::overlay::ShapeColor>,
        #[serde(default, skip_serializing_if = "is_false")]
        fill: bool,
    },
    Arrow {
        from: NormPoint,
        to: NormPoint,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<crate::overlay::ShapeColor>,
    },
    Line {
        from: NormPoint,
        to: NormPoint,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width_px: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<crate::overlay::ShapeColor>,
    },
    Curve(crate::overlay::Curve),
    Label {
        at: NormPoint,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<crate::overlay::ShapeColor>,
    },
    Formula {
        at: NormPoint,
        latex: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size_px: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<crate::overlay::ShapeColor>,
    },
    Clear,
}

/// A pinned pixel and its optional target box in virtual desktop coordinates.
pub type ResolvedTarget = HudTarget;

/// Targets are pinned in virtual desktop pixels on one authoritative capture.
/// No variant can send a query back to the motor after confirmation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedAction {
    pub observation_id: u64,
    pub bounds: Rect,
    pub step: ResolvedStep,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedStep {
    Move(ResolvedTarget),
    Click {
        target: ResolvedTarget,
        button: MouseButton,
        count: u8,
    },
    Drag {
        from: ResolvedTarget,
        to: ResolvedTarget,
    },
    Scroll {
        target: ResolvedTarget,
        delta: i32,
    },
    Key {
        chord: Vec<String>,
    },
    Text(String),
    Wait(Duration),
    WaitOn {
        on: WaitOn,
        max_ms: u64,
    },
    Task {
        name: Option<String>,
        lasting: bool,
    },
    LookBack {
        seconds_ago: u64,
    },
    LaunchApp(String),
    OpenUrl(String),
    FocusWindow(String),
}

impl ResolvedAction {
    pub fn preview(&self) -> Option<ConfirmPreview> {
        match self.step {
            ResolvedStep::Move(target)
            | ResolvedStep::Click { target, .. }
            | ResolvedStep::Scroll { target, .. } => Some(ConfirmPreview::target(target)),
            ResolvedStep::Drag { from, to } => Some(ConfirmPreview::drag(from.point, to.point)),
            _ => None,
        }
    }

    pub fn planned(&self) -> ResultMsg {
        ResultMsg::Planned {
            observation_id: self.observation_id,
            preview: self.preview(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Gate {
    Allow,
    /// Expiry cancels the pending action. Only the matching HUD review can confirm.
    Review {
        deadline: Instant,
        review_id: u64,
    },
    Block(Reason),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResultMsg {
    Block(BlockOutcome),
    Planned {
        observation_id: u64,
        preview: Option<ConfirmPreview>,
    },
    /// Input already occurred. A failed follow-up capture must not trigger a retry.
    AppliedUnverified {
        receipt: Receipt,
        reason: Reason,
    },
    Executed {
        receipt: Receipt,
        timings: Timings,
    },
    Verified(Evidence),
    Failed(Reason),
    Nack {
        reason: Reason,
        current_generation: u64,
        current_revision: u64,
    },
}

impl ResultMsg {
    /// Shared structured tool output. Presentation labels and input text stay local.
    pub fn wire_payload(&self) -> serde_json::Value {
        use serde_json::json;
        match self {
            Self::Block(outcome) => json!({"status":"block", "outcome":outcome}),
            Self::Planned { observation_id, .. } => json!({
                "status":"planned", "observation_id":observation_id
            }),
            Self::AppliedUnverified { receipt, reason } => json!({
                "status":"applied_unverified", "observation_id":receipt.observation_id,
                "reason":reason, "retryable":false
            }),
            Self::Executed { receipt, timings } => json!({
                "status":"executed", "observation_id":receipt.observation_id,
                "queued_ms":timings.queued.as_millis(), "grounding_ms":timings.grounding.map(|t| t.as_millis()),
                "execution_ms":timings.execution.as_millis()
            }),
            Self::Verified(evidence) => json!({
                "status":"verified", "observation_id":evidence.observation_id,
                "verdict":evidence.verdict, "elapsed_ms":evidence.elapsed.as_millis()
            }),
            Self::Failed(reason) => json!({"status":"failed", "reason":reason}),
            Self::Nack {
                reason,
                current_generation,
                current_revision,
            } => json!({
                "status":"nack", "reason":reason, "current_generation":current_generation,
                "current_revision":current_revision
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timings {
    pub queued: Duration,
    pub grounding: Option<Duration>,
    pub execution: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evidence {
    pub observation_id: u64,
    pub verdict: Verdict,
    pub elapsed: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Ready,
    Listening,
    Running,
    Paused,
    Editing,
    Reviewing,
    Terminated,
}

/// Read-only output for a local session. Transports choose how to display it.
#[derive(Clone, Debug)]
pub enum SessionEvent {
    State(SessionState),
    Text(String),
    /// Live speech-recognition transcript, so a terminal can echo what the
    /// microphone heard before the command is submitted.
    Hearing(String),
    /// An accepted typed or spoken command, so a console can print the input
    /// that reached the session. `source` tags typed (`Text`) vs microphone
    /// (`Voice`) input.
    Input(crate::session_log::Source, String),
    Error(String),
    /// The acoustic wake gate heard one of the wake words.
    WakeWord(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlStatus {
    pub state: SessionState,
    pub session_id: String,
    pub generation_id: u64,
    pub scene_revision: u64,
    pub observation_id: Option<u64>,
    pub next_seq: u64,
    pub review_id: Option<u64>,
    #[serde(default)]
    pub execution_epoch: ExecutionEpoch,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_owner: Option<GrantOwner>,
    /// Why the session paused. Cleared when the session resumes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_error: Option<String>,
    /// True when the pause was caused by a missing OS permission (macOS Input
    /// Monitoring): the HUD panel offers a direct link to System Settings.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub permission_needed: bool,
    /// Name the model gave the current task, if any (`task` tool).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_name: Option<String>,
    /// The task is `lasting`: it stays open until the user ends it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub task_lasting: bool,
}

#[derive(Clone, Debug)]
pub struct ControlConfig {
    pub memory: crate::config::MemoryConfig,
    pub execution_mode: ExecutionMode,
    pub pacing: ActionPacing,
    /// Pacing for the 2nd and later desktop actions of one instruction; `None`
    /// keeps `pacing` for every step.
    pub burst_pacing: Option<ActionPacing>,
    pub action_block_enabled: bool,
    pub motion_trail: bool,
    pub wake_enabled: bool,
    pub wake_words: Vec<String>,
    /// Folded `[wake]` + legacy `[control] wake_*`: engine, mode and words.
    pub wake: crate::config::EffectiveWake,
    pub early_asr_ms: u64,
    pub min_silence_ms: u64,
    pub min_speech_ms: u64,
    pub speech_vad: crate::config::SpeechVad,
    pub max_session_micro_usd: Option<u64>,
    pub deadband_px: f64,
    /// Whether a physical mouse move or key press pauses a running turn.
    pub takeover_pauses: bool,
    /// Capture the target area right before a pointer action and refuse the
    /// action when it no longer looks like the frame the model decided on.
    pub verify_before_click: bool,
    /// Which built-in prompts Standard execution asks for.
    pub review_policy: crate::config::ReviewPolicy,
    /// Text entry when macOS cannot positively identify the focused field.
    pub unknown_text_focus: crate::config::UnknownTextFocus,
    /// How old the most recent observation may be and still serve as the
    /// risk evidence of one admission decision; 0 always captures fresh.
    pub risk_frame_max_age: Duration,
    /// Which local instant phrases are matched before the model.
    pub instant_commands: crate::config::InstantCommands,
    /// Wake post-action and screen waits from a background frame sampler
    /// instead of fixed 150-160 ms polling. `true` keeps the original polling.
    pub frame_stream: bool,
    /// Pre-check addressability from a stable interim transcript and reuse
    /// that verdict for the final utterance that repeats it.
    pub partial_addressability: bool,
    /// Offer the semantic text waits (`wait_for` / `wait_gone`) to the model.
    /// Off rejects them with a clear message, so an older prompt never parks
    /// on a condition it cannot check.
    pub wait_text: bool,
    /// Attach local screen-text proof predicates after typing and key actions,
    /// so a text field that already shows the typed text confirms without a
    /// remote visual call. Off keeps the original visual-only path.
    pub local_proof: bool,
    /// Skip the post-action capture when the only screen change sits inside a
    /// region that was already changing on its own and the active window is
    /// unchanged (busy-screen skip). Input actions never skip.
    pub busy_skip: bool,
    /// Denied app IDs and action classes applied before review.
    pub policy: crate::config::PolicySettings,
    /// Apps whose windows make an observation unsafe to deliver.
    pub privacy: crate::config::PrivacySettings,
    /// Retained for source compatibility. Physical stop always uses 350 ms.
    pub double_escape_window: Duration,
    pub review_timeout: Duration,
    pub model_timeout: Duration,
    pub capture: CaptureRequest,
    /// Root for dated workspace session records. `None` uses `~/.workdive/workspace`
    /// when the home directory is available; tests point this at a temp dir.
    pub workspace_root: Option<std::path::PathBuf>,
    /// File for the typed/spoken command log (`session-log.jsonl`). `None`
    /// keeps the log in memory only; the executable points this at the config
    /// directory so the list survives a restart.
    pub session_log_path: Option<std::path::PathBuf>,
}

impl ControlConfig {
    /// Fold `[wake]` and the legacy `wake_enabled` / `wake_words` fields into
    /// the effective wake setting. A `ControlConfig` built by struct literal
    /// (old tests, embedders) can set only the legacy fields; they keep the
    /// transcript engine with same-utterance matching, exactly as before.
    pub fn effective_wake(&self) -> crate::config::EffectiveWake {
        if self.wake.enabled {
            return self.wake.clone();
        }
        if self.wake_enabled {
            return crate::config::EffectiveWake {
                enabled: true,
                engine: crate::config::WakeEngine::Transcript,
                mode: crate::config::WakeMode::SameUtterance,
                words: self.wake_words.clone(),
                ..Default::default()
            };
        }
        crate::config::EffectiveWake::default()
    }
}

const DOUBLE_ESCAPE_WINDOW: Duration = Duration::from_millis(350);

impl Default for ControlConfig {
    fn default() -> Self {
        Self::from(&crate::config::ControlSettings::default())
    }
}

impl From<&crate::config::AppConfig> for ControlConfig {
    fn from(app: &crate::config::AppConfig) -> Self {
        Self {
            // Voice wake-up is paused: a configured `[wake]` section or the
            // legacy `[control] wake_*` keys never arm the microphone gate or
            // the transcript prefix rule.
            wake: crate::config::EffectiveWake::default(),
            wake_enabled: false,
            wake_words: Vec::new(),
            memory: app.memory.clone(),
            motion_trail: app.ui.motion_trail,
            policy: app.policy.clone(),
            privacy: app.privacy.clone(),
            ..Self::from(&app.control)
        }
    }
}

impl From<&crate::config::ControlSettings> for ControlConfig {
    fn from(settings: &crate::config::ControlSettings) -> Self {
        Self {
            memory: Default::default(),
            execution_mode: settings.execution_mode,
            pacing: settings.pacing,
            burst_pacing: settings.burst_pacing,
            action_block_enabled: settings.action_block_enabled,
            motion_trail: false,
            wake_enabled: settings.wake_enabled,
            wake_words: settings.wake_words.clone(),
            wake: crate::config::EffectiveWake {
                enabled: settings.wake_enabled,
                engine: crate::config::WakeEngine::Transcript,
                mode: crate::config::WakeMode::SameUtterance,
                words: settings.wake_words.clone(),
                ..Default::default()
            },
            early_asr_ms: settings.early_asr_ms,
            min_silence_ms: settings.min_silence_ms,
            min_speech_ms: settings.min_speech_ms,
            speech_vad: settings.speech_vad,
            max_session_micro_usd: settings.max_session_micro_usd,
            deadband_px: 6.,
            takeover_pauses: settings.takeover_pauses,
            verify_before_click: settings.verify_before_click,
            review_policy: settings.review_policy,
            unknown_text_focus: settings.unknown_text_focus,
            risk_frame_max_age: Duration::from_millis(settings.risk_frame_max_age_ms),
            instant_commands: settings.instant_commands,
            frame_stream: settings.frame_stream == crate::config::FrameStream::Auto,
            partial_addressability: settings.partial_addressability,
            wait_text: settings.wait_text,
            local_proof: settings.local_proof,
            busy_skip: settings.busy_skip,
            policy: crate::config::PolicySettings::default(),
            privacy: crate::config::PrivacySettings::default(),
            double_escape_window: DOUBLE_ESCAPE_WINDOW,
            review_timeout: Duration::from_secs(settings.review_timeout_secs.max(1)),
            model_timeout: Duration::from_secs(settings.model_timeout_secs.unwrap_or(60)),
            capture: CaptureRequest {
                monitor_id: settings.monitor_id.clone(),
                ..Default::default()
            },
            workspace_root: None,
            session_log_path: None,
        }
    }
}

#[derive(Debug, Error)]
pub enum ControlError {
    #[error("Control session is unavailable")]
    Unavailable,
    #[error("Action blocked by session state")]
    Blocked(SessionState),
    #[error("Control busy (owned by {0:?})")]
    Busy(GrantOwner),
    #[error("Invalid control request: {0}")]
    InvalidRequest(String),
    #[error("roi must fit inside the display bounds in virtual desktop pixels")]
    InvalidRoi {
        monitor_id: Option<String>,
        bounds: Rect,
    },
    #[error(transparent)]
    Desktop(#[from] DesktopError),
    #[error(transparent)]
    Overlay(#[from] OverlayError),
    #[error(transparent)]
    Audio(#[from] AudioError),
    #[error(transparent)]
    Model(#[from] ModelError),
}

pub(crate) fn blocked(state: SessionState) -> bool {
    matches!(
        state,
        SessionState::Paused
            | SessionState::Terminated
            | SessionState::Editing
            | SessionState::Reviewing
    )
}

type Reply<T> = oneshot::Sender<Result<T, ControlError>>;

enum CommandReply {
    Accepted(Reply<()>),
    Terminal(Reply<CommandOutcome>),
}

impl CommandReply {
    fn reject(self, error: ControlError) {
        match self {
            Self::Accepted(tx) => {
                let _ = tx.send(Err(error));
            }
            Self::Terminal(tx) => {
                let _ = tx.send(Err(error));
            }
        }
    }
}

// Session controls stay available while a serialized desktop operation is pending.
enum Control {
    Status(Reply<ControlStatus>),
    ClientStatus(Reply<ControlStatus>),
    Subscribe(Reply<broadcast::Receiver<SessionEvent>>),
    Command(CommandOrigin, String, CommandReply),
    ResetSession(SessionResetReason, Reply<SessionResetOutcome>),
    /// Every typed or spoken command recorded for the session log, oldest first.
    SessionLog(Reply<Vec<crate::session_log::Entry>>),
    /// Drop every session log entry; answers with how many were removed.
    ClearSessionLog(Reply<usize>),
    Pause(Reply<()>),
    SetExecutionMode(ExecutionMode, Reply<()>),
    SetPacing(ActionPacing, Reply<()>),
    SetMotionTrail(bool, Reply<()>),
    SetMuted(bool, Reply<()>),
    ReloadMemory(Reply<()>),
    RebindModels(Reply<()>),
    Stop(Reply<()>),
    Interrupt(Envelope, Update, Reply<ResultMsg>),
    Cancel(u64, Reply<()>),
    BeginEdit(Reply<()>),
    Resume(Reply<()>),
    ReconnectMonitor(Reply<()>),
    AcquireGrant(
        GrantOwner,
        Option<std::time::Duration>,
        Reply<Result<GrantLease, GrantOwner>>,
    ),
    ReleaseGrant(GrantId, Option<Reply<()>>),
}

enum Request {
    Observe(CaptureRequest, Option<Rect>, Reply<Observation>),
    Submit(
        Instant,
        Option<GrantOwner>,
        Envelope,
        Update,
        Reply<ResultMsg>,
    ),
}

/// Read-only outcome of a physical confirmation attempt.
pub type ReviewOutcome = (u64, Result<ResultMsg, Arc<ControlError>>);

/// Quote for cumulative Brain usage in micro-USD; None when it cannot be priced.
pub type ModelPricing = Arc<dyn Fn(crate::models::brain::Usage) -> Option<u64> + Send + Sync>;

/// A replacement bundle built from the configuration currently on disk.
pub struct ReboundModels {
    pub models: ModelBundle,
    pub pricing: Option<ModelPricing>,
    pub telemetry: Option<(Arc<dyn crate::telemetry::TelemetrySink>, String, String)>,
}

/// Rebuilds the model bundle after a route edit. None when the host cannot
/// rebuild it (in-memory test harnesses), in which case rebinding is a no-op.
pub type ModelRebind = Arc<dyn Fn() -> Result<ReboundModels, ModelError> + Send + Sync>;

/// Optional process-level adapters injected by the executable or daemon host.
#[derive(Clone, Default)]
pub struct ControlRuntime {
    pub pricing: Option<ModelPricing>,
    pub session_meter: Option<crate::models::SessionMeter>,
    pub telemetry: Option<(Arc<dyn crate::telemetry::TelemetrySink>, String, String)>,
    pub tray: Option<Arc<dyn crate::tray::TrayHost>>,
    pub handle_panel_locally: bool,
    pub rebind_models: Option<ModelRebind>,
}

/// Clones address the same owner. Only start_control creates a session.
#[derive(Clone, Debug)]
pub struct ControlHandle {
    controls: mpsc::Sender<Control>,
    requests: mpsc::Sender<Request>,
    outcomes: broadcast::Sender<ReviewOutcome>,
}

pub async fn start_control(
    config: ControlConfig,
    desktop: Arc<dyn DesktopBackend>,
    overlay: Arc<dyn Overlay>,
    audio: Option<Arc<dyn AudioBackend>>,
    models: ModelBundle,
) -> Result<ControlHandle, ControlError> {
    ControlHandle::start_with_runtime(
        config,
        desktop,
        overlay,
        audio,
        models,
        ControlRuntime::default(),
    )
    .await
}

impl ControlHandle {
    pub async fn start_with_runtime(
        config: ControlConfig,
        desktop: Arc<dyn DesktopBackend>,
        overlay: Arc<dyn Overlay>,
        audio: Option<Arc<dyn AudioBackend>>,
        models: ModelBundle,
        runtime: ControlRuntime,
    ) -> Result<Self, ControlError> {
        ControlValidation::model_timeout(config.model_timeout)?;
        if !config.deadband_px.is_finite() || config.deadband_px < 0. {
            return Err(ControlError::InvalidRequest(
                "Invalid pointer deadband".into(),
            ));
        }
        let (controls, control_rx) = mpsc::channel(32);
        let (requests, request_rx) = mpsc::channel(32);
        // Subscribe synchronously so a broadcast backend cannot lose a stop
        // between handle delivery and the first poll of the owner task.
        let inputs = desktop.events();
        let hud = overlay.events();
        let mut owner = owner::Owner::new(config, desktop, overlay, audio, models, runtime);
        let outcomes = owner.outcomes.clone();
        owner.listen();
        owner.present().await?;
        owner.refresh_local_panel();
        tokio::spawn(owner.run(control_rx, request_rx, inputs, hud));
        Ok(Self {
            controls,
            requests,
            outcomes,
        })
    }
}

async fn ask<T, M>(
    sender: &mpsc::Sender<M>,
    message: impl FnOnce(Reply<T>) -> M,
) -> Result<T, ControlError> {
    let (tx, rx) = oneshot::channel();
    sender
        .send(message(tx))
        .await
        .map_err(|_| ControlError::Unavailable)?;
    rx.await.map_err(|_| ControlError::Unavailable)?
}

impl ControlHandle {
    pub async fn events(&self) -> Result<broadcast::Receiver<SessionEvent>, ControlError> {
        ask(&self.controls, Control::Subscribe).await
    }

    pub async fn status(&self) -> Result<ControlStatus, ControlError> {
        ask(&self.controls, Control::Status).await
    }

    /// The implicit MCP envelope must name the client's view during dialogue.
    pub(crate) async fn client_status(&self) -> Result<ControlStatus, ControlError> {
        ask(&self.controls, Control::ClientStatus).await
    }

    pub async fn observe(&self, request: CaptureRequest) -> Result<Observation, ControlError> {
        ask(&self.requests, |tx| Request::Observe(request, None, tx)).await
    }

    /// Validate the requested crop before publishing the full action frame.
    pub async fn observe_roi(
        &self,
        request: CaptureRequest,
        roi: Rect,
    ) -> Result<Observation, ControlError> {
        ask(&self.requests, |tx| {
            Request::Observe(request, Some(roi), tx)
        })
        .await
    }

    /// Compatibility entry point: acknowledge a prompt once its stream opens.
    pub async fn command(&self, text: String) -> Result<(), ControlError> {
        ask(&self.controls, |tx| {
            Control::Command(CommandOrigin::LocalText, text, CommandReply::Accepted(tx))
        })
        .await
    }

    /// A grant holder waits through review, tool feedback and playback.
    pub async fn command_with_origin(
        &self,
        origin: CommandOrigin,
        text: String,
    ) -> Result<CommandOutcome, ControlError> {
        ask(&self.controls, |tx| {
            Control::Command(origin, text, CommandReply::Terminal(tx))
        })
        .await
    }

    pub async fn reset_session(
        &self,
        reason: SessionResetReason,
    ) -> Result<SessionResetOutcome, ControlError> {
        ask(&self.controls, |tx| Control::ResetSession(reason, tx)).await
    }

    /// The session log: every typed and spoken command, oldest first.
    pub async fn session_log(&self) -> Result<Vec<crate::session_log::Entry>, ControlError> {
        ask(&self.controls, Control::SessionLog).await
    }

    /// Clear the session log and answer how many entries were removed.
    pub async fn clear_session_log(&self) -> Result<usize, ControlError> {
        ask(&self.controls, Control::ClearSessionLog).await
    }

    /// A proposal requiring review returns a Nack without applying it. Only a
    /// matching local confirmation can resume that specific proposal. When the
    /// active overlay does not support local confirmation
    /// (`!supports_confirmation()`), confirmation-gated proposals return
    /// [`ResultMsg::Failed`] immediately without entering
    /// [`SessionState::Reviewing`] or applying input.
    pub async fn submit(
        &self,
        envelope: Envelope,
        update: Update,
    ) -> Result<ResultMsg, ControlError> {
        self.submit_internal(None, envelope, update).await
    }

    /// Acquires `owner` inside [`Authority`] for the duration of the submission (including
    /// pending desktop review if one opens) and releases it once settled.
    pub async fn submit_with_owner(
        &self,
        owner: GrantOwner,
        envelope: Envelope,
        update: Update,
    ) -> Result<ResultMsg, ControlError> {
        self.submit_internal(Some(owner), envelope, update).await
    }

    async fn submit_internal(
        &self,
        owner: Option<GrantOwner>,
        envelope: Envelope,
        update: Update,
    ) -> Result<ResultMsg, ControlError> {
        if matches!(update, Update::Ready(Action::Stop) | Update::Cancelled(_)) {
            return ask(&self.controls, |tx| {
                Control::Interrupt(envelope, update, tx)
            })
            .await;
        }
        let queued_at = Instant::now();
        ask(&self.requests, |tx| {
            Request::Submit(queued_at, owner, envelope, update, tx)
        })
        .await
    }

    pub async fn acquire_grant(
        &self,
        owner: GrantOwner,
        ttl: Option<std::time::Duration>,
    ) -> Result<Result<GrantLease, GrantOwner>, ControlError> {
        ask(&self.controls, |tx| Control::AcquireGrant(owner, ttl, tx)).await
    }

    pub async fn release_grant(&self, id: GrantId) -> Result<(), ControlError> {
        ask(&self.controls, |tx| Control::ReleaseGrant(id, Some(tx))).await
    }

    pub fn try_release_grant(&self, id: GrantId) {
        if let Err(tokio::sync::mpsc::error::TrySendError::Full(msg)) =
            self.controls.try_send(Control::ReleaseGrant(id, None))
        {
            let controls = self.controls.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = controls.send(msg).await;
                });
            }
        }
    }

    /// Observing review results grants no authority to approve a proposal.
    ///
    /// ```compile_fail
    /// async fn forge(handle: &workdive::control::ControlHandle) {
    ///     handle.confirm_review(1).await.unwrap();
    /// }
    /// ```
    pub fn review_outcomes(&self) -> broadcast::Receiver<ReviewOutcome> {
        self.outcomes.subscribe()
    }

    pub async fn cancel_review(&self, review_id: u64) -> Result<(), ControlError> {
        ask(&self.controls, |tx| Control::Cancel(review_id, tx)).await
    }

    pub async fn begin_edit(&self) -> Result<(), ControlError> {
        ask(&self.controls, Control::BeginEdit).await
    }

    /// Reopen a failed backend stream. Resuming still requires a physical
    /// event from the replacement monitor and a separate resume request.
    pub async fn reconnect_monitor(&self) -> Result<(), ControlError> {
        ask(&self.controls, Control::ReconnectMonitor).await
    }

    pub async fn resume(&self) -> Result<(), ControlError> {
        ask(&self.controls, Control::Resume).await
    }

    pub async fn pause(&self) -> Result<(), ControlError> {
        ask(&self.controls, Control::Pause).await
    }

    pub async fn set_execution_mode(&self, mode: ExecutionMode) -> Result<(), ControlError> {
        ask(&self.controls, |tx| Control::SetExecutionMode(mode, tx)).await
    }

    pub async fn set_pacing(&self, pacing: ActionPacing) -> Result<(), ControlError> {
        ask(&self.controls, |tx| Control::SetPacing(pacing, tx)).await
    }

    pub async fn set_motion_trail(&self, enabled: bool) -> Result<(), ControlError> {
        ask(&self.controls, |tx| Control::SetMotionTrail(enabled, tx)).await
    }

    pub async fn set_muted(&self, muted: bool) -> Result<(), ControlError> {
        ask(&self.controls, |tx| Control::SetMuted(muted, tx)).await
    }

    pub async fn reload_memory(&self) -> Result<(), ControlError> {
        ask(&self.controls, Control::ReloadMemory).await
    }

    /// Swap in models built from the configuration on disk without restarting.
    pub async fn rebind_models(&self) -> Result<(), ControlError> {
        ask(&self.controls, Control::RebindModels).await
    }

    pub async fn stop(&self) -> Result<(), ControlError> {
        ask(&self.controls, Control::Stop).await
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero(value: &f64) -> bool {
    *value == 0.0
}
