//! The only writer of session state. Slow work is polled alongside input and
//! HUD events. A second operation cannot start until the first one has drained.
use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use futures::{StreamExt, future::BoxFuture, stream::BoxStream};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::desktop::{InputEvent, InputKind, InputSource};
use crate::models::{BrainEvent, BrainInput, BudgetGuard, Ctx, Output, Pcm, SpeechEvent};
use crate::overlay::{HudContext, HudCue, HudCueKind, HudPhase, OverlayEvent, PillState, Scene};

use super::{work::Work, *};
use SessionState::*;

pub(super) mod admission;
pub(super) mod authority;
mod dialogue;
use dialogue::{Destination, Dialogue, Microphone, ToolCall, TurnWork, next_work};
mod feedback;
pub(super) mod session;
mod workspace;
use feedback::ActionFeedback;
use session::Step;
pub(super) mod review;
use crate::control::verdict_cache::VerdictCache;
use review::Pending;

const MAX_AUDIO_CHUNKS: usize = 512;
const MAX_AUDIO_SAMPLES: usize = 24_000 * 60;

type Job = BoxFuture<'static, (Work, Completion)>;
type MemoryReloadTask = (
    Reply<()>,
    tokio::task::JoinHandle<Result<crate::config::MemorySnapshot, ControlError>>,
);

enum Completion {
    Prompt(
        ProposalOrigin,
        Option<Reply<()>>,
        Result<BrainInput, ControlError>,
    ),
    Admitted(Destination, Update, Result<AdmissionDecision, ControlError>),
    Proposed(Destination, Result<ResolvedAction, ControlError>),
    Rechecked(ReviewApproval, Result<Gate, ControlError>),
    Submitted(
        Destination,
        Option<ReviewApproval>,
        Option<gate::ActionProgress>,
        bool,
        Result<ResultMsg, ControlError>,
    ),
    Observed(Reply<Observation>, Result<Observation, ControlError>),
    Annotated(
        Destination,
        Result<Vec<OverlayShape>, ControlError>,
        Option<ResultMsg>,
    ),
}

#[derive(PartialEq)]
enum MonitorState {
    Healthy,
    Failed,
    AwaitingPhysicalInput,
}

type Pricing = Arc<dyn Fn(crate::models::brain::Usage) -> Option<u64> + Send + Sync>;

// Bind the selected route only during construction. Concurrent control owners
// may use different providers and must never share a process-wide price.
tokio::task_local! { static ROUTE_PRICING: Pricing; }

impl ControlHandle {
    /// Start with a quote for cumulative Brain usage in micro-USD. Return
    /// None when the active route cannot be priced, including partial usage.
    pub async fn start_with_pricing(
        config: ControlConfig,
        desktop: Arc<dyn DesktopBackend>,
        overlay: Arc<dyn Overlay>,
        audio: Option<Arc<dyn AudioBackend>>,
        models: ModelBundle,
        quote: impl Fn(crate::models::brain::Usage) -> Option<u64> + Send + Sync + 'static,
    ) -> Result<Self, ControlError> {
        ROUTE_PRICING
            .scope(
                Arc::new(quote),
                start_control(config, desktop, overlay, audio, models),
            )
            .await
    }
}

pub(super) struct Owner {
    pub(super) outcomes: broadcast::Sender<ReviewOutcome>,
    budget: Option<BudgetGuard>,
    monitor: MonitorState,
    review_ctrl: bool,
    status: ControlStatus,
    events: broadcast::Sender<SessionEvent>,
    job: Option<Job>,
    last: Option<Observation>,
    client_observation: Option<Observation>,
    capture_request: CaptureRequest,
    token: CancellationToken,
    config: ControlConfig,
    brain_timeout: Duration,
    desktop: Arc<dyn DesktopBackend>,
    overlay: Arc<dyn Overlay>,
    audio: Option<Arc<dyn AudioBackend>>,
    models: ModelBundle,
    shapes: Vec<OverlayShape>,
    last_escape: Option<InputEvent>,
    /// Physical Space is held; repeat events never toggle twice.
    space_down: bool,
    /// The editor was opened from Paused, so leaving it returns to Paused.
    edit_from_paused: bool,
    takeover_until: Option<Instant>,
    progress: gate::ProgressGuard,
    verify_budget: work::VerifyBudget,
    decider_calls_saved: u64,
    bytes_avoided: u64,
    block: Option<block::BlockRun>,
    /// The last scroll that ran (instant or model), for `again` / `a little more`.
    last_scroll: Option<instant::LastScroll>,
    /// Busy-screen state carried across steps: the own-changing region seen on
    /// the previous step and the window identity then; how many verifications
    /// were skipped as noise.
    busy_region: Option<Rect>,
    busy_window: Option<(String, String)>,
    frames_skipped_busy: u64,
    repeats: gate::RepeatGuard,
    pending: Option<Pending>,
    active_command: Option<ToolCall>,
    hud_command: Option<Arc<str>>,
    hud_seq: Arc<AtomicU64>,
    has_partial: bool,
    review_observation: Option<u64>,
    instant_turn: bool,
    /// The running instant command is a browser shortcut (live browser recheck).
    instant_browser: bool,
    command_origin: Option<CommandOrigin>,
    /// Spoken instructions heard while a turn was still running; each is
    /// replayed as the next turn once the current one settles (voice never
    /// interrupts an unfinished task).
    queued_voice: VecDeque<String>,
    /// The acoustic wake gate matched a wake word and opened a command
    /// window; cleared when the window expires or the utterance completes,
    /// so the HUD can show the wake prompt while waiting again.
    wake_open: bool,
    command_acted: bool,
    turn_outcome: CommandOutcome,
    terminal: Option<(Reply<CommandOutcome>, CommandOutcome)>,
    audio_queue: VecDeque<(u64, Pcm)>,
    playing_turn: Option<u64>,
    dialogue: Option<Dialogue>,
    speech: Option<Microphone>,
    playback: Option<BoxFuture<'static, Result<(), AudioError>>>,
    runtime: ControlRuntime,
    muted: bool,
    authority: authority::Authority,
    voice_grant: Option<GrantLease>,
    memory_reload_task: Option<MemoryReloadTask>,
    pending_memory: Option<crate::config::MemorySnapshot>,
    local_locale: crate::i18n::Locale,
    local_skin: crate::config::SkinId,
    local_anchor: crate::config::HudAnchor,
    local_position: Option<crate::config::HudPosition>,
    local_style: crate::config::HudStyle,
    turn: Option<session::Turn>,
    turn_id: u64,
    /// Desktop actions already executed in the current turn; step 2+ may
    /// switch to `burst_pacing`.
    turn_step: u32,
    /// Next queued visual click, kept current by the dialogue as steps are
    /// queued and withdrawn. A running step reads it at verification time to
    /// prefetch the locate for its follower.
    next_locate: Arc<std::sync::Mutex<Option<Target>>>,
    dry_run_steps: Vec<Step>,
    last_usage: crate::models::brain::Usage,
    active_step: Option<Step>,
    /// Fired on physical input or new speech so `WaitOn::Step` / `WaitOn::User`
    /// waits end as soon as the operator acts.
    wake: Arc<tokio::sync::Notify>,
    /// Recent frames (captured_at, image) for `look_back`. Bounded to 60 s
    /// and a fixed ring so memory stays small.
    frame_history: std::collections::VecDeque<(Instant, Arc<image::RgbaImage>)>,
    /// A look_back frame to attach to the next tool result for this command id.
    pending_recall: Option<(String, Arc<image::RgbaImage>)>,
    /// Count of physical events so far, so a wait started after a physical
    /// event does not immediately wake on it.
    physical_seq: u64,
    /// Editable-focus evidence the current block's first text step read from
    /// the screen; later steps of a fast block reuse it instead of capturing.
    block_focus: Option<bool>,
    /// Dated workspace session directory for the running task (if enabled).
    workspace: Option<std::path::PathBuf>,
    /// Accumulated assistant reply text of the running turn.
    workspace_reply: String,
    /// Background frame sampler (screen-change signal only). Started on
    /// entering Running when `frame_stream` is on and dropped on leaving.
    pump: Option<pump::FramePump>,
    /// The view `Work` reads to wait on that sampler.
    pump_view: pump::PumpView,
    /// Risk questions started from streamed previews, keyed by observation
    /// id + action digest. Admission reuses an `Allow` answer for the exact
    /// same question on the same frame.
    verdicts: VerdictCache,
    /// Every typed or spoken command accepted by this session, newest last.
    session_log: crate::session_log::SessionLog,
}

/// Whether a streamed action can be risk-prefetched. Only actions whose
/// risk question depends on the action alone qualify: a point click reads the
/// freshly captured frame and text entry reads the editable focus, so both
/// always run the normal admission path.
fn prefetchable(update: &Update) -> bool {
    matches!(
        update,
        Update::Ready(
            Action::Key { .. }
                | Action::Move { .. }
                | Action::Scroll { .. }
                | Action::Click {
                    target: Target::Query(_),
                    ..
                }
        ) | Update::SemanticAction { .. }
    )
}

