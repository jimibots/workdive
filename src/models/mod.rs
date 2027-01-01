//! Shared streaming contracts. Each stream belongs to one generation.

use std::{collections::BTreeMap, fmt, sync::Arc, time::Duration};

use futures::{future::BoxFuture, stream::BoxStream};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::control::{CommandOrigin, Envelope, ExecutionMode, ResultMsg, Update};
use crate::desktop::{MouseButton, NormPoint, Observation, PointerState, Rect};

pub mod aggregate;
pub mod brain;
pub mod catalog;
pub mod decider;
pub mod exchange;
pub mod motor;
pub mod routing;
pub mod speech;
pub mod verify;
pub mod wire;

pub use catalog::{
    BrainPlan, Capabilities as RouteCapabilities, CapabilityRole, Catalog, CredentialRef,
    DecisionPlan, DisclosureTier, Endpoint, EnginePresetId, ExchangeKind, MotorPlan, ResolvedRoute,
    RoutePlan, SessionMeter, SpeechPlan, SpendReservation, Tariff, UsageEvent, UsageSink,
    VerificationPlan, WireProtocol,
};
pub use decider::{
    AddressabilityVerdict, ConditionInput, ConditionVerdict, Decider, LocalDecider, NoopDecider,
    RerankFallback, RerankInput, RerankVerdict, RiskEscalation, RiskInput, VerifyFramesInput,
};

pub type Input<T> = BoxStream<'static, T>;
pub type Output<T> = BoxStream<'static, Result<T, ModelError>>;

pub trait Speech: Send + Sync {
    fn open(&self, ctx: Ctx, pcm: Input<Pcm>) -> Output<SpeechEvent>;
}

pub trait Brain: Send + Sync {
    /// A routed provider sets the per-turn budget. Unbound brains use the owner's default.
    fn turn_timeout(&self) -> Option<Duration> {
        None
    }

    /// Called after streams drain on a true session change. A prompt epoch
    /// rotation does not retire the transcript or reset cumulative usage.
    fn retire_session<'a>(&'a self, _session_id: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(std::future::ready(()))
    }

    /// Cumulative usage across completed requests, including retired prompt epochs.
    fn usage(&self) -> brain::Usage {
        brain::Usage::default()
    }

    fn open(&self, ctx: Ctx, input: Input<BrainInput>) -> Output<BrainEvent>;
}

pub trait Motor: Send + Sync {
    fn run(
        &self,
        ctx: Ctx,
        goal: MotorGoal,
        observations: Input<Observation>,
    ) -> Output<MotorEvent>;

    /// A verification showed the last action from this motor did not take
    /// effect. Remember it for this query so the next attempt is not answered
    /// from a cache or with the same wording.
    fn note_ineffective(&self, _query: &str) {}

    /// The action from this motor was confirmed: forget earlier misses.
    fn note_effective(&self, _query: &str) {}
}

pub trait Verify: Send + Sync {
    fn assess(&self, ctx: Ctx, check: Check) -> BoxFuture<'static, Result<Verdict, ModelError>>;
}

/// Reads the owner's cumulative cost immediately before a paid attempt.
#[derive(Clone)]
pub struct BudgetGuard(Arc<dyn Fn() -> bool + Send + Sync>);

impl BudgetGuard {
    pub fn new(check: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self(Arc::new(check))
    }

    pub fn exceeded(&self) -> bool {
        (self.0)()
    }
}

impl fmt::Debug for BudgetGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BudgetGuard")
    }
}

#[derive(Clone, Debug)]
pub struct Ctx {
    pub budget: Option<BudgetGuard>,
    pub memory: crate::config::MemoryConfig,
    pub execution_mode: ExecutionMode,
    /// Owner-stamped ingress metadata. Tool requests never inherit this authority.
    pub command_origin: Option<CommandOrigin>,
    pub session_id: String,
    pub generation_id: u64,
    pub deadline: Instant,
    pub cancellation_token: CancellationToken,
    /// Advisory sink for a streamed tool call whose JSON arguments became
    /// complete mid-stream. The owner may warm a grounding cache from it;
    /// nothing is executed until the accepted batch arrives.
    pub query_preview: Option<QueryPreview>,
}

/// Fires with a descriptive query read from a mid-stream tool call.
#[derive(Clone)]
pub struct QueryPreview {
    query: std::sync::Arc<dyn Fn(&str) + Send + Sync>,
    update: Option<std::sync::Arc<dyn Fn(&Update) + Send + Sync>>,
}

impl QueryPreview {
    pub fn new(f: impl Fn(&str) + Send + Sync + 'static) -> Self {
        Self {
            query: std::sync::Arc::new(f),
            update: None,
        }
    }