impl Owner {
    pub(super) fn new(
        config: ControlConfig,
        desktop: Arc<dyn DesktopBackend>,
        overlay: Arc<dyn Overlay>,
        audio: Option<Arc<dyn AudioBackend>>,
        models: ModelBundle,
        runtime: ControlRuntime,
    ) -> Self {
        let events = broadcast::channel(256).0;
        let session_log_path = config.session_log_path.clone();
        let mut owner = Self {
            outcomes: broadcast::channel(16).0,
            budget: None,
            monitor: MonitorState::Healthy,
            review_ctrl: false,
            events,
            status: ControlStatus {
                session_id: Uuid::new_v4().to_string(),
                generation_id: 1,
                scene_revision: 0,
                observation_id: None,
                next_seq: 1,
                state: Ready,
                review_id: None,
                execution_epoch: ExecutionEpoch(1),
                grant_owner: None,
                pause_error: None,
                permission_needed: false,
                task_name: None,
                task_lasting: false,
            },
            token: CancellationToken::new(),
            job: None,
            last: None,
            client_observation: None,
            capture_request: config.capture.clone(),
            brain_timeout: models.brain.turn_timeout().unwrap_or(config.model_timeout),
            config,
            desktop,
            overlay,
            audio,
            models,
            shapes: Vec::new(),
            last_escape: None,
            space_down: false,
            edit_from_paused: false,
            takeover_until: None,
            progress: gate::ProgressGuard::default(),
            verify_budget: work::VerifyBudget::default(),
            decider_calls_saved: 0,
            bytes_avoided: 0,
            block: None,
            last_scroll: None,
            busy_region: None,
            busy_window: None,
            frames_skipped_busy: 0,
            repeats: gate::RepeatGuard::default(),
            pending: None,
            active_command: None,
            hud_command: None,
            hud_seq: Arc::default(),
            has_partial: false,
            review_observation: None,
            instant_turn: false,
            instant_browser: false,
            command_origin: None,
            queued_voice: VecDeque::new(),
            wake_open: false,
            command_acted: false,
            turn_outcome: CommandOutcome::Completed,
            terminal: None,
            audio_queue: VecDeque::new(),
            playing_turn: None,
            dialogue: None,
            speech: None,
            playback: None,
            runtime,
            muted: false,
            authority: authority::Authority::new(),
            voice_grant: None,
            memory_reload_task: None,
            pending_memory: None,
            local_locale: crate::i18n::Locale::default(),
            local_skin: crate::config::SkinId::default(),
            local_anchor: crate::config::HudAnchor::default(),
            local_position: None,
            local_style: crate::config::HudStyle::default(),
            turn: None,
            turn_id: 0,
            turn_step: 0,
            next_locate: Arc::new(std::sync::Mutex::new(None)),
            dry_run_steps: Vec::new(),
            last_usage: crate::models::brain::Usage::default(),
            active_step: None,
            wake: Arc::new(tokio::sync::Notify::new()),
            frame_history: std::collections::VecDeque::new(),
            pending_recall: None,
            physical_seq: 0,
            block_focus: None,
            workspace: None,
            workspace_reply: String::new(),
            pump: None,
            pump_view: pump::PumpView::default(),
            verdicts: VerdictCache::default(),
            session_log: crate::session_log::SessionLog::open(session_log_path),
        };
        // A bound session meter checks each route at dispatch, including its FreeLocal exemption.
        owner.budget = owner.make_budget();
        owner
    }

    fn spending_limit_reached(&self) -> bool {
        self.budget.as_ref().is_some_and(BudgetGuard::exceeded)
    }

    /// A bound session meter checks each route at dispatch, including its
    /// FreeLocal exemption. The guard tracks the currently bound Brain.
    fn make_budget(&self) -> Option<BudgetGuard> {
        let limit = self
            .config
            .max_session_micro_usd
            .filter(|_| self.runtime.session_meter.is_none())?;
        let pricing = self
            .runtime
            .pricing
            .clone()
            .or_else(|| ROUTE_PRICING.try_with(Arc::clone).ok());
        let brain = self.models.brain.clone();
        let events = self.events.clone();
        let spent = Mutex::new((0_u64, 0_u64));
        let warned = AtomicBool::new(false);
        Some(BudgetGuard::new(move || {
            let (retired_base, current_meter) = &mut *spent.lock().unwrap();
            if let Some(total) = pricing.as_ref().and_then(|price| price(brain.usage())) {
                // A lower cumulative quote starts a new meter after retirement.
                if total < *current_meter {
                    *retired_base = retired_base.saturating_add(*current_meter);
                }
                *current_meter = total;
            } else if limit != 0 && !warned.swap(true, Ordering::Relaxed) {
                let _ = events.send(SessionEvent::Error(
                    "Brain pricing unavailable. The session spending limit cannot be verified."
                        .into(),
                ));
            }
            retired_base.saturating_add(*current_meter) >= limit
        }))
    }

    pub(super) async fn run(
        mut self,
        mut controls: mpsc::Receiver<Control>,
        mut requests: mpsc::Receiver<Request>,
        mut inputs: BoxStream<'static, Result<InputEvent, DesktopError>>,
        hud: BoxStream<'static, Result<OverlayEvent, OverlayError>>,
    ) {
        let mut hud = hud.fuse();
        let mut panel = self.overlay.panel_actions().fuse();
        let mut tray_actions = self
            .runtime
            .tray
            .as_ref()
            .map(|tray| tray.actions())
            .unwrap_or_else(|| Box::pin(futures::stream::pending()))
            .fuse();
        let mut tray_avail = match self.runtime.tray.as_ref() {
            Some(tray) => {
                let mut rx = tray.availability();
                self.overlay.set_tray_availability(*rx.borrow_and_update());
                rx
            }
            None => tokio::sync::watch::channel(crate::tray::TrayAvailability::Unavailable).1,
        };
        let mut watch_tray = self.runtime.tray.is_some();
        self.overlay.set_motion_trail(self.config.motion_trail);
        let mut state = self.status.state;
        loop {
            // Arm before testing idle so the last read cannot fall between
            // the idle check and registration of the receiver wakeup.
            let feedback_wakeup = self.dialogue.as_ref().and_then(Dialogue::feedback_wakeup);
            let draining_audio = self.finish_if_idle().await;
            if state != self.status.state {
                state = self.status.state;
                let _ = self.events.send(SessionEvent::State(state));
                self.refresh_local_panel();
            }
            self.sync_pump();
            let deadline = match &self.pending {
                // Preparation has its own cancellable work deadline. Neither the
                // turn timer nor the review timer runs while the card is drawing.
                Some(review) => review.pin.as_ref().map(|_| review.prompt.deadline),
                None => self.dialogue.as_ref().and_then(|brain| brain.deadline),
            };
            let backlogged = self.dialogue.as_ref().and_then(Dialogue::backlogged);
            let has_pending = self.pending.is_some();
            let can_request = self.job.is_none();
            let has_work = self.has_work();
            tokio::select! {
                biased;
                _ = async { tokio::time::sleep_until(deadline.unwrap()).await }, if deadline.is_some() => {
                    if has_pending {
                        // The desktop confirmation window closed unconfirmed.
                        self.pause_with_error("Confirmation expired. The action was cancelled.").await;
                    } else {
                        // A model turn timeout is a model failure, never a pause.
                        self.model_turn_failed(ModelError::DeadlineExceeded).await;
                    }
                }
                input = inputs.next(), if self.monitor != MonitorState::Failed => match input {
                    Some(Ok(event)) => {
                        if self.monitor == MonitorState::AwaitingPhysicalInput
                            && event.source == InputSource::Physical
                            && self.intervention_available()
                        {
                            self.monitor = MonitorState::Healthy;
                        }
                        self.input(event).await;
                    }
                    failure => {
                        self.monitor = MonitorState::Failed;
                        let reason = failure.and_then(Result::err).map_or_else(|| "disconnected".into(), |e| e.to_string());
                        // A missing Input Monitoring grant is the usual cause;
                        // the panel turns this flag into a System Settings link.
                        self.status.permission_needed = !self.desktop.capabilities().physical_input_monitoring;
                        self.pause_with_error(format!("Physical input monitor unavailable: {reason}")).await;
                    }
                },
                Some(event) = hud.next() => match event {
                    Ok(event) => self.overlay_event(event, &mut inputs).await,
                    Err(_) => { let _ = self.interrupt(Terminated).await; }
                },
                control = controls.recv() => match control {
                    Some(control) => self.control(control, &mut inputs).await,
                    None => break,
                },
                Some(action) = panel.next(), if self.runtime.handle_panel_locally => {
                    self.handle_panel_action(action).await;
                }
                Some(action) = tray_actions.next(), if self.runtime.handle_panel_locally => {
                    self.handle_panel_action(action).await;
                }
                res = tray_avail.changed(), if watch_tray && self.runtime.handle_panel_locally => match res {
                    Ok(()) => self.overlay.set_tray_availability(*tray_avail.borrow_and_update()),
                    Err(_) => watch_tray = false,
                },
                work = next_work(
                    &mut self.dialogue,
                    &mut self.playback,
                    &mut self.job,
                    &mut self.speech,
                    has_pending,
                    self.status.state,
                ), if has_work => match work {
                    TurnWork::Dialogue(event) => self.brain_event(event).await,
                    TurnWork::Playback(Ok(())) => {
                        // The sink can still hold samples after submission completes.
                        self.playback = None;
                        self.start_playback();
                    }
                    TurnWork::Playback(Err(error)) => {
                        self.clear_playback();
                        self.pause_with_error(error).await;
                    }
                    TurnWork::Job(work, completion) => {
                        let work = *work;
                        self.record_work(&work);
                        self.job = None;
                        self.active_command = None;
                        self.review_observation = match completion {
                            Completion::Admitted(_, _, Ok(AdmissionDecision::Review { .. }))
                                if self.overlay.supports_confirmation() =>
                            {
                                self.status.observation_id
                            }
                            Completion::Proposed(..) | Completion::Rechecked(..) => {
                                self.review_observation
                            }
                            _ => None,
                        };
                        if let Completion::Observed(reply, Err(error)) = completion {
                            let _ = reply.send(Err(error));
                            continue;
                        }
                        if let Some(frame) = &work.last {
                            self.progress.captured(frame);
                        }
                        if matches!(completion, Completion::Observed(..))
                            && let Some(previous) = self.client_observation.as_ref().or(self.last.as_ref())
                            && let Some(current) = work.last.as_ref()
                        {
                            self.progress.observe(previous, current);
                        }
                        if work.client_frame {
                            self.remember_frame(work.last.as_ref());
                            self.client_observation = work.last;
                            if self.dialogue.is_none() {
                                self.status.observation_id = self.client_id();
                            }
                        } else {
                            self.remember_frame(work.last.as_ref());
                            self.last = work.last;
                            self.capture_request = work.capture_request;
                            self.status.observation_id = self.last.as_ref().map(|o| o.observation_id);
                            self.client_observation = None;
                            // A new frame makes every earlier risk question
                            // unreachable: drop those prefetches now.
                            self.verdicts.clear();
                        }
                        match (work.marker, completion) {
                            (Some(marker), Completion::Submitted(reply, None, None, _, Ok(receipt))) => {
                                // Motor-generated annotations did not pass through submit.
                                match ControlValidation::shape(&marker) {
                                    Ok(()) => self.annotate(reply, vec![marker], Some(receipt)),
                                    Err(error) => self.finish_step(reply, None, Err(error)),
                                }
                            }
                            (_, completion) => self.complete(completion).await,
                        }
                    }
                    TurnWork::Speech(speech) => self.speech_event(speech).await,
                },
                _ = async { feedback_wakeup.unwrap().await }, if feedback_wakeup.is_some() => {}
                permit = async { backlogged.as_ref().unwrap().reserve().await }, if backlogged.is_some() => {
                    // Release the reservation before the sole producer drains feedback first.
                    drop(permit);
                    self.dialogue.as_mut().unwrap().flush_input();
                }
                request = requests.recv(), if can_request => match request {
                    Some(Request::Submit(queued_at, owner, envelope, update, reply)) => {
                        let grant = match owner.filter(|_| self.authority.is_active()) {
                            Some(owner) => {
                                match self.authority.acquire(owner, None, Instant::now().into()) {
                                    Ok(lease) => Some(lease),
                                    Err(holder) => {
                                        let _ = reply.send(Err(ControlError::Busy(holder)));
                                        continue;
                                    }
                                }
                            }
                            None => None,
                        };
                        let reply = Destination {
                            queued: queued_at.elapsed(),
                            grant,
                            caller: Some(reply),
                            ..Destination::new(self.proposal_origin())
                        };
                        self.submit(envelope, update, reply).await;
                    }
                    Some(Request::Observe(request, roi, reply)) => {
                        if blocked(self.status.state) {
                            let _ = reply.send(Err(ControlError::Blocked(self.status.state)));
                            continue;
                        }
                        let mut work = self.client_work();
                        self.job = Some(Box::pin(async move {
                            let result = work.capture(request).await.and_then(|frame| {
                                let bounds = frame.bounds;
                                if let Some(roi) = roi
                                    && (roi.width == 0 || roi.height == 0
                                        || !bounds.contains(roi.x, roi.y)
                                        || roi.width > bounds.width - roi.x.abs_diff(bounds.x)
                                        || roi.height > bounds.height - roi.y.abs_diff(bounds.y))
                                {
                                    return Err(ControlError::InvalidRoi {
                                        monitor_id: work.capture_request.monitor_id.take(),
                                        bounds,
                                    });
                                }
                                Ok(frame)
                            });
                            (work, Completion::Observed(reply, result))
                        }));
                    }
                    None => break,
                },
                reloaded = async { (&mut self.memory_reload_task.as_mut().unwrap().1).await }, if self.memory_reload_task.is_some() => {
                    let (reply, _) = self.memory_reload_task.take().unwrap();
                    let result = if self.status.state == Reviewing {
                        Err(ControlError::Blocked(Reviewing))
                    } else {
                        match reloaded {
                            Ok(Ok(snapshot)) => {
                                self.apply_memory_snapshot(snapshot);
                                Ok(())
                            }
                            Ok(Err(error)) => Err(error),
                            Err(_) => Err(ControlError::InvalidRequest("Memory loader unavailable".into())),
                        }
                    };
                    let _ = reply.send(result);
                }
                _ = tokio::time::sleep(Duration::from_millis(50)), if draining_audio => {}
            }
        }
        let _ = self.interrupt(Terminated).await;
    }

    async fn control(
        &mut self,
        control: Control,
        inputs: &mut BoxStream<'static, Result<InputEvent, DesktopError>>,
    ) {
        match control {
            Control::Cancel(id, reply) => {
                let _ = reply.send(self.cancel_review(id).await);
            }
            Control::Status(reply) => {
                let status = self.status_snapshot();
                let _ = reply.send(Ok(status));
            }
            Control::ClientStatus(reply) => {
                let mut status = self.status_snapshot();
                if self.dialogue.is_some() || self.client_observation.is_some() {
                    status.observation_id = self.client_id();
                }
                let _ = reply.send(Ok(status));
            }
            Control::AcquireGrant(owner, ttl, reply) => {
                let result = if !self.authority.is_active() {
                    Err(ControlError::Blocked(self.status.state))
                } else {
                    self.require_monitor()
                        .map(|()| self.authority.acquire(owner, ttl, Instant::now().into()))
                };
                let _ = reply.send(result);
            }
            Control::ReleaseGrant(id, reply) => {
                self.authority.release(id);
                if let Some(reply) = reply {
                    let _ = reply.send(Ok(()));
                }
            }
            Control::Subscribe(reply) => {
                let _ = reply.send(Ok(self.events.subscribe()));
            }
            Control::Stop(reply) => {
                let _ = reply.send(self.interrupt(Terminated).await);
            }
            Control::BeginEdit(reply) => {
                let _ = reply.send(self.begin_edit().await);
            }
            Control::ReconnectMonitor(reply) => {
                if self.monitor == MonitorState::Failed {
                    *inputs = self.desktop.events();
                    self.monitor = MonitorState::AwaitingPhysicalInput;
                }
                let _ = reply.send(Ok(()));
            }
            Control::Resume(reply) => {
                let _ = reply.send(self.resume().await);
            }
            Control::Interrupt(envelope, update, reply) => {
                let destination = Destination {
                    caller: Some(reply),
                    ..Destination::new(self.proposal_origin())
                };
                self.submit(envelope, update, destination).await;
            }
            Control::Command(origin, text, reply) => self.command(origin, text, Some(reply)).await,
            Control::ResetSession(reason, reply) => {
                let _ = reply.send(self.reset_session(reason).await);
            }
            Control::SessionLog(reply) => {
                let _ = reply.send(Ok(self.session_log.entries()));
            }
            Control::ClearSessionLog(reply) => {
                let _ = reply.send(Ok(self.session_log.clear()));
                self.refresh_local_panel();
            }
            Control::Pause(reply) => {
                let result = if self.status.state == Terminated {
                    Err(ControlError::Blocked(Terminated))
                } else {
                    self.interrupt(Paused).await
                };
                let _ = reply.send(result);
            }
            Control::SetExecutionMode(mode, reply) => {
                let result = self.apply_execution_mode(mode).await;
                self.refresh_local_panel();
                let _ = reply.send(result);
            }
            Control::SetPacing(pacing, reply) => {
                self.config.pacing = pacing;
                self.refresh_local_panel();
                let _ = reply.send(Ok(()));
            }
            Control::SetMotionTrail(enabled, reply) => {
                self.config.motion_trail = enabled;
                self.overlay.set_motion_trail(enabled);
                self.refresh_local_panel();
                let _ = reply.send(Ok(()));
            }
            Control::SetMuted(muted, reply) => {
                self.set_muted(muted).await;
                self.refresh_local_panel();
                let _ = reply.send(Ok(()));
            }
            Control::ReloadMemory(reply) => {
                if self.status.state == Reviewing {
                    let _ = reply.send(Err(ControlError::Blocked(Reviewing)));
                } else if !self.config.memory.enabled {
                    let _ = reply.send(Ok(()));
                } else if self.memory_reload_task.is_some() {
                    let _ = reply.send(Err(ControlError::Blocked(self.status.state)));
                } else {
                    let profile = self.config.memory.profile.clone();
                    let handle = tokio::task::spawn_blocking(move || {
                        let root = crate::config::default_config_dir().ok_or_else(|| {
                            ControlError::InvalidRequest("Home directory unavailable".into())
                        })?;
                        crate::config::MemoryStore::new(root, &profile)
                            .map_err(|e| ControlError::InvalidRequest(e.to_string()))?
                            .load()
                            .map_err(|e| ControlError::InvalidRequest(e.to_string()))
                    });
                    self.memory_reload_task = Some((reply, handle));
                }
            }
            Control::RebindModels(reply) => {
                let result = self.rebind_models().await;
                if result.is_ok() {
                    self.refresh_local_panel();
                }
                let _ = reply.send(result);
            }
        }
    }