    /// The query sink plus a sink for the whole validated `Update` of a
    /// streamed call whose JSON arguments have just closed. The owner uses
    /// the latter to start a risk question ahead of the accepted batch.
    pub fn with_update(
        query: impl Fn(&str) + Send + Sync + 'static,
        update: impl Fn(&Update) + Send + Sync + 'static,
    ) -> Self {
        Self {
            query: std::sync::Arc::new(query),
            update: Some(std::sync::Arc::new(update)),
        }
    }
}

impl std::fmt::Debug for QueryPreview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("QueryPreview")
    }
}

impl Ctx {
    pub fn note_query_preview(&self, query: &str) {
        if let Some(sink) = &self.query_preview {
            (sink.query)(query);
        }
    }

    /// A streamed tool call's JSON arguments are complete and validated: the
    /// update is exactly what the accepted batch will carry.
    pub fn note_update_preview(&self, update: &Update) {
        if let Some(sink) = &self.query_preview
            && let Some(on_update) = &sink.update
        {
            on_update(update);
        }
    }
    fn check_budget(&self) -> Result<(), ModelError> {
        if self.budget.as_ref().is_some_and(BudgetGuard::exceeded) {
            return Err(ModelError::Unavailable(
                "Session spending limit reached".into(),
            ));
        }
        Ok(())
    }
}

/// A live stream can span multiple turns within a generation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TurnAuthority {
    pub session_id: String,
    pub generation_id: u64,
    pub turn_id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ConnectionId(pub u64);