    /// Swap in the models built from the configuration on disk. An open
    /// dialogue or microphone still holds the old adapters, so both are
    /// retired and a quiet session re-listens with the new speech model.
    async fn rebind_models(&mut self) -> Result<(), ControlError> {
        let Some(rebind) = self.runtime.rebind_models.clone() else {
            return Ok(());
        };
        // A live turn or review holds an adapter and a grant mid-flight;
        // swapping it out would strand both. Paused, stopped and editing
        // sessions already have no adapters, so they may rebind and pick the
        // new models up on resume.
        if matches!(self.status.state, Running | Reviewing) {
            return Err(ControlError::Blocked(self.status.state));
        }
        let ReboundModels {
            models,
            pricing,
            telemetry,
        } = rebind()?;
        // Retire the current microphone and dialogue before dropping the old
        // adapters; the new speech model opens a fresh microphone below.
        self.retire_generation();
        self.last_usage = crate::models::brain::Usage::default();
        self.brain_timeout = models
            .brain
            .turn_timeout()
            .unwrap_or(self.config.model_timeout);
        if let Some(pricing) = pricing {
            self.runtime.pricing = Some(pricing);
        }
        if let Some(telemetry) = telemetry {
            self.runtime.telemetry = Some(telemetry);
        }
        self.models = models;
        self.budget = self.make_budget();
        let quiet = matches!(self.status.state, Ready | Listening);
        if self.status.state == Listening {
            self.status.state = Ready;
        }
        if self.status.state == Ready {
            self.listen();
        }
        if quiet && let Err(error) = self.present().await {
            self.report_error(error);
        }
        Ok(())
    }

    async fn overlay_event(
        &mut self,
        event: OverlayEvent,
        inputs: &mut BoxStream<'static, Result<InputEvent, DesktopError>>,
    ) {
        // The HUD's own animation must not read as a screen change: pause the
        // background sampler for a moment on any HUD interaction.
        self.pump_view.hud_pause();
        match event {
            // The trailing HUD button is a toggle: Pause while active, Play
            // while paused. Pausing cancels the turn and stops listening.
            OverlayEvent::PauseClicked => {
                if !matches!(self.status.state, Paused | Terminated) {
                    let _ = self.interrupt(Paused).await;
                }
            }
            OverlayEvent::BeginEdit => {
                let _ = self.begin_edit().await;
            }
            OverlayEvent::CancelEdit => {
                // Leaving the editor goes back to voice input, not to Paused.
                if self.status.state == Editing {
                    self.leave_edit().await;
                }
            }
            // The microphone button returns to voice input and resumes listening.
            OverlayEvent::VoiceClicked => self.leave_edit().await,
            OverlayEvent::ResumeClicked => {
                if self.monitor == MonitorState::Failed {
                    *inputs = self.desktop.events();
                    self.monitor = MonitorState::AwaitingPhysicalInput;
                    return;
                }
                // Play resumes from Paused. Editing is left only by its own
                // CancelEdit/Voice path, so a stray Play click is ignored.
                if self.status.state == Paused {
                    let _ = self.resume().await;
                }
            }
            OverlayEvent::ConfirmClicked(click) => {
                if click.verified_origin
                    && self.overlay.supports_confirmation()
                    && self.intervention_available()
                    && self.pending.as_ref().is_none_or(|pending| {
                        pending.prompt.presentation_id == click.presentation_id
                    })
                {
                    self.activate_review(click.review_id, ReviewOrigin::PhysicalHud)
                        .await;
                }
            }
            OverlayEvent::CancelClicked(id) => {
                let _ = self.cancel_review(id).await;
            }
            // Only the pending ACP request may consume this event. It can never
            // activate a desktop review, even if both UI identifiers coincide.
            OverlayEvent::AgentPermissionDecided { .. } => {}
            OverlayEvent::SubmitCommand(text) => {
                // Only an explicit commit from the local editor can resume editing.
                if self.status.state == Editing {
                    match self.resume().await {
                        Ok(()) => self.command(CommandOrigin::LocalText, text, None).await,
                        Err(error) => self.report_error(error),
                    }
                }
            }
        }
    }

    async fn input(&mut self, event: InputEvent) {
        if event.source == InputSource::Synthetic {
            return;
        }
        self.physical_seq = self.physical_seq.saturating_add(1);
        self.wake.notify_waiters();
        // Physical events can queue while a local speech interruption drains.
        let running = self.status.state == Running
            || (matches!(self.status.state, Ready | Listening)
                && self.authority.current_owner().is_some())
            || self.job.is_some() && self.pending.is_none()
            || (self.status.state == Listening
                && self.takeover_until.is_some_and(|until| event.at <= until));
        // Space toggles Pause/Play. It is handled before takeover so holding
        // it does not count as incidental pointer traffic.
        if let InputKind::Key { ref key, pressed } = event.kind
            && (key.eq_ignore_ascii_case("Space") || key == " ")
        {
            if pressed {
                if !self.space_down {
                    self.space_down = true;
                    self.toggle_pause().await;
                }
            } else {
                self.space_down = false;
            }
            return;
        }
        let takeover = match event.kind {
            InputKind::Key {
                ref key,
                pressed: true,
            } if key.eq_ignore_ascii_case("Escape") || key.eq_ignore_ascii_case("Esc") => {
                if self
                    .last_escape
                    .as_ref()
                    .and_then(|last| event.interval_since(last))
                    .is_some_and(|gap| gap <= DOUBLE_ESCAPE_WINDOW)
                {
                    self.last_escape = None;
                    let _ = self.interrupt(Terminated).await;
                    return;
                }
                self.last_escape = Some(event);
                // The macOS editor owns Escape in Editing: it cancels a
                // composition first and only then emits CancelEdit. Other
                // editors ignore (or don't consume) it, so fall through and
                // pause as before.
                if self.status.state == Editing && self.overlay.handles_edit_escape() {
                    return;
                }
                if !matches!(self.status.state, Paused | Terminated) {
                    let _ = self.interrupt(Paused).await;
                }
                return;
            }
            InputKind::Key { key, pressed } if self.status.state == Reviewing => {
                match key.to_ascii_lowercase().as_str() {
                    "ctrl" | "control" | "control_l" | "control_r" => {
                        self.review_ctrl = pressed && self.job.is_none();
                        return;
                    }
                    "enter" | "return" | "ctrl+enter"
                        if pressed
                            && (self.review_ctrl || key.eq_ignore_ascii_case("ctrl+enter")) =>
                    {
                        self.review_ctrl = false;
                        self.activate_review(
                            self.status.review_id.unwrap(),
                            ReviewOrigin::PhysicalShortcut,
                        )
                        .await;
                        return;
                    }
                    _ => pressed,
                }
            }
            InputKind::Key { pressed, .. } => pressed,
            // The user must be able to move the pointer to a trusted decision.
            InputKind::Motion { dx, dy } => {
                running
                    && dx.hypot(dy) > self.config.deadband_px
                    && self.overlay.active_trusted().is_none()
            }
            InputKind::Button {
                pressed,
                on_overlay,
                ..
            } => pressed && !on_overlay,
            InputKind::Scroll { delta } => delta != 0,
        };
        // Incidental input must not interrupt a running turn by default; the
        // operator can opt back into takeover, and Escape/Stop always work.
        if takeover && self.config.takeover_pauses && (running || self.status.state == Reviewing) {
            let _ = self.interrupt(Paused).await;
        }
    }

    /// Pause while active, resume while paused, ignore elsewhere. Pausing
    /// stops accepting voice; resuming opens the microphone again.
    async fn toggle_pause(&mut self) {
        match self.status.state {
            Paused => {
                let _ = self.resume().await;
            }
            Ready | Listening | Running => {
                let _ = self.interrupt(Paused).await;
            }
            Editing | Reviewing | Terminated => {}
        }
    }

    /// Keep the background sampler alive exactly while a session is active:
    /// `Running` with `frame_stream = "auto"` runs it; every other state (and
    /// `off`) drops it, so no capture happens while idle, paused, editing or
    /// showing a review card.
    fn sync_pump(&mut self) {
        let want = self.config.frame_stream
            && self.status.state == Running
            && self.desktop.capabilities().capture;
        match (want, self.pump.is_some()) {
            (true, false) => {
                let pump = pump::FramePump::start(
                    self.desktop.clone(),
                    self.capture_request.clone(),
                    self.token.child_token(),
                    &self.pump_view,
                );
                self.pump = Some(pump);
            }
            (false, true) => {
                // Dropping the handle cancels the task and clears the view.
                self.pump = None;
            }
            _ => {}
        }
    }

    pub(super) fn refresh_local_panel(&self) {
        if !self.runtime.handle_panel_locally {
            return;
        }
        let settings = crate::daemon::RuntimeSettings {
            revision: 0,
            mode: self.config.execution_mode,
            pacing: self.config.pacing,
            motion_trail: self.config.motion_trail,
            skin: self.local_skin.clone(),
            locale: self.local_locale,
            hud_anchor: self.local_anchor,
            hud_position: self.local_position,
            hud_style: self.local_style,
            muted: self.muted,
        };
        let panel = crate::overlay::panel::QuickPanel {
            session_state: Some(self.status.state),
            pause_error: self.status.pause_error.clone(),
            permission_needed: self.status.permission_needed,
            transcript: self.transcript(),
            session_log: self.session_log.entries(),
            settings,
            ..Default::default()
        };
        if let Some(tray) = &self.runtime.tray {
            let _ = tray.update(panel.clone());
        }
        self.overlay.set_quick_panel(panel);
    }

    /// What the panel and tray quote as the last utterance. The HUD drops the
    /// transcript after its hold; the panel clears it when the status leaves
    /// the phrase, or when the turn gave way to an editor or a card.
    fn transcript(&self) -> Option<String> {
        let live = matches!(self.status.state, Ready | Listening | Running | Paused);
        if self.muted || !live {
            return None;
        }
        let shown = match self.status.state {
            Ready => PillState::Ready,
            Listening => PillState::Listening,
            Running => PillState::Running,
            Paused => PillState::Paused,
            Editing => PillState::Editing,
            Reviewing => PillState::Reviewing(self.pending.as_ref()?.prompt.clone()),
            Terminated => PillState::Terminated,
        };
        if self.overlay.presentation_slot().occupied() {
            return None;
        }
        self.overlay.transcript_summary(&shown)
    }

    async fn handle_panel_action(&mut self, action: crate::overlay::panel::PanelAction) {
        use crate::overlay::panel::PanelAction::*;
        match action {
            TogglePanel => {
                self.overlay.toggle_quick_panel();
                return;
            }
            Pause => {
                if self.status.state != Terminated {
                    let _ = self.interrupt(Paused).await;
                }
            }
            StartRecording | StopRecording => return,
            ClearSessionLog => {
                let _ = self.session_log.clear();
            }
            Resume => {
                let _ = self.resume().await;
            }
            Stop | Quit => {
                let _ = self.interrupt(Terminated).await;
            }
            ToggleMute => {
                self.set_muted(!self.muted).await;
            }
            SetMode(mode) => {
                let _ = self.apply_execution_mode(mode).await;
            }
            SetPacing(pacing) => {
                self.config.pacing = pacing;
            }
            SetLocale(locale) => {
                self.local_locale = locale;
                self.overlay.set_locale(locale);
            }
            SetHudAnchor(anchor) => {
                self.local_anchor = anchor;
                self.local_position = None;
                self.overlay.set_hud_anchor(anchor);
                self.overlay.set_hud_position(None);
            }
            SetHudPosition(position) => {
                self.local_position = Some(position);
                self.overlay.set_hud_position(Some(position));
            }
            SetHudStyle(style) => {
                self.local_style = style;
                self.overlay.set_hud_style(style);
            }
            SelectSkin(skin) => {
                self.local_skin = skin.clone();
                self.overlay.set_skin(skin);
            }
            ResetSession => {
                let _ = self.reset_session(SessionResetReason::UserRequested).await;
            }
            OpenInputMonitoring => {
                // `open ... .status()` waits for the settings app.
                tokio::task::spawn_blocking(|| {
                    crate::permissions::open_settings(
                        crate::permissions::SystemPermission::InputMonitoring,
                    );
                });
                return;
            }
            OpenSettings => {
                // Daemon-routed panels go through DaemonServer::panel_action;
                // a standalone owner has no host to raise the window from.
                return;
            }
            ShowAgentPermission | ReplayHistory { .. } | OpenConsole | SetModel(..) => return,
        }
        self.refresh_local_panel();
    }