/// Provider call IDs can be reused on another socket or in a later turn.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CallKey {
    pub connection_id: ConnectionId,
    pub turn: TurnAuthority,
    pub call_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OutputId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PlaybackKey {
    pub epoch: brain::history::EpochId,
    pub output_id: OutputId,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaybackPrecision {
    Confirmed,
    Estimated,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UtteranceId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SpeechRevision(pub u64);

impl TurnAuthority {
    /// Turn IDs are local to the opened stream. The first turn is numbered one.
    pub fn first(ctx: &Ctx) -> Self {
        Self {
            session_id: ctx.session_id.clone(),
            generation_id: ctx.generation_id,
            turn_id: 1,
        }
    }

    pub(crate) fn advance(&mut self) {
        self.turn_id += 1;
    }
}

/// Signed mono samples. Capture uses 16 kHz and playback uses 24 kHz.
pub type Pcm = Vec<i16>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpeechEvent {
    Audio(Pcm),
    EmergencyStop,
    Partial(String),
    Final(String),
    SpeechStarted,
    SpeechEnded,
    /// The acoustic wake gate matched one of the configured wake words.
    WakeWord(String),
}

// Bound only while opening one controlled microphone. Its raw stop cue must
// remain pollable even when the owner cannot advance the recognizer stream.
tokio::task_local! {
    pub(crate) static SPEECH_STOP: tokio::sync::mpsc::Sender<Result<SpeechEvent, ModelError>>;
}

#[derive(Clone, Debug)]
pub enum BrainInput {
    /// Owner requests a drain for a mode or memory change. The adapter may
    /// also initiate a drain itself when it reaches an image/context budget.
    FlushEpoch {
        rotation: brain::EpochRotation,
        replacement: Arc<crate::config::EpochSnapshot>,
    },
    /// Owner-side grant after BarrierReady. The adapter must recheck its
    /// socket, epoch and quiescence before swapping. New work revokes readiness.
    RotateEpoch(brain::EpochRotation),
    Text(String),
    Audio(Pcm),
    Observation {
        observation: Observation,
        scene_revision: u64,
    },
    ToolResult {
        command_id: String,
        result: ResultMsg,
    },
    /// A past frame from the control owner's history ring, attached to the
    /// matching tool result for comparison only. It never becomes the current
    /// scene, so acting on its coordinates stays a stale observation.
    Recall {
        command_id: String,
        frame: Arc<image::RgbaImage>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum BrainEvent {
    EpochStarted {
        connection_id: ConnectionId,
        prompt_epoch: brain::history::EpochId,
    },
    /// The adapter has drained responses, pending calls/results, image encodes,
    /// cancellation and terminal usage. Re-offer if the owner is still busy.
    BarrierReady(brain::EpochRotation),
    /// The same observation can be uploaded on multiple connections. Tag the
    /// receipt with the epoch that sent it, even if a new one is already live.
    FrameDelivery {
        epoch: brain::PromptEpoch,
        delivery: crate::frame::FrameDelivery,
    },
    TextDelta(String),
    Audio(Pcm),
    Update {
        envelope: Envelope,
        update: Update,
    },
    ToolWithdrawn {
        command_id: String,
        turn_id: u64,
    },
    Interrupted,
    Finished,
}

/// A point is already grounded in the source observation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    Point(NormPoint),
    Query(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MotorGoal {
    Locate {
        query: Target,
    },
    Click {
        query: Target,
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
    Move {
        query: Target,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimedPointerState {
    /// Time since capture of the associated observation.
    pub offset: Duration,
    pub state: PointerState,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GroundingCandidate {
    pub label: String,
    pub point: NormPoint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<Rect>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MotorEvent {
    Target {
        observation_id: u64,
        point: NormPoint,
        bounds: Option<Rect>,
    },
    Candidates {
        observation_id: u64,
        candidates: Vec<GroundingCandidate>,
    },
    Samples {
        observation_id: u64,
        timed_pointer_states: Vec<TimedPointerState>,
    },
    Finished {
        status: MotorStatus,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotorStatus {
    Completed,
    TargetNotFound,
    Cancelled,
}

#[derive(Clone, Debug)]
pub struct Check {
    pub target_roi: Option<Rect>,
    pub before: Observation,
    pub after: Observation,
    pub expected_effect: String,
    pub stop_condition: Option<String>,
    pub predicate: Option<OsPredicate>,
}

/// A stable 64-bit digest of a piece of text for local predicate comparison
/// (`FocusedTextMatches`). The text itself never leaves the control layer.
pub fn text_digest(text: &str) -> u64 {
    xxhash_rust::xxh3::xxh3_64(text.as_bytes())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OsPredicate {
    FocusChanged,
    WindowTitleContains(String),
    /// Local comparison only. Clipboard contents stay out of the visual request.
    ClipboardMatches {
        expected_digest: u64,
        actual_digest: u64,
    },
    /// Local only: the screen text (active window title, app name or the
    /// focused control's value) contains this text. A hit confirms; a miss
    /// stays uncertain rather than contradicting, so a proof never turns a
    /// working path into a retry. The text never leaves the control layer.
    ScreenTextContains {
        text: String,
    },
    /// Local only: the focused control's text digest matches what typing was
    /// expected to leave there. Equality confirms; inequality stays uncertain.
    FocusedTextMatches {
        expected_digest: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Confirmed { reason: String },
    Contradicted { reason: String },
    Uncertain { reason: String },
}

#[derive(Debug, Error)]
pub enum ModelError {
    #[error("Invalid model configuration: {0}")]
    Config(String),
    #[error("{}", crate::ui_copy::ERR_MISSING_ENV.replacen("{}", .variable, 1).replacen("{}", .profile, 1))]
    MissingEnv { variable: String, profile: String },
    #[error("Model unavailable: {0}")]
    Unavailable(String),
    #[error("Model transport failed: {0}")]
    Transport(String),
    #[error("Invalid model response: {0}")]
    Protocol(String),
    #[error("Model deadline exceeded")]
    DeadlineExceeded,
    #[error("Model request cancelled")]
    Cancelled,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoutingConfig {
    pub routing: Routes,
    #[serde(default)]
    pub profiles: BTreeMap<String, ProfileConfig>,
    /// Optional local pixel-change check in virtual desktop coordinates.
    pub verify_roi: Option<Rect>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Routes {
    pub speech: String,
    pub brain: String,
    pub motor: String,
    pub verify: String,
}

/// Profiles name a credential source. Resolved key values stay in the adapter.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileConfig {
    pub cache: Option<crate::config::ProviderCacheConfig>,
    pub adapter: String,
    pub model: Option<String>,
    pub endpoint: Option<String>,
    pub api_key_env: Option<String>,
    pub thinking: Option<bool>,
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision_max_edge: Option<u32>,
    /// Style and vocabulary hint forwarded to a transcription endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModelCapabilities {
    pub speech_input: bool,
    pub brain_audio_input: bool,
    pub brain_audio_output: bool,
    pub brain_video: bool,
    pub continuous_motor: bool,
    pub visual_verification: bool,
}

#[derive(Clone)]
pub struct ModelBundle {
    pub speech: Arc<dyn Speech>,
    pub brain: Arc<dyn Brain>,
    pub decider: Arc<dyn Decider>,
    pub motor: Arc<dyn Motor>,
    pub verify: Arc<dyn Verify>,
    pub capabilities: ModelCapabilities,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routing_distinguishes_builtin_roles_and_named_profiles() {
        let config: RoutingConfig = toml::from_str(
            r#"
            [routing]
            speech = "disabled"
            brain = "gateway"
            motor = "direct"
            verify = "os"

            [profiles.gateway]
            adapter = "aggregate"
            endpoint = "https://router.example.com/v1"
            api_key_env = "WORKDIVE_ROUTER_KEY"
            "#,
        )
        .unwrap();

        let profile = &config.profiles[&config.routing.brain];
        assert_eq!(profile.adapter, "aggregate");
        assert_eq!(profile.api_key_env.as_deref(), Some("WORKDIVE_ROUTER_KEY"));
        assert_eq!(config.routing.motor, "direct");
    }

    #[test]
    fn profiles_reject_literal_keys() {
        let profile = "adapter = 'aggregate'\napi_key = 'literal'";
        assert!(toml::from_str::<ProfileConfig>(profile).is_err());
    }
}