    pub(super) fn present(&self) -> BoxFuture<'_, Result<(), OverlayError>> {
        self.overlay.present_hud(self.scene(), self.hud_context())
    }

    /// Redraw the HUD with the current scene/context without surfacing errors.
    async fn present_hud_quiet(&mut self) {
        if let Err(error) = self
            .overlay
            .present_hud(self.scene(), self.hud_context())
            .await
        {
            self.report_error(error);
        }
    }

    /// Keep a short in-memory ring of recent frames for `look_back`. Bounded
    /// by wall time (60 s) and count so memory stays small; unchanged frames
    /// already in the ring are not duplicated.
    fn remember_frame(&mut self, frame: Option<&Observation>) {
        let Some(frame) = frame else { return };
        let now = Instant::now();
        let oldest = now.checked_sub(Duration::from_secs(60));
        while let Some((at, _)) = self.frame_history.front() {
            if oldest.is_some_and(|cutoff| *at < cutoff) {
                self.frame_history.pop_front();
            } else {
                break;
            }
        }
        const MAX_FRAMES: usize = 64;
        if self.frame_history.len() >= MAX_FRAMES {
            self.frame_history.pop_front();
        }
        self.frame_history
            .push_back((frame.captured_at, frame.frame.clone()));
    }

    /// The frame captured closest to `seconds_ago` before `now`.
    fn frame_about(&self, seconds_ago: u64) -> Option<Arc<image::RgbaImage>> {
        let target = Instant::now().checked_sub(Duration::from_secs(seconds_ago))?;
        self.frame_history
            .iter()
            .min_by_key(|(at, _)| {
                at.checked_duration_since(target)
                    .or_else(|| target.checked_duration_since(*at))
                    .unwrap_or_default()
            })
            .map(|(_, image)| image.clone())
    }

    fn hud_context(&self) -> HudContext {
        HudContext {
            generation_id: self.status.generation_id,
            command: self.hud_command.clone(),
            // Voice-committed turns keep the listening presentation on the
            // HUD: spoken text + bouncing bars, never Thinking/Running.
            voice: matches!(
                self.command_origin,
                Some(crate::control::CommandOrigin::CommittedSpeech)
            ),
            error: (self.status.state == Paused)
                .then(|| self.status.pause_error.as_deref().map(Arc::from))
                .flatten(),
            task: self.status.task_name.as_deref().map(Arc::from),
            wake: self.wake_prompt(),
            ..Default::default()
        }
    }

    /// The word shown on the HUD while the session sits idle with an acoustic
    /// wake gate open (engine `kws`, no running turn, no review/editor).
    fn wake_prompt(&self) -> Option<Arc<str>> {
        let wake = self.config.effective_wake();
        if !wake.gated_then_command() || self.muted || self.wake_open {
            return None;
        }
        if !matches!(self.status.state, Ready | Listening) {
            return None;
        }
        let word = wake.words.first()?;
        Some(Arc::from(
            crate::models::speech::kws::display_name(word).as_str(),
        ))
    }

    fn scene(&self) -> Scene {
        let pill = match self.status.state {
            Ready => PillState::Ready,
            Listening => PillState::Listening,
            Running => PillState::Running,
            Paused => PillState::Paused,
            Editing => PillState::Editing,
            Reviewing => PillState::Reviewing(self.pending.as_ref().unwrap().prompt.clone()),
            Terminated => PillState::Terminated,
        };
        // The reference rectangle is only used by canvas shapes after a capture.
        let bounds = self.last.as_ref().map(|o| o.bounds).unwrap_or(Rect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        });
        Scene {
            revision: self.status.scene_revision,
            bounds,
            shapes: self.shapes.clone(),
            pill,
        }
    }

    async fn complete(&mut self, completion: Completion) {
        match completion {
            Completion::Prompt(origin, reply, result) => {
                if !self.permits(&origin) {
                    if let Some(reply) = reply {
                        let _ = reply.send(Err(ModelError::Cancelled.into()));
                    }
                    return;
                }
                if let Ok(BrainInput::Text(text)) = &result {
                    let caps = self.desktop.capabilities();
                    let active = self.last.as_ref().and_then(|o| o.active_window.as_ref());
                    if caps.capture
                        && caps.input_injection
                        && let Some(update) =
                            instant::parse_browser(text, active, self.config.instant_commands)
                    {
                        self.submit_instant(update, true, reply).await;
                        return;
                    }
                }
                if let Err(error) = &result {
                    self.pause_with_error(error).await;
                }
                let result = if result.is_ok() && self.spending_limit_reached() {
                    let error = ControlError::InvalidRequest("Session spending limit reached".into());
                    self.pause_with_error(&error).await;
                    Err(error)
                } else {
                    result.map(|input| self.start_turn(input))
                };
                if let Some(reply) = reply {
                    let _ = reply.send(result);
                }
            }
            Completion::Admitted(reply, update, result) => match result {
                Ok(AdmissionDecision::Allow) => self.execute(update, reply, None),
                Ok(AdmissionDecision::Plan(action)) => {
                    let work = self.work_for(&reply);
                    let frame = work.last.as_ref().expect("plan needs a source frame");
                    let mut step = Step::new(&update, false).expect("admitted desktop action");
                    let mut preview = action.preview();
                    if let Some(preview) = &preview {
                        let (from, to) = match preview.geometry {
                            crate::overlay::PreviewGeometry::Target(target) => (None, target.point),
                            crate::overlay::PreviewGeometry::Drag { from, to } => (Some(from), to),
                        };
                        match session::Location::new(frame, from, to) {
                            Ok(location) => step.location = Some(location),
                            Err(error) => {
                                self.finish_step(reply, None, Err(error.into()));
                                return;
                            }
                        }
                    }
                    self.dry_run_steps.push(step);
                    let previews = if let Some(run) = &mut self.block {
                        run.preview(preview.take(), &frame.monitors);
                        if let Some(next) = run.next() {
                            self.admit(next, reply);
                            return;
                        }
                        run.take_previews()
                    } else {
                        if let Some(step) = &mut preview {
                            step.step_index = std::num::NonZeroUsize::new(1);
                        }
                        preview.clone().into_iter().collect()
                    };
                    let mut scene = self.scene();
                    scene.bounds = frame.bounds;
                    let context = self.hud_context();
                    self.active_command = reply.active_tool();
                    self.job = Some(Box::pin(async move {
                        let result = work
                            .wait(work.overlay.present_dry_run(scene, context, previews))
                            .await
                            .map(|()| ResultMsg::Planned { observation_id: action.observation_id, preview });
                        (work, Completion::Submitted(reply, None, None, false, result))
                    }));
                }
                Ok(AdmissionDecision::Review { review_id }) => {
                    if !self.overlay.supports_confirmation() {
                        self.finish_step(
                            reply,
                            None,
                            Ok(ResultMsg::Failed(
                                crate::ui_copy::ERR_REVIEW_UNAVAILABLE.into(),
                            )),
                        );
                        return;
                    }
                    self.propose(update, reply, review_id);
                }
                Ok(AdmissionDecision::Block(reason)) => {
                    self.finish_step(reply, None, Ok(ResultMsg::Failed(reason)));
                }
                Ok(AdmissionDecision::RepeatBlocked) => self.finish_step(reply, None, Ok(self.nack(
                    "Repeated identical desktop action blocked. Inspect the screen or try a different approach.",
                ))),
                Err(error) => self.finish_step(reply, None, Err(error)),
            },
            Completion::Proposed(reply, result) => {
                let result = result.map(|pin| {
                    // Both the trusted presentation and its HUD update have returned.
                    let pending = self.pending.as_mut().expect("active proposal");
                    pending.prompt.deadline = Instant::now() + self.config.review_timeout;
                    pending.pin = Some(pin);
                });
                if let Err(error) = &result {
                    self.pause_with_error(error).await;
                }
                // A tool has one response, delivered after review. Retain only
                // the counts until then. A local submitter gets the pause now.
                if result.is_ok() && reply.caller.is_none() && let Some(run) = &mut self.block {
                    run.discard_tail();
                    return;
                }
                self.finish_step(
                    reply, None,
                    result.map(|()| self.nack("Awaiting confirmation on the desktop")),
                );
            }
            Completion::Rechecked(approval, result) => {
                if let Err(error) = &result {
                    self.report_error(error);
                }
                self.rechecked(approval, result).await;
            }
            Completion::Submitted(reply, approval, progress, counted, result) => {
                let halt = if progress.is_some_and(|progress| self.progress.record(progress)) {
                    Some(gate::INEFFECTIVE_REASON)
                } else if self.verify_budget.exhausted(counted, &result) {
                    Some("Paused after three unsuccessful verifications")
                } else if matches!(result, Err(ControlError::Desktop(DesktopError::Cancelled))) {
                    Some("Desktop action cancelled")
                } else {
                    None
                };
                if let Some(reason) = halt {
                    self.finalize_active_step(&result);
                    if matches!(result, Ok(ResultMsg::AppliedUnverified { .. } | ResultMsg::Verified(Evidence { verdict: Verdict::Uncertain { .. }, .. }))) {
                        self.record_outcome(CommandOutcome::AppliedUnverified);
                    }
                    self.pause_with_error(reason).await;
                } else if result.is_err() && let Err(error) = self.desktop.release_all_inputs().await {
                    self.pause_with_error(error).await;
                }
                let result = match result {
                    Err(ControlError::Desktop(DesktopError::StaleObservation(_))) => {
                        Ok(self.nack("Stale observation"))
                    }
                    result => result,
                };
                self.finish_step(reply, approval, result);
            }
            Completion::Observed(reply, result) => {
                let _ = reply.send(result);
            }
            Completion::Annotated(reply, result, receipt) => {
                let result = result.map(|shapes| {
                    self.shapes = shapes;
                    self.status.scene_revision += 1;
                    receipt.unwrap_or_else(|| self.ack())
                });
                self.finish_step(reply, None, result);
            }
        }
    }

    fn context(&self, cancellation_token: CancellationToken) -> Ctx {
        // A mid-stream call whose JSON arguments just completed can warm the
        // next-locate slot before the accepted batch arrives. Advisory only:
        // it never submits an action and only fills an empty slot.
        let next_locate = self.next_locate.clone();
        let query = move |query: &str| {
            if let Ok(mut slot) = next_locate.lock()
                && slot.is_none()
            {
                *slot = Some(Target::Query(query.to_owned()));
            }
        };
        // A complete streamed action can also start its risk question early
        // (on this observation, for this exact action): admission reuses the
        // answer when the accepted batch reaches the identical question.
        let preview = crate::models::QueryPreview::with_update(query, self.risk_preview_hook());
        Ctx {
            budget: self.budget.clone(),
            memory: self.config.memory.clone(),
            execution_mode: self.config.execution_mode,
            command_origin: None,
            session_id: self.status.session_id.clone(),
            generation_id: self.status.generation_id,
            deadline: Instant::now() + self.config.model_timeout,
            cancellation_token,
            query_preview: Some(preview),
        }
    }

    /// The sink a streamed action preview calls to start its risk question
    /// early. It runs on the model task: it only reserves the slot and spawns
    /// a decider call, never submits or mutates session state.
    fn risk_preview_hook(&self) -> impl Fn(&Update) + Send + Sync + 'static {
        // Prefetch can only stand in for a decider call whose inputs are the
        // action alone: no focus evidence, no frame. `Action::Text` reads the
        // editable focus and a point click reads the freshly captured frame,
        // so those always run the normal path.

        let verdicts = self.verdicts.clone();
        let decider = self.models.decider.clone();
        let observation_id = self.status.observation_id;
        let risk_enabled = self.config.execution_mode == ExecutionMode::Standard
            && self.config.review_policy == crate::config::ReviewPolicy::Standard;
        move |update: &Update| {
            let Some(observation_id) = observation_id else {
                return;
            };
            if !risk_enabled || !prefetchable(update) {
                return;
            }
            let key = crate::control::verdict_cache::VerdictKey {
                observation_id,
                action: crate::control::verdict_cache::digest(update),
                // A stream preview has no editable-focus evidence; admission
                // reads it separately and only matches its own key.
                editable: None,
            };
            let Some(handle) = verdicts.reserve(key) else {
                return;
            };
            let decider = decider.clone();
            let input = crate::models::RiskInput {
                update: update.clone(),
                frame: None,
            };
            let ctx = Ctx {
                budget: None,
                memory: crate::config::MemoryConfig::default(),
                execution_mode: ExecutionMode::Standard,
                command_origin: None,
                session_id: String::new(),
                generation_id: 0,
                deadline: Instant::now() + Duration::from_millis(2500),
                cancellation_token: CancellationToken::new(),
                query_preview: None,
            };
            tokio::spawn(async move {
                if let Ok(verdict) = decider.risk_escalation_with_focus(ctx, input, None).await {
                    handle.complete(verdict);
                }
            });
        }
    }

    fn client_id(&self) -> Option<u64> {
        self.client_observation
            .as_ref()
            .map(|frame| frame.observation_id)
    }

    fn local_observation_id(&self) -> Option<u64> {
        self.client_id().or(self.status.observation_id)
    }

    fn client_work(&self) -> Work {
        Work {
            client_frame: true,
            last: self.client_observation.clone(),
            ..self.work()
        }
    }

    fn work_for(&self, reply: &Destination) -> Work {
        if reply.caller.is_some() && self.client_observation.is_some() {
            Work {
                capture_request: self.target_capture(reply),
                ..self.client_work()
            }
        } else {
            self.work()
        }
    }

    fn work(&self) -> Work {
        Work {
            ctx: self.context(self.token.child_token()),
            pacing: self.config.pacing,
            verify: self.models.verify.clone(),
            motor: self.models.motor.clone(),
            decider: self.models.decider.clone(),
            decider_calls_saved: 0,
            continuous: self.models.capabilities.continuous_motor,
            marker: None,
            location: None,
            desktop: self.desktop.clone(),
            overlay: self.overlay.clone(),
            capture_request: self.capture_request.clone(),
            client_frame: false,
            last: self.last.clone(),
            local_proof: self.config.local_proof,
            config_policy: self.config.policy.clone(),
            config_privacy: self.config.privacy.clone(),
            review_policy: self.config.review_policy,
            unknown_text_focus: self.config.unknown_text_focus,
            // A visual verifier is the only one that reads pixels: only then
            // does a post-action frame need a settle window.
            visual_verify: self.models.capabilities.visual_verification,
            before_for_settle: None,
            prefetch: self
                .models
                .capabilities
                .visual_verification
                .then(|| self.next_locate.clone()),
            burst_pacing: self.config.burst_pacing,
            follower: false,
            verify_before_click: self.config.verify_before_click,
            wake: Some(self.wake.clone()),
            fast_follow: self
                .block
                .as_ref()
                .is_some_and(|run| run.is_fast() && run.completed() > 0),
            focus_editable: self.block_focus,
            last_scroll: self.last_scroll,
            browser_guard: self.instant_browser,
            risk_frame_max_age: self.config.risk_frame_max_age,
            pump: self.pump_view.clone(),
            // A client-supplied frame has its own observation id: a prefetch
            // made against the owner's frame must never answer it.
            verdicts: self
                .client_observation
                .is_none()
                .then(|| self.verdicts.clone()),
            busy_skip: self.config.busy_skip,
            busy_region: self.busy_region,
            busy_window: self.busy_window.clone(),
            frames_skipped_busy: 0,
            action_may_skip: false,
            busy_skipped: false,
            after_done: None,
        }
    }

    fn ack(&self) -> ResultMsg {
        let now = Instant::now();
        work::executed(
            Receipt {
                observation_id: self.status.observation_id.unwrap_or_default(),
                started_at: now,
                completed_at: now,
            },
            None,
        )
    }

    fn nack(&self, reason: &str) -> ResultMsg {
        ResultMsg::Nack {
            reason: reason.into(),
            current_generation: self.status.generation_id,
            current_revision: self.status.scene_revision,
        }
    }

    fn reject(
        &self,
        envelope: &Envelope,
        update: &Update,
        from_brain: bool,
    ) -> Option<Result<ResultMsg, ControlError>> {
        let status = &self.status;
        if envelope.session_id != status.session_id
            || envelope.generation_id != status.generation_id
        {
            return Some(Ok(self.nack("Stale session or generation")));
        }
        if envelope.scene_revision != status.scene_revision
            || matches!(update, Update::SceneDelta { base_revision, .. } if *base_revision != status.scene_revision)
        {
            return Some(Ok(self.nack("Stale scene revision")));
        }
        // Confirmation captures a fresh frame; multi-step blocks can also advance
        // observations after step one. Cancellation still matches the command's
        // starting frame for the active tool.
        let cancels_reviewed = matches!(update, Update::Cancelled(_))
            && self
                .active_command
                .as_ref()
                .is_some_and(|tool| tool.command_id == envelope.command_id)
            && (envelope.observation_id == self.review_observation
                || self
                    .block
                    .as_ref()
                    .is_some_and(|block| block.observation_id() == envelope.observation_id));
        let expected = if from_brain && let Some(dialogue) = &self.dialogue {
            self.last.as_ref().and_then(|frame| {
                dialogue
                    .frames
                    .visible_id(frame.observation_id, status.scene_revision)
            })
        } else {
            self.local_observation_id()
        };
        let stale = match envelope.observation_id {
            Some(id) => Some(id) != expected && !cancels_reviewed,
            None => from_brain && admission::uses_frame_coordinates(update),
        };
        if stale {
            return Some(Ok(self.nack("Stale observation")));
        }
        if blocked(status.state) && !matches!(update, Update::Ready(Action::Stop)) {
            return Some(Err(ControlError::Blocked(status.state)));
        }
        None
    }

    fn input_error(&self, update: &Update) -> Option<ControlError> {
        if self
            .config
            .execution_mode
            .is_stricter_than(ExecutionMode::StepConfirm)
        {
            return None;
        }
        if !gate::acts_on_desktop(update) {
            return None;
        }
        let caps = self.desktop.capabilities();
        if !caps.input_injection {
            return Some(
                DesktopError::Unavailable(
                    "Input control is not available on this desktop. It can be observed only"
                        .into(),
                )
                .into(),
            );
        }
        self.require_monitor().err()
    }

    async fn submit(&mut self, envelope: Envelope, update: Update, reply: Destination) {
        let from_brain = reply.caller.is_none() && !self.instant_turn && self.dialogue.is_some();
        if let Some(rejected) = self.reject(&envelope, &update, from_brain) {
            self.respond(reply, rejected);
            return;
        }
        if let Err(error) = ControlValidation::update(&update) {
            let result = match error {
                ControlError::InvalidRequest(reason) if reply.tool.is_some() => {
                    Ok(ResultMsg::Failed(reason))
                }
                other => Err(other),
            };
            self.respond(reply, result);
            return;
        }
        // The semantic text waits are behind a switch: an older prompt that
        // does not know them must not park a turn on a condition it cannot see.
        if !self.config.wait_text
            && let Update::Ready(Action::WaitOn {
                on: WaitOn::WaitFor(_) | WaitOn::WaitGone(_),
                ..
            }) = &update
        {
            self.respond(
                reply,
                Ok(ResultMsg::Failed(
                    "Text waits are disabled (wait_text = false)".into(),
                )),
            );
            return;
        }
        if matches!(update, Update::Block(_))
            && (!self.config.action_block_enabled
                || self.config.execution_mode == ExecutionMode::Guide)
        {
            self.respond(
                reply,
                Ok(ResultMsg::Failed("Action blocks are disabled".into())),
            );
            return;
        }
        if !self.desktop.capabilities().capture
            && !matches!(update, Update::Ready(Action::Stop) | Update::Cancelled(_))
        {
            self.respond(
                reply,
                Err(DesktopError::Unavailable("No display connected".into()).into()),
            );
            return;
        }
        // A capture-only desktop can be watched but not driven. This runs before
        // anything is proposed for review or handed to a motor or the launcher,
        // so no route to the desktop is left open, semantic actions included.
        if let Some(error) = self.input_error(&update) {
            self.respond(reply, Err(error));
            return;
        }
        if reply.caller.is_some()
            && reply.grant.is_none()
            && gate::acts_on_desktop(&update)
            && let Some(holder) = self.authority.current_owner()
        {
            self.respond(reply, Err(ControlError::Busy(holder)));
            return;
        }
        self.status.next_seq += 1;
        if matches!(update, Update::Ready(Action::Stop) | Update::Cancelled(_)) {
            let state = if matches!(update, Update::Cancelled(_)) {
                Paused
            } else {
                Terminated
            };
            let result = self.interrupt(state).await.map(|_| self.ack());
            self.respond(reply, result);
            return;
        }
        if reply.caller.is_some() && !matches!(update, Update::Begin(_) | Update::Delta(_)) {
            self.begin_turn();
        }
        if let Update::Ready(Action::LookBack { seconds_ago }) = &update {
            let now = Instant::now();
            let found = self.frame_about(*seconds_ago);
            let msg = match &found {
                Some(_) => work::executed(
                    Receipt {
                        observation_id: self.status.observation_id.unwrap_or_default(),
                        started_at: now,
                        completed_at: now,
                    },
                    None,
                ),
                None => ResultMsg::Failed(
                    "No frame that old is still in memory; inspect the current screen.".into(),
                ),
            };
            if let (Some(frame), Some(tool)) = (found, reply.tool.clone()) {
                self.pending_recall = Some((tool, frame));
            }
            self.respond(reply, Ok(msg));
            return;
        }
        if let Update::Ready(Action::Task { name, lasting }) = &update {
            self.status.task_name = name.clone();
            self.status.task_lasting = *lasting;
            let now = Instant::now();
            let msg = work::executed(
                Receipt {
                    observation_id: self.status.observation_id.unwrap_or_default(),
                    started_at: now,
                    completed_at: now,
                },
                None,
            );
            self.present_hud_quiet().await;
            self.respond(reply, Ok(msg));
            return;
        }
        if !gate::acts_on_desktop(&update) {
            self.execute(update, reply, None);
            return;
        }
        let update = if let Update::Block(block) = update {
            let block_obs = envelope
                .observation_id
                .or_else(|| self.local_observation_id());
            let (run, first) = block::BlockRun::start(block, block_obs);
            self.block = Some(run);
            self.block_focus = None;
            first
        } else {
            update
        };
        self.admit(update, reply);
    }

    fn finish_step(
        &mut self,
        reply: Destination,
        approval: Option<ReviewApproval>,
        mut result: Result<ResultMsg, ControlError>,
    ) {
        self.finalize_active_step(&result);
        if self.block.is_none() {
            self.flush_dry_run_steps(&result);
        }
        if let Some(mut run) = self.block.take() {
            if matches!(
                result,
                Ok(ResultMsg::AppliedUnverified { .. }
                    | ResultMsg::Verified(Evidence {
                        verdict: Verdict::Uncertain { .. },
                        ..
                    }))
            ) {
                self.record_outcome(CommandOutcome::AppliedUnverified);
            }
            match run.advance(result, self.status.state) {
                std::ops::ControlFlow::Continue(next) => {
                    self.block = Some(run);
                    self.admit(next, reply);
                    return;
                }
                std::ops::ControlFlow::Break(message) => {
                    self.block_focus = None;
                    result = Ok(message);
                    self.flush_dry_run_steps(&result);
                }
            }
        }
        if let Some(approval) = approval {
            self.finish_review(approval, Some(reply), result);
        } else {
            self.respond(reply, result);
        }
    }

    fn admit(&mut self, mut update: Update, reply: Destination) {
        if !self.permits(&reply.origin) {
            self.finish_step(reply, None, Ok(self.nack("Execution authority expired")));
            return;
        }
        ControlValidation::normalize(&mut update);
        self.active_command = reply.active_tool();
        let admission = admission::SafetyAdmission {
            review_id: self.status.next_seq - 1,
            repeated: reply.tool.is_some()
                && gate::acts_on_desktop(&update)
                && self.repeats.blocks(&update),
            visual_context: self.last.is_none()
                || self.dialogue.is_some()
                || self.client_observation.is_some(),
        };
        let mut work = self.work_for(&reply);
        self.job = Some(Box::pin(async move {
            let result = admission.decide(&update, &mut work).await;
            (work, Completion::Admitted(reply, update, result))
        }));
    }

    fn execute(
        &mut self,
        update: Update,
        reply: Destination,
        review: Option<(ReviewApproval, ResolvedAction)>,
    ) {
        let (approval, pin) = review.unzip();
        if !self.permits(&reply.origin) {
            self.finish_step(
                reply,
                approval,
                Ok(self.nack("Execution authority expired")),
            );
            return;
        }
        if let Some(error) = self.input_error(&update) {
            self.finish_step(reply, approval, Err(error));
            return;
        }
        let entering = self.status.state != Running;
        self.status.state = Running;
        if let Some(changes) = canvas::changes(&update) {
            self.annotate(reply, changes, None);
            return;
        }
        if !matches!(update, Update::Begin(_) | Update::Delta(_)) {
            self.active_step = Step::new(&update, approval.is_some());
        }
        let mut work = self.work_for(&reply);
        // The first desktop action of a turn keeps the configured pacing; the
        // 2nd and later ones may use `burst_pacing` so a continuous task is
        // not slowed by the cautious first-click delays on every step.
        if !matches!(update, Update::Begin(_) | Update::Delta(_)) && gate::acts_on_desktop(&update)
        {
            work.follower = self.turn_step > 0;
            self.turn_step = self.turn_step.saturating_add(1);
        }
        let instant = self.instant_turn;
        // The next review capture can also measure a local key/text action.
        // Always refresh immediately when this input could trigger the halt.
        let defer = approval.is_some()
            && reply.tool.is_none()
            && matches!(update, Update::Ready(Action::Key { .. } | Action::Text(_)))
            && self.progress.can_defer();
        let presentation = (entering || instant).then(|| (self.scene(), self.hud_context()));
        let cues = self.feedback();
        let fragment = matches!(update, Update::Begin(_) | Update::Delta(_));
        let ack = self.ack();
        self.active_command = reply.active_tool();
        // Only actions whose effect the verifier can actually see count toward
        // the retry budget. A launch/URL/focus request has no visual ground
        // truth, so an uncertain answer there says nothing about progress.
        let counted = gate::counts_for_verify(&update);
        // A fast block holds only input steps (type, key, wait): no step
        // depends on the screen between them, so intermediate steps skip the
        // post-action capture, verification and progress sample. The last
        // step still takes one final frame for the next turn. A block with a
        // spatial step keeps the per-step capture and verification.
        let fast_block = self.block.as_ref().is_some_and(block::BlockRun::is_fast);
        let block_final = !fast_block || self.block.as_ref().is_some_and(block::BlockRun::is_last);
        let scroll_delta = match &update {
            Update::Ready(Action::Scroll { delta, .. }) => Some(*delta),
            _ => None,
        };
        self.job = Some(Box::pin(async move {
            let mut progress = None;
            let result = async {
                if let Some((scene, context)) = presentation {
                    work.wait(work.overlay.present_hud(scene, context)).await?;
                }
                if fragment {
                    return Ok(ack);
                }
                let raw_desktop = work.desktop.clone();
                ActionFeedback::attach(&mut work, cues.clone());
                let acts = gate::acts_on_desktop(&update);
                let is_move = matches!(update, Update::Ready(Action::Move { .. }));
                let waits = matches!(update, Update::Ready(Action::Wait(_)));
                let mut before = if acts {
                    Some(work.before().await?)
                } else {
                    None
                };
                let result = work
                    .execute(update, instant, pin.as_ref(), before.as_mut())
                    .await?;
                if instant {
                    work.last = None;
                    return Ok(result);
                }
                // A fast block's intermediate steps are input only: the following
                // step types into the same focused field and does not look at the
                // screen. Keep the step's Executed result without a capture,
                // verification or progress sample; the last step falls through
                // to the normal path and refreshes the frame once for the model.
                if fast_block && !block_final && matches!(result, ResultMsg::Executed { .. }) {
                    return Ok(result);
                }
                if waits
                    && reply.tool.is_some()
                    && let ResultMsg::Executed { receipt, .. } = result
                    && let Err(failure) = work.after(receipt).await
                {
                    return Ok(failure);
                }
                if let Some(before) = before {
                    if defer && matches!(result, ResultMsg::Executed { .. }) {
                        progress = Some(gate::ActionProgress::AwaitingCapture(Box::new(before)));
                        work.last = None;
                        return Ok(result);
                    }
                    if reply.tool.is_none() {
                        work.desktop = raw_desktop;
                    }
                    let already_refreshed = reply.tool.is_none()
                        && work.continuous
                        && work
                            .last
                            .as_ref()
                            .is_some_and(|after| after.observation_id != before.observation_id);
                    // Verified actions already captured their post-action observation.
                    if !already_refreshed
                        && let ResultMsg::Executed { receipt, .. } = result
                        && let Err(failure) = work.after(receipt).await
                    {
                        return Ok(failure);
                    }
                    if matches!(result, ResultMsg::Executed { .. } | ResultMsg::Verified(_))
                        && let Some(after) = &work.last
                        && before.observation_id != after.observation_id
                    {
                        let made_progress = gate::progressed_for(is_move, &before, after);
                        progress = Some(gate::ActionProgress::Compared(made_progress));
                    }
                }
                Ok(result)
            }
            .await;
            if !fragment {
                cues.send(HudCueKind::ActionFinished);
            }
            if let Some(delta) = scroll_delta
                && matches!(
                    result,
                    Ok(ResultMsg::Executed { .. } | ResultMsg::Verified(_))
                )
            {
                work.last_scroll = Some(instant::LastScroll {
                    at: std::time::Instant::now(),
                    delta,
                });
            }
            (
                work,
                Completion::Submitted(reply, approval, progress, counted, result),
            )
        }));
    }

    fn annotate(
        &mut self,
        reply: Destination,
        changes: Vec<OverlayShape>,
        receipt: Option<ResultMsg>,
    ) {
        let mut scene = self.scene();
        let context = self.hud_context();
        scene.revision += 1;
        if changes.is_empty() {
            scene.shapes.clear();
        }
        scene.shapes.extend(changes);
        let mut work = self.work_for(&reply);
        self.active_command = reply.active_tool();
        self.job = Some(Box::pin(async move {
            let result = async {
                if !scene.shapes.is_empty() {
                    scene.bounds = work.before().await?.bounds;
                }
                work.wait(work.overlay.present_hud(scene.clone(), context))
                    .await?;
                Ok(scene.shapes)
            }
            .await;
            (work, Completion::Annotated(reply, result, receipt))
        }));
    }
}
