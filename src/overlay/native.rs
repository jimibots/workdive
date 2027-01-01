//! Single owner for native windows. Present/hide/restore acknowledgements are
//! sent only after the platform call completes, including server round trips.

use crate::{
    desktop::InputSource,
    i18n::{I18nCatalog, MsgKey},
};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};
use tiny_skia::Pixmap;
use tokio::sync::{broadcast, oneshot};

use super::{render::Renderer, *};

#[cfg(test)]
mod clock_tests;
#[cfg(test)]
mod tests;

mod animation;
use crate::telemetry::history::HistorySteps;
pub(super) use animation::Animation;
pub(super) use animation::Cues;
use animation::{Canvas, FRAME, FeedbackInbox, MotionTrail, VisualReplay};

const LAYOUT_SETTLE: Duration = Duration::from_millis(250);
const SPEECH_EXPANSION: Duration = Duration::from_millis(160);
/// How long the heard text stays on the pill after the last recognition
/// update before the pill falls back to the Listening state. A voice turn
/// keeps the speaking presentation (held transcript + bouncing bars) for
/// this window and then settles to plain "Listening".
const SPEAKING_WINDOW: Duration = Duration::from_secs(5);
/// Bounce cadence for the speaking bars: capped at 24 fps like the helmet.
const SPEAKING_FRAME: Duration = Duration::from_millis(42);
/// The panel and the tray tooltip quote the transcript without the decision
/// shortcut, and never more than one line of it.
const TRANSCRIPT_SUMMARY: usize = 96;

pub(super) use super::{DrawUpdate, Surfaces};

mod platform;
pub(super) use platform::*;
mod chrome;
use super::panel::QuickPanel;
use crate::{
    config::{HudAnchor, HudStyle, SkinId},
    control::CommandOutcome,
    i18n::Locale,
    tray::TrayAvailability,
};
pub(super) use chrome::Chrome;
pub(crate) use chrome::{PillDrop, PointerEvent};

#[allow(dead_code)] // Each backend produces a subset of the portable input events.
pub(super) enum UiInput {
    Click(i32, i32, InputSource, Instant),
    RootClick {
        source: InputSource,
        local: (i32, i32),
        root: (i32, i32),
        time: u32,
        predates: bool,
    },
    // Global physical pointer coordinates, local panel coordinates.
    Press(i32, i32),
    Motion(i32, i32),
    Release(i32, i32),
    CancelDrag,
    Leave,
    PillClick(i32, i32),
    PanelClick(i32, i32),
    PanelHover(Option<(i32, i32)>),
    PanelDrag(i32, i32, bool),
    PanelScroll(i32),
    CardScroll(i32),
    TogglePanel,
    Text(String),
    /// Pointer click placed the text insertion point at this character index
    /// (Unicode scalar values, matching `Hud::caret`).
    Caret(usize),
    /// A platform input method reports its own insertion point (a character
    /// index into the committed draft) so synthetic text edits land there.
    Select(usize),
    /// Move the insertion point by this many characters (arrows; a negative
    /// step moves left). Clamped to the draft.
    CaretStep(isize),
    /// Shift + arrow: move the insertion point while extending the selection
    /// from the original anchor.
    ExtendCaret(isize),
    /// Shift + Home / End (or Shift-click): extend the selection to an index.
    ExtendCaretTo(usize),
    /// Select the whole draft.
    SelectAll,
    /// Copy the selection (or the whole draft when nothing is selected).
    Copy,
    /// Copy the selection to the clipboard, then delete it.
    Cut,
    /// Paste clipboard text at the insertion point, replacing any selection.
    Paste(String),
    /// Delete the character after the insertion point (forward delete).
    Delete,
    /// Full committed draft snapshot from a platform input method (UTF-8).
    Draft(String),
    /// Input-method composition preview (not committed yet). Empty clears it.
    Composing(String),
    Backspace,
    Enter,
    Escape,
    FocusLost,
    Redraw,
}

#[derive(Clone)]
pub(super) struct Events(broadcast::Sender<Result<OverlayEvent, String>>);

impl Default for Events {
    fn default() -> Self {
        Self(broadcast::channel(64).0)
    }
}

impl Events {
    pub(super) fn send(&self, event: OverlayEvent) {
        let _ = self.0.send(Ok(event));
    }

    pub(super) fn stream(&self) -> BoxStream<'static, ResultOf<OverlayEvent>> {
        Box::pin(futures::stream::unfold(
            self.0.subscribe(),
            |mut rx| async move {
                let item = match rx.recv().await {
                    Ok(value) => value.map_err(OverlayError::Backend),
                    Err(broadcast::error::RecvError::Closed) => return None,
                    Err(error) => Err(OverlayError::Backend(error.to_string())),
                };
                Some((item, rx))
            },
        ))
    }
}

enum Command {
    Replay(HistorySteps),
    CancelReplay,
    ClearTrusted(u64),
    Present(Scene, Option<HudContext>),
    Reserved(PresentationTicket, Scene, HudContext),
    Finish(Scene, HudContext),
    Wake,
    SkinReady,
    TogglePanel,
    Locale(Locale),
    Skin(SkinId),
    Anchor(HudAnchor),
    Position(Option<crate::config::HudPosition>),
    Style(HudStyle),
    Tray(TrayAvailability),
    Panel(Box<QuickPanel>),
    Outcome(CommandOutcome),
    #[allow(dead_code)]
    ForceHide,
    #[allow(dead_code)]
    ForceRestore,
    Hide,
    Restore,
}

type Reply = Box<dyn FnOnce(ResultOf<()>) + Send>;
type Request = (Command, Reply);

#[derive(Clone, Default)]
struct Shared {
    actions: PanelEvents,
    wake_pending: Arc<std::sync::atomic::AtomicBool>,
    slot: PresentationSlot,
    /// What the pill currently quotes. Published by the worker for surfaces
    /// outside this module, so they never have to reach into its state.
    transcript: Arc<Mutex<Option<String>>>,
    trusted: Arc<Mutex<Option<TrustedPresentation>>>,
    minimum_generation: Arc<AtomicU64>,
    feedback: Arc<Mutex<FeedbackInbox>>,
    trail: Arc<Mutex<MotionTrail>>,
    diagnostics: Arc<Mutex<Option<(f32, CaptureStrategy)>>>,
}

pub struct NativeOverlay {
    requests: Option<Arc<mpsc::Sender<Request>>>,
    shared: Shared,
    events: Events,
    waker: Option<Arc<dyn Fn() + Send + Sync>>,
    supports_confirmation: bool,
    handles_edit_escape: bool,
    worker: Option<thread::JoinHandle<()>>,
}

fn closed() -> OverlayError {
    OverlayError::Unavailable("overlay thread".into())
}

impl NativeOverlay {
    pub fn new() -> ResultOf<Self> {
        Self::with_top_offset(DEFAULT_TOP_OFFSET)
    }

    pub fn with_top_offset(top_offset: u32) -> ResultOf<Self> {
        Self::with_options(HudOptions {
            top_offset,
            scale: None,
            ..Default::default()
        })
    }

    pub fn with_options(options: HudOptions) -> ResultOf<Self> {
        Self::start(Windows::new, options)
    }

    #[cfg(all(target_os = "linux", feature = "wayland"))]
    pub(super) fn with_wayland_options(options: HudOptions) -> ResultOf<Self> {
        Self::start(wayland::Windows::new, options)
    }

    fn trigger_waker(&self) {
        if let Some(waker) = &self.waker {
            waker();
        }
    }

    fn wake(&self) {
        if !self.shared.wake_pending.swap(true, Ordering::AcqRel) {
            self.notify(Command::Wake);
        }
    }

    fn notify(&self, command: Command) {
        if let Some(tx) = &self.requests {
            let _ = tx.send((command, Box::new(|_| {})));
            self.trigger_waker();
        }
    }

    fn start<S: Surfaces + 'static>(
        create: impl FnOnce() -> ResultOf<S> + Send + 'static,
        options: HudOptions,
    ) -> ResultOf<Self> {
        type Startup = (Option<Arc<dyn Fn() + Send + Sync>>, bool, bool);
        let (ready, started) = mpsc::sync_channel::<ResultOf<Startup>>(1);
        let (tx, rx) = mpsc::channel::<Request>();
        let tx = Arc::new(tx);
        let weak = Arc::downgrade(&tx);
        let shared = Shared::default();
        let worker_state = shared.clone();
        let events = Events::default();
        let sink = events.clone();
        let worker = thread::Builder::new()
            .name("workdive-overlay".into())
            .spawn(move || {
                let windows = match create() {
                    Ok(w) => w,
                    Err(e) => {
                        let _ = ready.send(Err(e));
                        return;
                    }
                };
                let waker = windows.waker();
                let supports_confirmation = windows.supports_confirmation();
                let handles_edit_escape = windows.handles_edit_escape();
                let wake_pending = worker_state.wake_pending.clone();
                let mut hud = Hud::with_options(windows, sink.clone(), options, worker_state);
                if let Err(e) = platform::install(&mut hud.windows, weak.clone(), waker.clone()) {
                    let _ = ready.send(Err(e));
                    return;
                }
                let wake_tx = weak.clone();
                let wake_os = waker.clone();
                hud.windows.set_wake(Arc::new(move || {
                    if !wake_pending.swap(true, Ordering::AcqRel)
                        && let Some(tx) = wake_tx.upgrade()
                    {
                        let _ = tx.send((Command::Wake, Box::new(|_| {})));
                        if let Some(w) = &wake_os {
                            w();
                        }
                    }
                }));
                hud.chrome
                    .start_loader(weak, hud.options.skin.clone(), waker.clone());
                if ready
                    .send(Ok((
                        waker.clone(),
                        supports_confirmation,
                        handles_edit_escape,
                    )))
                    .is_err()
                {
                    return;
                }
                let has_waker = waker.is_some();
                let mut waiting = Vec::<Reply>::new();
                loop {
                    let request = match rx.try_recv() {
                        Ok(req) => Ok(req),
                        Err(mpsc::TryRecvError::Disconnected) => {
                            Err(mpsc::RecvTimeoutError::Disconnected)
                        }
                        Err(mpsc::TryRecvError::Empty) => {
                            if has_waker {
                                if let Err(e) = hud.windows.wait(hud.wait_duration(Instant::now()))
                                {
                                    let _ = sink.0.send(Err(e.to_string()));
                                    break;
                                }
                                match rx.try_recv() {
                                    Ok(req) => Ok(req),
                                    Err(mpsc::TryRecvError::Empty) => {
                                        Err(mpsc::RecvTimeoutError::Timeout)
                                    }
                                    Err(mpsc::TryRecvError::Disconnected) => {
                                        Err(mpsc::RecvTimeoutError::Disconnected)
                                    }
                                }
                            } else {
                                match hud.wait_duration(Instant::now()) {
                                    Some(timeout) => rx.recv_timeout(timeout),
                                    None => {
                                        rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
                                    }
                                }
                            }
                        }
                    };
                    if matches!(&request, Ok((Command::Wake, _))) {
                        hud.shared.wake_pending.store(false, Ordering::Release);
                    }
                    if matches!(request, Err(mpsc::RecvTimeoutError::Disconnected)) {
                        break;
                    }
                    // Resolve pending clicks against the scene the person saw,
                    // before swapping review IDs or hiding the surfaces.
                    if let Err(e) = hud.poll() {
                        let _ = sink.0.send(Err(e.to_string()));
                        break;
                    }
                    if let Ok((command, done)) = request {
                        // Standalone callers use present() as a readiness barrier.
                        // Keep polling Stop while replacement controls settle.
                        let standalone = matches!(&command, Command::Present(_, None));
                        let result = hud.request(command);
                        if standalone
                            && result.is_ok()
                            && hud.mapped
                            && !hud.layout_settled(Instant::now())
                        {
                            waiting.push(done);
                        } else {
                            done(result);
                        }
                    }
                    if !waiting.is_empty() && hud.layout_settled(Instant::now()) {
                        for done in waiting.drain(..) {
                            done(Ok(()));
                        }
                    }
                }
                let _ = hud.windows.set_editing(false);
            })
            .map_err(|e| OverlayError::Unavailable(e.to_string()))?;
        let (waker, supports_confirmation, handles_edit_escape) =
            started.recv().map_err(|_| closed())??;
        Ok(Self {
            requests: Some(tx),
            shared,
            events,
            waker,
            supports_confirmation,
            handles_edit_escape,
            worker: Some(worker),
        })
    }

    fn request(&self, command: Command) -> BoxFuture<'_, ResultOf<()>> {
        Box::pin(async move {
            let (done, ack) = oneshot::channel();
            self.requests
                .as_ref()
                .ok_or_else(closed)?
                .send((
                    command,
                    Box::new(move |result| {
                        let _ = done.send(result);
                    }),
                ))
                .map_err(|_| closed())?;
            self.trigger_waker();
            ack.await.map_err(|_| closed())?
        })
    }
}

impl Drop for NativeOverlay {
    fn drop(&mut self) {
        self.requests.take();
        self.trigger_waker();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Overlay for NativeOverlay {
    fn set_locale(&self, v: Locale) {
        self.notify(Command::Locale(v))
    }
    fn set_skin(&self, v: SkinId) {
        self.notify(Command::Skin(v))
    }
    fn set_hud_anchor(&self, v: HudAnchor) {
        self.notify(Command::Anchor(v))
    }
    fn set_hud_position(&self, v: Option<crate::config::HudPosition>) {
        self.notify(Command::Position(v))
    }
    fn set_hud_style(&self, v: HudStyle) {
        self.notify(Command::Style(v))
    }
    fn set_tray_availability(&self, v: TrayAvailability) {
        self.notify(Command::Tray(v))
    }
    fn set_quick_panel(&self, v: QuickPanel) {
        self.notify(Command::Panel(Box::new(v)))
    }
    fn transcript_summary(&self, state: &PillState) -> Option<String> {
        if !matches!(
            state,
            PillState::Listening | PillState::Running | PillState::Paused
        ) {
            return None;
        }
        self.shared.transcript.lock().unwrap().clone()
    }
    fn set_companion_outcome(&self, v: CommandOutcome) {
        self.notify(Command::Outcome(v))
    }
    fn panel_actions(&self) -> BoxStream<'static, PanelAction> {
        self.shared.actions.stream()
    }
    fn presentation_slot(&self) -> &PresentationSlot {
        &self.shared.slot
    }

    fn active_trusted(&self) -> Option<TrustedPresentation> {
        self.shared.trusted.lock().unwrap().clone()
    }

    fn clear_trusted(&self, presentation_id: u64) -> BoxFuture<'_, ResultOf<()>> {
        self.request(Command::ClearTrusted(presentation_id))
    }

    fn supports_confirmation(&self) -> bool {
        self.supports_confirmation
    }

    fn is_visible_surface(&self) -> bool {
        true
    }

    fn handles_edit_escape(&self) -> bool {
        self.handles_edit_escape
    }

    fn toggle_quick_panel(&self) {
        self.notify(Command::TogglePanel);
    }

    fn present(&self, scene: Scene) -> BoxFuture<'_, ResultOf<()>> {
        self.request(Command::Present(scene, None))
    }

    fn present_reserved(
        &self,
        scene: Scene,
        context: HudContext,
        ticket: PresentationTicket,
    ) -> BoxFuture<'_, ResultOf<()>> {
        self.request(Command::Reserved(ticket, scene, context))
    }

    fn present_hud(&self, scene: Scene, context: HudContext) -> BoxFuture<'_, ResultOf<()>> {
        self.request(Command::Present(scene, Some(context)))
    }
    fn finish_hud(&self, scene: Scene, context: HudContext) -> BoxFuture<'_, ResultOf<()>> {
        self.request(Command::Finish(scene, context))
    }
    fn invalidate_feedback(&self, generation_id: u64) {
        // Do not wait for a busy inbox or the native presentation thread.
        self.shared
            .minimum_generation
            .fetch_max(generation_id.saturating_add(1), Ordering::Release);
        self.wake();
    }
    fn feedback(&self, cue: HudCue) {
        if cue.generation_id < self.shared.minimum_generation.load(Ordering::Acquire) {
            return;
        }
        if let HudCueKind::Pointer { at } = cue.kind {
            let Ok(mut trail) = self.shared.trail.try_lock() else {
                return;
            };
            trail.push(&cue, at);
            if !trail.has_samples() {
                return;
            }
        } else if matches!(&cue.kind, HudCueKind::Partial(text) if text.trim().is_empty()) {
            // A retraction has no later sample to repair a missed update. Keep
            // it ordered by the same generation and sequence as the transcript.
            self.shared.feedback.lock().unwrap().push(cue);
        } else if let Ok(mut inbox) = self.shared.feedback.try_lock() {
            inbox.push(cue);
        } else {
            return;
        }
        self.wake();
    }
    fn set_motion_trail(&self, enabled: bool) {
        self.shared.trail.lock().unwrap().enable(enabled);
        self.wake();
    }
    fn start_visual_replay(&self, steps: HistorySteps) -> BoxFuture<'_, ResultOf<()>> {
        self.request(Command::Replay(steps))
    }
    fn cancel_visual_replay(&self) {
        if let Some(tx) = &self.requests {
            let _ = tx.send((Command::CancelReplay, Box::new(|_| {})));
            self.trigger_waker();
        }
    }
    fn hud_diagnostics(&self) -> Option<(f32, CaptureStrategy)> {
        *self.shared.diagnostics.lock().unwrap()
    }
    fn events(&self) -> BoxStream<'static, ResultOf<OverlayEvent>> {
        self.events.stream()
    }
    fn hide_for_capture(&self) -> BoxFuture<'_, ResultOf<()>> {
        self.request(Command::Hide)
    }
    fn restore_after_capture(&self) -> BoxFuture<'_, ResultOf<()>> {
        self.request(Command::Restore)
    }
}

/// A trailing pause/play (or microphone) control shown by the previous frame.
/// A click still lands on it after a relayout moved the control away.
struct PriorToggle {
    local: Rect,
    screen: Rect,
    /// Whether that frame drew Play (paused) rather than Pause.
    paused: bool,
    expires: Instant,
    presented_at: Option<u32>,
    replaced_at: Option<u32>,
    drained: bool,
}

struct Hud<S> {
    chrome: Chrome,
    windows: S,
    events: Events,
    renderer: Renderer,
    scene: Option<Scene>,
    workspace: Rect,
    dock_id: String,
    layout: Option<PillLayout>,
    hidden: usize,
    mapped: bool,
    pending_remap: bool,
    displayed: Option<layout::InteractiveLayout>,
    prior_toggles: Vec<PriorToggle>,
    confirm_armed_at: Option<Instant>,
    pill_presented_time: Option<u32>,
    pill_presented_instant: Option<Instant>,
    confirm_presented_time: Option<u32>,
    desired_editing: bool,
    focused_editing: bool,
    // Local draft only. The accepted command lives in context.
    command: String,
    /// Insertion point inside `command`, counted in Unicode scalar values
    /// (0 = before the first character, `command.chars().count()` = at the
    /// end). A click inside the editing pill moves it; typing inserts there.
    caret: usize,
    /// Selection anchor (character index). When set and different from
    /// `caret`, the range between them is selected.
    anchor: Option<usize>,
    /// Input-method composition preview shown after the draft.
    marked: String,
    /// Rendered editor caret (pill-local pixels) for IME candidate placement.
    editor_caret: Option<Rect>,
    shared: Shared,
    context: HudContext,
    animation: Animation,
    expanding_since: Option<Instant>,
    replay: Option<VisualReplay>,
    fading: bool,
    canvas: Option<Canvas>,
    canvas_presentation: HudPresentation,
    replay_visible: bool,
    pill: Option<Pixmap>,
    next_frame: Instant,
    transient: bool,
    live: bool,
    retired: bool,
    deferred: bool,
    captures: Vec<bool>,
    countdown: Option<String>,
    expired_presentation: Option<u64>,
    last_panel_gen: Option<u64>,
    /// A drag moved the pill; the next loop re-runs layout, not just paint.
    drag_repaint: bool,
    options: HudOptions,
}

impl<S: Surfaces> Hud<S> {
    #[cfg(test)]
    fn new(windows: S, events: Events) -> Self {
        Self::with_top_offset(windows, events, DEFAULT_TOP_OFFSET)
    }

    #[cfg(test)]
    fn with_top_offset(windows: S, events: Events, top_offset: u32) -> Self {
        Self::with_options(
            windows,
            events,
            HudOptions {
                top_offset,
                style: HudStyle::Pill,
                scale: None,
                ..Default::default()
            },
            Shared::default(),
        )
    }

    fn with_options(windows: S, events: Events, options: HudOptions, shared: Shared) -> Self {
        Self {
            chrome: Chrome::default(),
            windows,
            events,
            renderer: Renderer::new(),
            scene: None,
            workspace: Rect {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            },
            dock_id: String::new(),
            layout: None,
            hidden: 0,
            mapped: false,
            pending_remap: false,
            displayed: None,
            prior_toggles: Vec::new(),
            confirm_armed_at: None,
            pill_presented_time: None,
            pill_presented_instant: None,
            confirm_presented_time: None,
            desired_editing: false,
            focused_editing: false,
            command: String::new(),
            caret: 0,
            anchor: None,
            marked: String::new(),
            editor_caret: None,
            countdown: None,
            expired_presentation: None,
            last_panel_gen: Some(0),
            drag_repaint: false,
            options,
            shared,
            context: HudContext::default(),
            animation: Animation::default(),
            expanding_since: None,
            replay: None,
            fading: false,
            canvas: None,
            canvas_presentation: HudPresentation::None,
            replay_visible: false,
            pill: None,
            next_frame: Instant::now(),
            transient: false,
            live: false,
            retired: false,
            deferred: false,
            captures: vec![],
        }
    }

    fn present_context(&mut self, scene: Scene, context: Option<HudContext>) -> ResultOf<()> {
        let live = context.is_some();
        let context = context.unwrap_or_default();
        if matches!(context.presentation, HudPresentation::Trusted(_))
            && !self.windows.supports_confirmation()
        {
            return Err(OverlayError::Unavailable(
                I18nCatalog::new(self.options.locale)
                    .text(MsgKey::CheckUnavailable)
                    .into(),
            ));
        }
        let reset = !live || !self.live || self.context.generation_id != context.generation_id;
        self.live = live;
        self.retired = false;
        self.accept_pending(context.generation_id);
        if reset || self.scene.as_ref().is_none_or(|old| old.pill != scene.pill) {
            // A pill state change retires motion cues, never the words just
            // heard: they stay until their hold ends or a surface owns the HUD.
            self.animation.retire_motion();
            if matches!(scene.pill, PillState::Running | PillState::Listening) {
                self.chrome.motion.done = None;
            }
            let running = live && scene.pill == PillState::Running;
            self.shared
                .trail
                .lock()
                .unwrap()
                .reset(running.then_some(context.generation_id));
        }
        let exclusive = !matches!(context.presentation, HudPresentation::None);
        if exclusive {
            self.animation.partial.clear();
        }
        if exclusive
            || !matches!(
                scene.pill,
                PillState::Ready | PillState::Listening | PillState::Paused
            )
        {
            self.replay = None;
        }
        self.context = context;
        // A voice turn enters Running through an interrupt that retires the
        // cues heard while Listening. Seed the spoken command so the pill
        // keeps showing the words, bouncing bars, and its 5 s Listening
        // fallback instead of empty Thinking/Running labels.
        if scene.pill == PillState::Running && self.context.voice {
            let command = self
                .context
                .command
                .as_deref()
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .map(|c| c.split_whitespace().collect::<Vec<_>>().join(" "));
            if let Some(command) = command
                && self.animation.partial.is_empty()
            {
                self.animation.hear(command, Instant::now());
            }
        }
        if let Err(error) = self.present(scene, true) {
            if exclusive {
                // Discard the retained frame before releasing the ticket. A
                // partial map or a failed layout acknowledgement may already
                // have exposed pixels, even though the request failed.
                self.scene = None;
                self.context = HudContext::default();
                self.layout = None;
                self.displayed = None;
                self.deferred = false;
                self.desired_editing = false;
                self.set_mapped(false)?;
            }
            return Err(error);
        }
        *self.shared.trusted.lock().unwrap() = match &self.context.presentation {
            HudPresentation::Trusted(card) => Some(card.clone()),
            _ => None,
        };
        Ok(())
    }

    fn request(&mut self, command: Command) -> ResultOf<()> {
        match command {
            Command::Wake => Ok(()),
            Command::SkinReady => {
                if self.chrome.loaded() {
                    self.redraw_chrome()?;
                }
                Ok(())
            }
            Command::TogglePanel => {
                if self.scene.is_none() {
                    self.present_ready()?;
                }
                let can_open = self
                    .scene
                    .as_ref()
                    .is_some_and(|s| Chrome::allows_panel(&s.pill, &self.context.presentation));
                if can_open {
                    self.chrome.toggle(&self.options.skin);
                    self.redraw_chrome()?;
                }
                Ok(())
            }
            Command::Locale(v) => {
                if self.options.locale == v {
                    return Ok(());
                }
                self.options.locale = v;
                self.relayout()
            }
            Command::Skin(v) => {
                self.options.skin = v.clone();
                self.chrome.select(v);
                self.redraw_chrome()
            }
            Command::Style(v) => {
                self.chrome.remember_style(self.options.style);
                self.options.style = v;
                self.relayout()
            }
            Command::Anchor(v) => {
                self.options.anchor = v;
                self.relayout()
            }
            Command::Position(v) => {
                self.options.position = v;
                self.relayout()
            }
            Command::Tray(v) => {
                if self.chrome.tray == v {
                    return Ok(());
                }
                self.chrome.tray = v;
                self.relayout()
            }
            Command::Panel(v) => {
                let mute_changed = self.chrome.model.settings.muted != v.settings.muted;
                if self.chrome.model == *v {
                    return Ok(());
                }
                let rec_changed = self.chrome.model.recording != v.recording;
                let rec_active_changed =
                    self.chrome.model.recording.is_active() != v.recording.is_active();
                if mute_changed {
                    self.accept_pending(self.context.generation_id);
                    self.animation.partial.clear();
                }
                self.chrome.model = *v;
                self.chrome.invalidate();
                if rec_active_changed {
                    // present() already paints and acknowledges this layout in one frame.
                    return self.relayout();
                }
                if rec_changed && let Some(layout) = &mut self.layout {
                    layout.update_recording(&self.chrome.model.recording);
                }
                if self.chrome.open || mute_changed || rec_changed {
                    self.redraw_chrome()?;
                }
                Ok(())
            }
            Command::Outcome(v) => {
                self.chrome.motion.done = v.is_success().then(Instant::now);
                if self.chrome.compact {
                    self.redraw_chrome()?;
                }
                Ok(())
            }
            Command::Replay(steps) => {
                if !self.windows.supports_transient_canvas()
                    || self.context.presentation != HudPresentation::None
                    || self.scene.as_ref().is_some_and(|s| {
                        !matches!(
                            s.pill,
                            PillState::Ready | PillState::Listening | PillState::Paused
                        )
                    })
                {
                    return Err(OverlayError::Unavailable(
                        I18nCatalog::new(self.options.locale)
                            .text(if self.windows.supports_transient_canvas() {
                                MsgKey::PanelReplayBusy
                            } else {
                                MsgKey::ActivityReplayUnavailable
                            })
                            .into(),
                    ));
                }
                if self.scene.is_none() {
                    self.live = true;
                    self.present(
                        Scene {
                            revision: 0,
                            bounds: self.windows.workspace()?,
                            shapes: vec![],
                            pill: PillState::Ready,
                        },
                        true,
                    )?;
                }
                let replay = VisualReplay::new(
                    steps,
                    &self.renderer.displays,
                    self.workspace,
                    Instant::now(),
                )
                .ok_or_else(|| {
                    OverlayError::Unavailable(
                        I18nCatalog::new(self.options.locale)
                            .text(MsgKey::ActivityReplayUnavailable)
                            .into(),
                    )
                })?;
                self.replay = Some(replay);
                self.redraw_replay()
            }
            Command::CancelReplay => {
                if self.replay.take().is_some() {
                    self.redraw_replay()?;
                }
                Ok(())
            }
            Command::ClearTrusted(id) => {
                if let HudPresentation::Trusted(card) = &self.context.presentation
                    && card.presentation_id() == id
                {
                    let was_agent = matches!(card, TrustedPresentation::AgentPermission { .. });
                    self.context.presentation = HudPresentation::None;
                    *self.shared.trusted.lock().unwrap() = None;
                    self.shared.slot.dismiss(None);
                    if let Some(mut scene) = self.scene.clone() {
                        if matches!(scene.pill, PillState::Reviewing(_)) || was_agent {
                            scene.pill = PillState::Ready;
                        }
                        self.present(scene, true)?;
                    }
                }
                Ok(())
            }
            Command::Reserved(ticket, scene, context) => {
                let slot = self.shared.slot.clone();
                slot.commit(ticket, || self.present_context(scene, Some(context)))
            }
            Command::Present(scene, context) => {
                self.present_context(scene, context)?;
                self.shared.slot.dismiss(None);
                Ok(())
            }
            Command::Finish(scene, context) => {
                self.retired = false;
                self.replay = None;
                self.accept_pending(self.context.generation_id);
                self.animation.finish_turn();
                self.shared
                    .feedback
                    .lock()
                    .unwrap()
                    .drain(context.generation_id);
                self.context = context;
                self.present(scene, true)?;
                *self.shared.trusted.lock().unwrap() = None;
                self.shared.slot.dismiss(None);
                Ok(())
            }
            Command::Hide => {
                let strategy = self.windows.capture_strategy()?;
                self.record_strategy(strategy);
                let hide = strategy == CaptureStrategy::Hide;
                self.captures.push(hide);
                if hide {
                    self.hide()?;
                }
                Ok(())
            }
            Command::Restore => {
                if self
                    .captures
                    .pop()
                    .unwrap_or(self.deferred || self.pending_remap || self.hidden > 0)
                {
                    self.restore()?;
                }
                Ok(())
            }
            Command::ForceHide => {
                self.record_strategy(CaptureStrategy::Hide);
                self.hide()
            }
            Command::ForceRestore => self.restore(),
        }
    }

    fn redraw_replay(&mut self) -> ResultOf<()> {
        if self.hidden > 0 {
            self.deferred = true;
            return Ok(());
        }
        self.paint(Instant::now(), false, false)
    }

    fn record_strategy(&self, strategy: CaptureStrategy) {
        if let Some(layout) = &self.layout {
            *self.shared.diagnostics.lock().unwrap() = Some((layout.scale, strategy));
        }
    }

    fn set_mapped(&mut self, visible: bool) -> ResultOf<()> {
        if self.mapped != visible || self.pending_remap {
            // Either transition can leave just one surface visible.
            self.mapped = false;
            self.pending_remap = true;
            self.windows.set_visible(visible)?;
            self.mapped = visible;
            self.pending_remap = false;
        }
        Ok(())
    }

    fn set_focus(&mut self, editing: bool) -> ResultOf<()> {
        if self.focused_editing != editing {
            if editing {
                self.windows.sync_edit_draft(&self.command)?;
                self.windows.sync_edit_caret(&self.command, self.caret)?;
            }
            self.windows.set_editing(editing)?;
            self.focused_editing = editing;
        }
        Ok(())
    }

    fn hide(&mut self) -> ResultOf<()> {
        if self.hidden == 0 && (self.mapped || self.pending_remap) {
            self.set_focus(false)?;
            self.set_mapped(false)?;
            // The native editor drops its composition preview when focus
            // leaves; a preview cannot survive the hide either.
            self.marked.clear();
        }
        self.hidden += 1;
        Ok(())
    }

    fn layout_settled(&self, now: Instant) -> bool {
        self.confirm_ready(now) && self.prior_toggles.iter().all(|p| now >= p.expires)
    }

    fn confirm_ready(&self, now: Instant) -> bool {
        self.confirm_armed_at.is_none_or(|until| now >= until)
    }

    /// Commit only what the user can see. Hidden or failed frames cannot
    /// move the input barrier or grant keyboard focus.
    fn acknowledge_layout(&mut self) -> ResultOf<()> {
        if self.hidden != 0 || !self.mapped || self.pending_remap || self.deferred {
            return Ok(());
        }
        let next = self
            .layout
            .as_ref()
            .unwrap()
            .interactive(&self.scene.as_ref().unwrap().pill);
        if self.displayed != Some(next) {
            let old_presented_at = self.pill_presented_time;
            self.pill_presented_time = self.windows.presentation_time()?;
            let now = Instant::now();
            self.pill_presented_instant = Some(now);
            let until = now + LAYOUT_SETTLE;
            // Pause/Play or the microphone button may be the trailing control.
            let previous = self.displayed.and_then(|old| {
                old.toggle.or_else(|| {
                    old.voice.map(|v| {
                        (
                            v,
                            Rect {
                                x: old.bounds.x.saturating_add(v.x),
                                y: old.bounds.y.saturating_add(v.y),
                                ..v
                            },
                        )
                    })
                })
            });
            if let Some((local, screen)) = previous {
                let paused = self.displayed.is_some_and(|old| old.paused);
                if self.prior_toggles.len() == 8 {
                    self.prior_toggles.remove(0);
                }
                self.prior_toggles.push(PriorToggle {
                    local,
                    screen,
                    paused,
                    // A growing Pill changes local coordinates only. Fresh
                    // presses on its body must not hit an old trailing control.
                    expires: if next.toggle.is_some_and(|(_, target)| target == screen) {
                        now
                    } else {
                        until
                    },
                    presented_at: old_presented_at,
                    replaced_at: self.pill_presented_time,
                    drained: false,
                });
            }
            if next.confirm.is_none() && next.permission_id.is_none() {
                self.confirm_armed_at = None;
                self.confirm_presented_time = None;
            } else if self.displayed.is_none_or(|old| {
                old.confirm != next.confirm
                    || old.review != next.review
                    || next.permission_id.is_some()
            }) {
                self.confirm_armed_at = Some(until);
                self.confirm_presented_time = self.pill_presented_time;
            }
            self.displayed = Some(next);
        }
        self.set_focus(self.desired_editing)
    }

    fn restore(&mut self) -> ResultOf<()> {
        self.hidden = self.hidden.saturating_sub(1);
        if self.hidden != 0 || self.scene.is_none() {
            return Ok(());
        }
        // Expire transient marks against the current clock while still
        // unmapped. Canvas::update repairs only the affected regions.
        let now = Instant::now();
        let full = self.deferred;
        let retired = self.retire_cues();
        let changed = self.live && !self.retired && self.accept_pending(self.context.generation_id);
        self.pending_remap |= !self.mapped;
        let due = self.chrome.motion.next.is_some_and(|at| now >= at);
        if full
            || changed
            || self.animation.active()
            || self.replay.is_some()
            || self.fading
            || retired
            || due
        {
            self.deferred = true;
            self.paint(now, full || changed || retired || due, full)?;
        }
        self.deferred = false;
        self.set_mapped(true)?;
        self.acknowledge_layout()
    }

    fn accept_pending(&mut self, generation: u64) -> bool {
        let pending = self.shared.feedback.lock().unwrap().drain(generation);
        let Some(scene) = &self.scene else {
            return false;
        };
        let mut repaint = false;
        for mut cue in pending {
            repaint |= match &mut cue.kind {
                HudCueKind::Partial(text) => {
                    // Keep the transcript visible outside Listening too: a
                    // running or paused turn should still show what was heard.
                    if self.chrome.model.settings.muted
                        || self.context.presentation != HudPresentation::None
                        || scene.pill == PillState::Editing
                    {
                        continue;
                    }
                    if text.contains(char::is_control) || text.trim() != text {
                        *text = text.split_whitespace().collect::<Vec<_>>().join(" ");
                    }
                    if *text == self.animation.partial {
                        continue;
                    }
                    if self.animation.partial.is_empty() && !self.chrome.compact {
                        let now = Instant::now();
                        self.expanding_since = Some(now);
                        self.next_frame = now + FRAME;
                    }
                    if self.animation.partial_at.is_some() {
                        // The held transcript stays for the speaking window
                        // before "Listening" returns, with the bars bouncing.
                        self.next_frame = (self.next_frame).min(cue.at + SPEAKING_WINDOW);
                    }
                    true
                }
                HudCueKind::Phase(_) | HudCueKind::ActionFinished => true,
                _ => false,
            };
            self.animation.accept(
                &scene.pill,
                cue,
                self.windows.supports_partial_canvas_updates(),
            );
        }
        repaint
    }

    /// True while the pill presents live speech: Listening, or a voice turn
    /// that keeps the listening look. The bars bounce and frames run at
    /// FRAME cadence only within the 5 s speaking window after speech.
    fn speaking_now(&self, now: Instant) -> bool {
        let Some(scene) = &self.scene else {
            return false;
        };
        let listens = scene.pill == PillState::Listening
            || (scene.pill == PillState::Running && self.context.voice);
        listens
            && !self.chrome.model.settings.muted
            && self.context.presentation == HudPresentation::None
            && self.animation.speaking(now)
    }

    fn pause_reason(&self, scene: &Scene) -> Option<String> {
        self.context
            .error
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .filter(|_| scene.pill == PillState::Paused)
            .map(str::to_owned)
    }

    fn layout(&mut self, scene: &Scene) -> ResultOf<PillLayout> {
        let mut displays = self.windows.displays()?;
        for m in &mut displays {
            m.scale_factor = match self.options.scale {
                Some(s) if s.is_finite() => s as f64,
                _ => self.windows.ui_scale(m)? as f64,
            };
        }
        displays
            .sort_by(|a, b| (a.bounds.x, a.bounds.y, &a.id).cmp(&(b.bounds.x, b.bounds.y, &b.id)));
        if displays != self.renderer.displays {
            self.replay = None;
            self.canvas = None;
        }
        let chosen = self
            .options
            .monitor_id
            .as_deref()
            .and_then(|id| displays.iter().find(|d| d.id == id))
            .or_else(|| displays.iter().find(|d| d.primary))
            .or_else(|| displays.first())
            .cloned()
            .unwrap_or(crate::desktop::MonitorInfo {
                id: String::new(),
                bounds: self.workspace,
                scale_factor: 1.0,
                primary: true,
                work_area: None,
            });
        self.dock_id = chosen.id.clone();
        let dock = chosen
            .work_area
            .and_then(|work| layout::intersection(chosen.bounds, work))
            .unwrap_or(chosen.bounds);
        let mut options = self.options.clone();
        options.scale = Some(chosen.scale_factor as f32);
        self.renderer.displays = displays;
        let reason = self.pause_reason(scene);
        Ok(PillLayout::layout(
            scene,
            dock,
            options,
            &self.context.presentation,
            reason.as_deref(),
            &mut self.renderer.fonts,
            self.windows.supports_confirmation(),
        ))
    }

    fn present(&mut self, scene: Scene, authoritative: bool) -> ResultOf<()> {
        let workspace = self.windows.workspace()?;
        let mut layout = self.layout(&scene)?;
        self.chrome.configure(
            &scene.pill,
            &self.context.presentation,
            self.live,
            &self.options,
            &mut layout,
        );
        if self.canvas_presentation == self.context.presentation
            && let Some(previous) = self.layout.as_ref().and_then(|l| l.card.as_ref())
            && let Some(card) = &mut layout.card
        {
            card.scroll = previous.scroll.min(card.overflow);
        }
        let transient = self.windows.supports_transient_canvas();

        let full = self.canvas.is_none()
            || workspace != self.workspace
            || self.canvas_presentation != self.context.presentation
            || self
                .layout
                .as_ref()
                .is_none_or(|old| old.scale != layout.scale || old.locale != layout.locale)
            || transient != self.transient
            || self.scene.as_ref().is_none_or(|old| {
                (!scene.shapes.is_empty() && old.bounds != scene.bounds)
                    || matches!(old.pill, PillState::Reviewing(_))
                        != matches!(scene.pill, PillState::Reviewing(_))
                    || old.shapes != scene.shapes
            });
        if full {
            self.replay_visible = false;
            self.canvas = Some(Canvas::new(self.renderer.annotations(
                &scene,
                workspace,
                &self.context.presentation,
                layout.scale,
            )?));
            self.canvas_presentation = self.context.presentation.clone();
        }
        if authoritative {
            self.desired_editing = scene.pill == PillState::Editing;
            if !self.desired_editing {
                self.command.clear();
                self.caret = 0;
                self.anchor = None;
                self.marked.clear();
                self.editor_caret = None;
            }
        }
        let now = Instant::now();
        self.countdown = scene.pill.countdown(now);
        self.transient = transient;
        self.workspace = workspace;
        self.layout = Some(layout);
        self.scene = Some(scene);
        self.next_frame = now + FRAME;
        let upload_canvas = full || self.deferred || self.windows.take_canvas_reset();
        // The retained pixels may already differ from the server's copy.
        // Clear this flag only once the entire presentation has succeeded.
        self.deferred = true;
        if self.hidden == 0 {
            self.pending_remap |= !self.mapped;
            self.paint(now, true, upload_canvas)?;
            self.deferred = false;
            self.set_mapped(true)?;
            self.acknowledge_layout()?;
        }
        Ok(())
    }

    fn retire_cues(&mut self) -> bool {
        let minimum = self.shared.minimum_generation.load(Ordering::Acquire);
        if !self.live || self.retired || self.context.generation_id >= minimum {
            return false;
        }
        self.retired = true;
        self.shared.feedback.lock().unwrap().drain(minimum);
        self.shared.trail.lock().unwrap().reset(None);
        self.animation = Animation::default();
        self.context.command = None;
        self.context.presentation = HudPresentation::None;
        true
    }

    /// Mirror the quoted transcript for surfaces that cannot see the pill.
    fn publish_transcript(&self, state: &PillState) {
        let quoted = matches!(
            state,
            PillState::Listening | PillState::Running | PillState::Paused
        );
        let text = self.animation.partial.trim();
        let quote = (quoted && !self.chrome.model.settings.muted && !text.is_empty()).then(|| {
            match text.char_indices().nth(TRANSCRIPT_SUMMARY) {
                Some((index, _)) => text[..index].to_owned(),
                None => text.to_owned(),
            }
        });
        let mut current = self.shared.transcript.lock().unwrap();
        if *current != quote {
            *current = quote;
        }
    }

    fn paint(&mut self, now: Instant, repaint: bool, full: bool) -> ResultOf<()> {
        let retired = self.retire_cues();
        let expired = self.animation.expire_phase(now);
        // The transcript outlives the recognition, not the pill. An editor or
        // a trusted card owns the surface, so the text retracts at once there.
        let retracted = !matches!(
            self.scene.as_ref().map(|s| &s.pill),
            Some(PillState::Editing)
        ) && self.context.presentation == HudPresentation::None
            && self.animation.expire_partial(now);
        if expired && self.chrome.compact {
            self.chrome.motion.request_frame(now);
        }
        let repaint = retired || retracted || (expired && !self.chrome.compact) || repaint;
        let scene = self.scene.as_ref().unwrap();
        let state = &scene.pill;
        let layout = self.layout.as_ref().unwrap();
        // A generation can retire between presentations, including while hidden.
        // Remove the pinned pixels from the retained base before uploading again.
        let clear_preview = self.retired && self.canvas_presentation != HudPresentation::None;
        if clear_preview {
            self.canvas = Some(Canvas::new(self.renderer.annotations(
                scene,
                self.workspace,
                &HudPresentation::None,
                layout.scale,
            )?));
            self.canvas_presentation = HudPresentation::None;
        }
        let full = full || clear_preview;
        let compact = self.chrome.compact;
        if compact && repaint {
            self.pill = Some(self.chrome.draw(
                self.layout.as_mut().unwrap(),
                &self.options,
                state,
                &self.animation,
                now,
                &mut self.renderer.fonts,
            )?);
        }
        // Publish before borrowing the layout: readers never see the pill's
        // transcript rows until the frame that draws them.
        self.publish_transcript(state);
        let selection = self.selection();
        let layout = self.layout.as_mut().unwrap();
        if self.animation.partial.is_empty() || compact {
            self.expanding_since = None;
        }
        let voice_turn = *state == PillState::Running && self.context.voice;
        let speaking_now = (*state == PillState::Listening || voice_turn)
            .then(|| {
                (!self.chrome.model.settings.muted
                    && self.context.presentation == HudPresentation::None)
                    .then(|| self.animation.speaking_phase(now))
                    .flatten()
            })
            .flatten();
        if repaint && !compact {
            layout.muted = self.chrome.model.settings.muted;
            if (*state == PillState::Listening || voice_turn) && layout.card.is_none() {
                let fraction = if self.animation.partial.is_empty() {
                    0.
                } else if let Some(start) = self.expanding_since {
                    let t = now.saturating_duration_since(start).as_secs_f32()
                        / SPEECH_EXPANSION.as_secs_f32();
                    1. - (1. - t.min(1.)).powi(2)
                } else {
                    1.
                };
                if !layout.speech_width(fraction) {
                    self.expanding_since = None;
                }
            }
            self.chrome.ensure_panel_view(
                layout,
                &self.options,
                state,
                &mut self.renderer.fonts,
            )?;
            let draft;
            // The visual caret sits after the composition preview while an
            // input method is composing, so it follows each typed letter.
            let mut visual_caret = self.caret;
            // A voice-committed turn shows its spoken words and bouncing bars
            // for the whole speaking window; other running turns (typed or
            // model-driven) keep the plain Thinking/Running labels.
            let text = match state {
                PillState::Editing if self.marked.is_empty() => self.command.as_str(),
                PillState::Editing => {
                    let head = self.caret.min(self.command.chars().count());
                    let before: String = self.command.chars().take(head).collect();
                    let after: String = self.command.chars().skip(head).collect();
                    draft = format!("{before}{}{after}", self.marked);
                    visual_caret = head + self.marked.chars().count();
                    draft.as_str()
                }
                PillState::Listening => &self.animation.partial,
                PillState::Running if voice_turn => &self.animation.partial,
                // The last utterance stays readable while the turn runs or
                // pauses; a placeholder or a trusted card has no room for it.
                _ if self.context.command.is_some()
                    && !self.chrome.model.settings.muted
                    && self.context.presentation == HudPresentation::None =>
                {
                    &self.animation.partial
                }
                // With no utterance in flight, a named task is what the user
                // reads at the top of the screen while work goes on.
                _ if let Some(task) = self
                    .context
                    .task
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .filter(|_| self.context.presentation == HudPresentation::None) =>
                {
                    task
                }
                _ => "",
            };
            self.pill = Some(self.renderer.pill_with_reason(
                state,
                layout,
                text,
                self.animation.phase(),
                layout.reason.as_deref(),
                speaking_now,
                voice_turn,
                visual_caret,
                selection,
            )?);
            self.editor_caret = self.renderer.caret;
        }
        let partial = self.windows.supports_partial_canvas_updates();
        let mut cues = self.animation.cues(now, partial);
        if !self.live
            || !self.transient
            || matches!(state, PillState::Reviewing(_))
            || self.context.presentation != HudPresentation::None
        {
            cues = Cues::default();
        } else if !self.retired {
            self.shared.trail.lock().unwrap().paint(now, &mut cues);
        }
        self.fading = !cues.trail.is_empty();
        if let Some(replay) = &self.replay
            && (!self.transient || !replay.paint(now, &mut cues))
        {
            self.replay = None;
        }
        let transition = self.replay_visible != self.replay.is_some();
        if transition {
            self.replay_visible = self.replay.is_some();
            let base = if self.replay_visible {
                Pixmap::new(self.workspace.width, self.workspace.height).unwrap()
            } else {
                self.renderer.annotations(
                    scene,
                    self.workspace,
                    &self.canvas_presentation,
                    layout.scale,
                )?
            };
            self.canvas = Some(Canvas::new(base));
        }
        let full = full || transition;
        let canvas = self.canvas.as_mut().unwrap();
        let damage = canvas.update(
            &mut self.renderer,
            cues,
            self.workspace,
            layout,
            &self.chrome,
        );
        let pill = self.pill.as_ref().unwrap();
        let panel_dirty = self.last_panel_gen != Some(self.chrome.panel_gen);
        if full || repaint || panel_dirty || !damage.is_empty() {
            let face = if matches!(state, PillState::Reviewing(_))
                || matches!(self.context.presentation, HudPresentation::Trusted(_))
            {
                FaceKind::Trusted
            } else if self.chrome.compact {
                FaceKind::Companion
            } else {
                FaceKind::Pill
            };
            let pill_input = self
                .chrome
                .input(layout)
                .filter(|_| *state != PillState::Terminated)
                .map(|rect| InputShape {
                    rect,
                    radius_px: if compact { 0 } else { layout.radius() },
                });
            let panel_input = self.chrome.view.as_ref().map(|p| InputShape {
                rect: Rect {
                    x: 0,
                    y: 0,
                    width: p.pixels.width(),
                    height: p.pixels.height(),
                },
                radius_px: p.radius_px,
            });
            self.windows.draw_update(DrawUpdate {
                canvas: (full || !damage.is_empty()).then_some(&canvas.pixels),
                damage: (!full).then_some(&damage),
                workspace: self.workspace,
                pill_bounds: layout.bounds,
                pill,
                panel: self.chrome.view.as_ref().map(|p| (&p.pixels, p.bounds)),
                panel_dirty,
                pill_dirty: repaint,
                pill_damage: None,
                dock_id: &self.dock_id,
                face,
                pill_input,
                panel_input,
                pill_caret: self.editor_caret,
            })?;
            self.last_panel_gen = Some(self.chrome.panel_gen);
        }
        Ok(())
    }

    /// Sorted selection range in character indices, if a non-empty range is
    /// selected.
    fn selection(&self) -> Option<(usize, usize)> {
        if !self.marked.is_empty() {
            return None;
        }
        let count = self.command.chars().count();
        let caret = self.caret.min(count);
        let anchor = self.anchor?.min(count);
        (anchor != caret).then(|| (anchor.min(caret), anchor.max(caret)))
    }

    fn byte_of(&self, char_index: usize) -> usize {
        self.command
            .char_indices()
            .nth(char_index)
            .map_or(self.command.len(), |(i, _)| i)
    }

    fn selected_text(&self) -> Option<String> {
        let (start, end) = self.selection()?;
        Some(
            self.command
                .chars()
                .skip(start)
                .take(end - start)
                .collect(),
        )
    }

    /// Delete the selected range and place the caret at its start.
    fn delete_selection(&mut self) -> bool {
        let Some((start, end)) = self.selection() else {
            return false;
        };
        let (a, b) = (self.byte_of(start), self.byte_of(end));
        self.command.replace_range(a..b, "");
        self.caret = start;
        self.anchor = None;
        true
    }

    /// Insert text at the current caret (replacing a selection), advancing the
    /// caret past it so the next keystroke continues from the same place.
    fn insert_at_caret(&mut self, text: &str) {
        self.delete_selection();
        let count = self.command.chars().count();
        let at = self.caret.min(count);
        let byte = self.byte_of(at);
        self.command.insert_str(byte, text);
        self.caret = at + text.chars().count();
        self.anchor = None;
        let _ = self.windows.sync_edit_caret(&self.command, self.caret);
    }

    /// Move the caret by `step` characters while extending the selection.
    fn extend_caret(&mut self, step: isize) {
        let count = self.command.chars().count() as isize;
        let anchor = self.anchor.unwrap_or(self.caret).min(count as usize);
        let next = (self.caret as isize + step).clamp(0, count) as usize;
        self.anchor = Some(anchor);
        self.caret = next;
        if self.anchor == Some(self.caret) {
            self.anchor = None;
        }
        let _ = self.windows.sync_edit_caret(&self.command, self.caret);
    }

    fn extend_caret_to(&mut self, index: usize) {
        let count = self.command.chars().count();
        let anchor = self.anchor.unwrap_or(self.caret).min(count);
        let next = if index == usize::MAX { count } else { index.min(count) };
        self.anchor = Some(anchor);
        self.caret = next;
        if self.anchor == Some(self.caret) {
            self.anchor = None;
        }
        let _ = self.windows.sync_edit_caret(&self.command, self.caret);
    }

    fn select_all(&mut self) {
        let count = self.command.chars().count();
        if count == 0 {
            self.anchor = None;
            self.caret = 0;
            return;
        }
        self.anchor = Some(0);
        self.caret = count;
        let _ = self.windows.sync_edit_caret(&self.command, self.caret);
    }

    /// Copy the selected text (or the whole draft when nothing is selected).
    fn copy(&mut self) -> bool {
        let text = self
            .selected_text()
            .unwrap_or_else(|| self.command.clone());
        if text.is_empty() {
            return false;
        }
        let _ = self.windows.set_clipboard(&text);
        true
    }

    fn cut(&mut self) -> bool {
        let Some(_) = self.selected_text() else {
            return false;
        };
        self.copy();
        self.delete_selection();
        let _ = self.windows.sync_edit_caret(&self.command, self.caret);
        true
    }

    fn paste(&mut self, text: &str) -> bool {
        let text: String = text
            .chars()
            .map(|c| match c {
                '\r' | '\n' | '\t' => ' ',
                c if c.is_control() => ' ',
                c => c,
            })
            .collect();
        if text.is_empty() {
            return false;
        }
        self.insert_at_caret(&text);
        true
    }

    fn backspace_at_caret(&mut self) {
        if self.delete_selection() {
            let _ = self.windows.sync_edit_caret(&self.command, self.caret);
            return;
        }
        let count = self.command.chars().count();
        let at = self.caret.min(count);
        if at == 0 {
            return;
        }
        let start = self.byte_of(at - 1);
        let end = self.byte_of(at);
        self.command.replace_range(start..end, "");
        self.caret = at - 1;
        self.anchor = None;
        let _ = self.windows.sync_edit_caret(&self.command, self.caret);
    }

    fn delete_at_caret(&mut self) {
        if self.delete_selection() {
            let _ = self.windows.sync_edit_caret(&self.command, self.caret);
            return;
        }
        let count = self.command.chars().count();
        let at = self.caret.min(count);
        if at >= count {
            return;
        }
        let start = self.byte_of(at);
        let end = self.byte_of(at + 1);
        self.command.replace_range(start..end, "");
        self.anchor = None;
        let _ = self.windows.sync_edit_caret(&self.command, self.caret);
    }

    /// A click inside the editing field places the caret at the character
    /// boundary nearest the pointer. Clicks outside the field keep their old
    /// meaning, and an active input-method composition is left alone.
    fn place_caret(&mut self, editor: Rect, local: (i32, i32)) -> bool {
        if !self.desired_editing || !self.marked.is_empty() {
            return false;
        }
        if !editor.contains(local.0, local.1) {
            return false;
        }
        let Some(layout) = self.layout.as_ref() else {
            return false;
        };
        let text = self.command.clone();
        let index = self
            .renderer
            .editor_index(editor, layout.scale, &text, local.0);
        let index = index.min(self.command.chars().count());
        if index == self.caret && self.anchor.is_none() {
            return false;
        }
        self.caret = index;
        self.anchor = None;
        let _ = self.windows.sync_edit_caret(&self.command, index);
        true
    }

    fn finish_edit(&mut self) -> ResultOf<String> {
        self.desired_editing = false;
        self.caret = 0;
        self.anchor = None;
        self.marked.clear();
        self.editor_caret = None;
        self.set_focus(false)?;
        Ok(std::mem::take(&mut self.command))
    }

    fn emit(&mut self, event: OverlayEvent) -> ResultOf<()> {
        if self.chrome.open
            && matches!(
                event,
                OverlayEvent::PauseClicked
                    | OverlayEvent::VoiceClicked
                    | OverlayEvent::BeginEdit
                    | OverlayEvent::ResumeClicked
            )
        {
            self.chrome.close();
        }
        match event {
            OverlayEvent::PauseClicked | OverlayEvent::ResumeClicked => {
                // A disappearing focus target must never swallow the toggle.
                if self.replay.take().is_some() {
                    self.deferred = true;
                }
                let result = match event {
                    OverlayEvent::PauseClicked => self.finish_edit(),
                    _ => Ok(String::new()),
                };
                self.events.send(event);
                return result.map(drop);
            }
            OverlayEvent::VoiceClicked => {
                // Switching to voice also ends the local draft.
                let result = self.finish_edit();
                self.events.send(event);
                return result.map(drop);
            }
            OverlayEvent::BeginEdit if self.desired_editing => return Ok(()),
            _ => {}
        }
        self.events.send(event);
        Ok(())
    }

    fn click(
        &mut self,
        state: &PillState,
        local: (i32, i32),
        root: Option<(i32, i32)>,
        server: Option<(u32, bool)>,
        (source, captured_at, allow_companion_toggle): (InputSource, Instant, bool),
    ) -> ResultOf<()> {
        let Some(layout) = &self.layout else {
            return Ok(());
        };
        let now = Instant::now();
        let time = server.map(|(time, _)| time);
        let queued_before_marker = server.is_some_and(|(_, before)| before);
        let delta_ms = time
            .zip(self.pill_presented_time)
            .map(|(e, p)| e.wrapping_sub(p) as i32);
        let predates = queued_before_marker
            || delta_ms.is_some_and(|d| d < 0)
            || (time.is_none() && self.pill_presented_instant.is_some_and(|p| captured_at < p));
        let confirm_settled = self.confirm_ready(captured_at)
            && time
                .zip(self.confirm_presented_time)
                .is_none_or(|(event, presented)| {
                    (event.wrapping_sub(presented) as i32) >= LAYOUT_SETTLE.as_millis() as i32
                });
        let hits_toggle = |(button, screen): (Rect, Rect)| match root {
            Some((x, y)) => screen.contains(x, y) && button.contains(local.0, local.1),
            None => button.contains(local.0, local.1),
        };
        // A stale frame's trailing control keeps the meaning it was drawn with:
        // the frame that showed it decides whether it was Pause or Play.
        let old_toggle = self
            .prior_toggles
            .iter()
            .find(|prior| {
                let eligible = match time.zip(prior.replaced_at) {
                    Some((e, r)) => {
                        let d = e.wrapping_sub(r) as i32;
                        let before_replace = d < 0
                            || (queued_before_marker
                                && prior.replaced_at == self.pill_presented_time
                                && d == 0);
                        let after_present = prior
                            .presented_at
                            .is_none_or(|p| (e.wrapping_sub(p) as i32) >= 0);
                        before_replace && after_present
                    }
                    None => captured_at < prior.expires,
                };
                eligible && hits_toggle((prior.local, prior.screen))
            })
            .map(|prior| prior.paused);
        let current = self.displayed == Some(layout.interactive(state));
        let displayed_toggle = !current
            && !predates
            && self
                .displayed
                .and_then(|d| d.toggle)
                .is_some_and(hits_toggle);
        // A queued X11 event carries both origins. Never authorize a
        // confirmation if its local coordinates belong to a different frame.
        let point = root.map_or(local, |(x, y)| {
            (
                x.saturating_sub(layout.bounds.x),
                y.saturating_sub(layout.bounds.y),
            )
        });
        let event = layout.hit_test(state, point.0, point.1, now, source);
        let stationary_toggle_screen = root.is_some_and(|(x, y)| {
            self.prior_toggles.iter().any(|prior| {
                prior.replaced_at == self.pill_presented_time
                    && prior.screen.contains(x, y)
                    && prior
                        .presented_at
                        .zip(time)
                        .is_none_or(|(p, e)| (e.wrapping_sub(p) as i32) >= 0)
            })
        });
        // Pause/Play and the microphone share one place: both are immediate
        // actions that must not be swallowed by a stale frame.
        let current_toggle = current
            && point == local
            && matches!(
                &event,
                Some(
                    OverlayEvent::PauseClicked
                        | OverlayEvent::ResumeClicked
                        | OverlayEvent::VoiceClicked
                )
            )
            && (!predates || stationary_toggle_screen);
        if old_toggle.is_some() || displayed_toggle || current_toggle {
            // A stale frame's trailing control keeps its meaning even after a
            // failed relayout moved the live layout.
            let trailing = |e: &Option<OverlayEvent>| {
                matches!(
                    e,
                    Some(
                        OverlayEvent::PauseClicked
                            | OverlayEvent::ResumeClicked
                            | OverlayEvent::VoiceClicked
                    )
                )
            };
            let stale = |paused: bool| {
                if paused {
                    OverlayEvent::ResumeClicked
                } else {
                    OverlayEvent::PauseClicked
                }
            };
            let event = if trailing(&event) {
                event.unwrap()
            } else if displayed_toggle {
                stale(self.displayed.is_some_and(|d| d.paused))
            } else {
                stale(old_toggle.unwrap_or(false))
            };
            return self.emit(event);
        }
        if self.hidden != 0
            || predates
            || point != local
            || !current
            || self.deferred
            || self.retired
            || !self.mapped
        {
            return Ok(());
        }
        if *state == PillState::Editing
            && source == InputSource::Physical
            && let Some(editor) = layout.editor
            && editor.contains(point.0, point.1)
        {
            if self.place_caret(editor, local) {
                self.redraw_chrome()?;
            }
            return Ok(());
        }
        if self.chrome.compact {
            // A press on the Companion body starts a drag; a later Click
            // without Press (synthesised / legacy) keeps the toggle.
            if source == InputSource::Physical
                && allow_companion_toggle
                && !self.chrome.dragging()
                && self
                    .chrome
                    .input(layout)
                    .is_some_and(|r| r.contains(point.0, point.1))
            {
                self.chrome.toggle(&self.options.skin);
                self.redraw_chrome()?;
            }
            return Ok(());
        }
        if matches!(
            event,
            Some(OverlayEvent::ConfirmClicked(_) | OverlayEvent::AgentPermissionDecided { .. })
        ) && !confirm_settled
        {
            return Ok(());
        }
        if let Some(event) = event {
            self.emit(event)?;
        } else if source == InputSource::Physical
            && layout.contains(point.0, point.1)
            && Chrome::allows_panel(state, &self.context.presentation)
        {
            // A plain body click toggles the panel here only when no Press has
            // armed a drag candidate: backends that emit Press then Click
            // decide on Release, so a drag never flashes the panel open.
            if !self.chrome.pill_dragging() {
                self.chrome.toggle(&self.options.skin);
                self.redraw_chrome()?;
            }
        }
        Ok(())
    }

    fn poll(&mut self) -> ResultOf<()> {
        let inputs = self.windows.poll()?;
        let retired = self.retire_cues();
        let Some(scene) = &self.scene else {
            return Ok(());
        };
        let state = scene.pill.clone();
        let now = Instant::now();
        let countdown = state.countdown(now);
        let mut repaint = retired || self.countdown != countdown;
        if let PillState::Reviewing(prompt) = &state
            && now >= prompt.deadline
            && self.expired_presentation != Some(prompt.presentation_id)
        {
            self.expired_presentation = Some(prompt.presentation_id);
            self.emit(OverlayEvent::CancelClicked(prompt.review_id))?;
        }
        // Input coordinates are local to the bitmap visible at collection.
        // Commit any DPI/dock change once, after resolving this whole batch.
        let mut redraw = false;
        let panel_gen = self.chrome.panel_gen;
        let has_press = inputs.iter().any(|i| matches!(i, UiInput::Press(..)));
        for input in inputs {
            match input {
                UiInput::Redraw => redraw = true,
                UiInput::Click(x, y, source, captured_at) => {
                    self.click(
                        &state,
                        (x, y),
                        None,
                        None,
                        (source, captured_at, !has_press),
                    )?;
                }
                UiInput::RootClick {
                    source,
                    local,
                    root,
                    time,
                    predates,
                } => {
                    self.click(
                        &state,
                        local,
                        Some(root),
                        Some((time, predates)),
                        (source, now, !has_press),
                    )?;
                }
                _ if self.hidden != 0 => {}
                UiInput::PillClick(x, y) if state == PillState::Editing && !self.chrome.compact => {
                    // Moving the caret inside the command field is a local
                    // edit; layer-shell has no physical pointer to attest, but
                    // no desktop effect is dispatched from this branch.
                    let editor = self.layout.as_ref().and_then(|l| l.editor);
                    if let Some(editor) = editor
                        && editor.contains(x, y)
                        && self.place_caret(editor, (x, y))
                    {
                        repaint = true;
                    }
                }
                UiInput::PillClick(x, y)
                    if !self.chrome.compact
                        && Chrome::allows_panel(&state, &self.context.presentation) =>
                {
                    // Layer-shell can operate ordinary controls but cannot attest a decision.
                    let layout = self.layout.as_ref().unwrap();
                    if layout.contains(x, y) {
                        match layout.hit_test(&state, x, y, now, InputSource::Synthetic) {
                            Some(
                                event @ (OverlayEvent::PauseClicked
                                | OverlayEvent::VoiceClicked
                                | OverlayEvent::ResumeClicked),
                            ) => self.emit(event)?,
                            _ if layout.on_control(x, y) => {}
                            _ => {
                                // Body press: a drag candidate; Release decides
                                // between toggling the panel and moving the pill.
                                let (gx, gy) = (layout.bounds.x + x, layout.bounds.y + y);
                                self.chrome.pill_press((gx, gy), layout);
                            }
                        }
                        repaint = true;
                    }
                }
                UiInput::PanelClick(x, y) if self.last_panel_gen == Some(panel_gen) => {
                    if let Some(action) = self.chrome.panel_click(x, y) {
                        self.shared.actions.send(action);
                    }
                }
                UiInput::PanelScroll(rows) => repaint |= self.chrome.panel_scroll(rows),
                UiInput::PanelHover(point) => repaint |= self.chrome.panel_hover(point),
                UiInput::PanelDrag(x, y, end) => repaint |= self.chrome.panel_drag(x, y, end),
                UiInput::CardScroll(rows) => {
                    let layout = self.layout.as_mut().unwrap();
                    if let Some(card) = &mut layout.card {
                        repaint |= card.scroll_by(rows, layout.scale);
                    }
                }
                UiInput::Leave if self.chrome.compact => {
                    let layout = self.layout.as_ref().unwrap();
                    repaint |= self.chrome.hover(layout, None);
                }
                UiInput::CancelDrag if self.chrome.compact || self.chrome.pill_dragging() => {
                    self.chrome.cancel_drag();
                }
                UiInput::TogglePanel
                    if Chrome::allows_panel(&state, &self.context.presentation) =>
                {
                    self.chrome.toggle(&self.options.skin);
                    repaint = true;
                }
                UiInput::Press(x, y) | UiInput::Motion(x, y) | UiInput::Release(x, y)
                    if self.chrome.compact =>
                {
                    let layout = self.layout.as_ref().unwrap();
                    let hovered = self.chrome.motion.hovered;
                    match self
                        .chrome
                        .pointer(&input, (x, y), layout, &self.options.skin)
                    {
                        PointerEvent::Moving(position) => {
                            self.options.position = Some(position);
                        }
                        PointerEvent::Dropped(position) => {
                            self.options.position = Some(position);
                            self.shared
                                .actions
                                .send(PanelAction::SetHudPosition(position));
                        }
                        PointerEvent::Toggled | PointerEvent::None => {}
                    }
                    repaint |= hovered != self.chrome.motion.hovered
                        || self.chrome.pill_dragging()
                        || matches!(input, UiInput::Release(..));
                }
                UiInput::Press(x, y) | UiInput::Motion(x, y) | UiInput::Release(x, y)
                    if !self.chrome.compact =>
                {
                    self.drag_pill(&state, &input, (x, y));
                    repaint |= (matches!(input, UiInput::Motion(..))
                        && self.chrome.pill_dragging())
                        || matches!(input, UiInput::Release(..));
                }
                UiInput::Escape | UiInput::FocusLost if self.chrome.open => {
                    self.chrome.close();
                    repaint = true;
                }
                _ if self.desired_editing && !self.focused_editing => {}
                UiInput::Text(s) if self.desired_editing => {
                    let text: String = s.chars().filter(|c| !c.is_control()).collect();
                    if !text.is_empty() {
                        self.insert_at_caret(&text);
                        repaint = true;
                    }
                    self.marked.clear();
                }
                UiInput::Caret(index) if self.desired_editing => {
                    let end = self.command.chars().count();
                    let next = index.min(end);
                    if self.caret != next || self.anchor.is_some() || !self.marked.is_empty() {
                        self.caret = next;
                        self.anchor = None;
                        self.marked.clear();
                        let _ = self.windows.sync_edit_caret(&self.command, next);
                        repaint = true;
                    }
                }
                UiInput::Select(index) if self.desired_editing => {
                    // The IME moved its own caret (click, delete); mirror it
                    // by UTF-16 offset converted to a character index.
                    let next = utf16_to_char_index(&self.command, index);
                    if self.caret != next || self.anchor.is_some() {
                        self.caret = next;
                        self.anchor = None;
                        repaint = true;
                    }
                }
                UiInput::Draft(s) if self.desired_editing => {
                    let next: String = s.chars().filter(|c| !c.is_control()).collect();
                    if self.command != next {
                        // A platform input method owns the whole document; the
                        // IME bridge reports its own insertion point through
                        // `Select` right after this snapshot.
                        self.command = next;
                        self.caret = self.caret.min(self.command.chars().count());
                        self.anchor = None;
                        repaint = true;
                    }
                }
                UiInput::Composing(s) if self.desired_editing => {
                    if self.marked != s {
                        self.marked = s;
                        repaint = true;
                    }
                }
                UiInput::Backspace if self.desired_editing => {
                    if self.marked.is_empty() {
                        self.backspace_at_caret();
                        repaint = true;
                    }
                }
                UiInput::CaretStep(step) if self.desired_editing => {
                    // Arrow keys move the caret through the committed draft; an
                    // active composition ends first so the next text lands at
                    // the new caret instead of the old one.
                    let count = self.command.chars().count() as isize;
                    let next = (self.caret as isize + step).clamp(0, count) as usize;
                    if self.caret != next || self.anchor.is_some() || !self.marked.is_empty() {
                        self.caret = next;
                        self.anchor = None;
                        self.marked.clear();
                        let _ = self.windows.sync_edit_caret(&self.command, next);
                        repaint = true;
                    }
                }
                UiInput::ExtendCaret(step) if self.desired_editing => {
                    if self.marked.is_empty() {
                        self.extend_caret(step);
                        repaint = true;
                    }
                }
                UiInput::ExtendCaretTo(index) if self.desired_editing => {
                    if self.marked.is_empty() {
                        self.extend_caret_to(index);
                        repaint = true;
                    }
                }
                UiInput::SelectAll if self.desired_editing => {
                    if self.marked.is_empty() {
                        self.select_all();
                        repaint = true;
                    }
                }
                UiInput::Copy if self.desired_editing => {
                    if self.marked.is_empty() {
                        self.copy();
                    }
                }
                UiInput::Cut if self.desired_editing => {
                    if self.marked.is_empty() && self.cut() {
                        repaint = true;
                    }
                }
                UiInput::Paste(text) if self.desired_editing => {
                    if self.marked.is_empty() && self.paste(&text) {
                        repaint = true;
                    }
                }
                UiInput::Delete if self.desired_editing => {
                    if self.marked.is_empty() {
                        self.delete_at_caret();
                        repaint = true;
                    }
                }
                UiInput::Enter
                    if self.desired_editing
                        && self.marked.is_empty()
                        && !self.command.trim().is_empty() =>
                {
                    let command = self.finish_edit()?;
                    self.emit(OverlayEvent::SubmitCommand(command))?;
                    repaint = true;
                }
                // Escape while composing only cancels the composition; the
                // draft stays and editing continues.
                UiInput::Escape if self.desired_editing && !self.marked.is_empty() => {
                    self.marked.clear();
                    repaint = true;
                }
                UiInput::Escape | UiInput::FocusLost if self.desired_editing => {
                    self.finish_edit()?;
                    self.emit(OverlayEvent::CancelEdit)?;
                    repaint = true;
                }
                UiInput::Escape => {
                    if let PillState::Reviewing(p) = &state {
                        self.emit(OverlayEvent::CancelClicked(p.review_id))?;
                    }
                }
                _ => {}
            }
        }
        repaint |= self.last_panel_gen != Some(self.chrome.panel_gen);
        if std::mem::take(&mut self.drag_repaint) {
            // A moved pillow changes its global layout, not only its pixels.
            return self.relayout();
        }
        // A redraw can displace another trailing control after this batch drains.
        for prior in &mut self.prior_toggles {
            prior.drained = true;
        }
        self.prior_toggles.retain(|p| !p.drained || now < p.expires);
        if redraw {
            return self.present(self.scene.clone().unwrap(), false);
        }
        if self.hidden != 0 {
            self.deferred |= repaint;
            return Ok(());
        }
        self.refresh(now, state, countdown, repaint)
    }

    /// Pill body dragging. Presses on interactive controls are left to the
    /// native Click path (Stop, mic, editor, confirm/cancel); a plain press on
    /// the body starts a drag, a release without movement toggles the panel.
    /// While dragging, the panel stays closed and the follow position is
    /// published to the owner so the persisted spot matches the drop.
    fn drag_pill(&mut self, state: &PillState, input: &UiInput, (x, y): (i32, i32)) {
        let Some(layout) = self.layout.as_ref() else {
            return;
        };
        let allows = Chrome::allows_panel(state, &self.context.presentation);
        let local = (x - layout.bounds.x, y - layout.bounds.y);
        match input {
            UiInput::Press(..) if allows && layout.contains(local.0, local.1) => {
                if !layout.on_control(local.0, local.1) {
                    self.chrome.pill_press((x, y), layout);
                }
            }
            UiInput::Motion(..) => {
                if let Some(position) = self.chrome.pill_move((x, y), layout) {
                    self.options.position = Some(position);
                    self.drag_repaint = true;
                }
            }
            UiInput::Release(..) => match self.chrome.pill_release((x, y), layout) {
                PillDrop::Moved(position) => {
                    self.options.position = Some(position);
                    self.drag_repaint = true;
                    self.shared
                        .actions
                        .send(PanelAction::SetHudPosition(position));
                }
                PillDrop::Click => {
                    if allows {
                        self.chrome.toggle(&self.options.skin);
                    }
                }
                PillDrop::None => {}
            },
            _ => {}
        }
    }

    fn present_ready(&mut self) -> ResultOf<()> {
        let scene = Scene {
            revision: 0,
            bounds: self.windows.workspace()?,
            shapes: vec![],
            pill: PillState::Ready,
        };
        self.live = true;
        self.present(scene, true)
    }

    fn relayout(&mut self) -> ResultOf<()> {
        if let Some(scene) = self.scene.clone() {
            self.present(scene, false)?;
        } else if self.chrome.model.recording.is_active() {
            self.present_ready()?;
        }
        Ok(())
    }

    fn redraw_chrome(&mut self) -> ResultOf<()> {
        if self.scene.is_none() {
            return Ok(());
        }
        if self.hidden > 0 {
            self.deferred = true;
            return Ok(());
        }
        self.paint(Instant::now(), true, false)?;
        self.acknowledge_layout()
    }

    fn wait_duration(&self, now: Instant) -> Option<Duration> {
        let mut wait = self.windows.poll_interval();
        let mut until = |at: Instant| {
            let delay = at.saturating_duration_since(now);
            wait = Some(wait.map_or(delay, |old| old.min(delay)));
        };
        let Some(scene) = &self.scene else {
            return wait;
        };
        for at in self
            .confirm_armed_at
            .into_iter()
            .chain(self.prior_toggles.iter().map(|p| p.expires))
        {
            if at > now {
                until(at);
            }
        }
        if let PillState::Reviewing(prompt) = &scene.pill
            && self.expired_presentation != Some(prompt.presentation_id)
        {
            let left = prompt.deadline.saturating_duration_since(now);
            until(
                prompt.deadline
                    - Duration::from_secs(left.saturating_sub(Duration::from_nanos(1)).as_secs()),
            );
        }
        if self.hidden == 0 {
            if self.pending_remap || self.deferred {
                until(now + FRAME);
            }
            if self.chrome.compact
                && let Some(deadline) = self.chrome.motion.next
            {
                until(deadline);
            }
            let partial = self.windows.supports_partial_canvas_updates();
            let speaking = self.speaking_now(now);
            let continuous = self.live
                && !self.retired
                && self.context.presentation == HudPresentation::None
                && self.transient
                && (self.fading || self.shared.trail.lock().unwrap().has_samples());
            if self.replay.is_some() || continuous || self.expanding_since.is_some() || speaking {
                until(self.next_frame);
            }
            if let Some(at) = self.animation.deadline(self.next_frame, partial) {
                until(at);
            }
            // The held transcript is retired on its own deadline, without a
            // frame loop: the pill keeps its text exactly as long as it reads.
            if let Some(at) = self.animation.partial_at {
                let deadline = at + SPEAKING_WINDOW;
                if deadline > now {
                    until(deadline);
                }
            }
        }
        wait
    }

    fn refresh(
        &mut self,
        now: Instant,
        state: PillState,
        countdown: Option<String>,
        mut repaint: bool,
    ) -> ResultOf<()> {
        let partial = self.windows.supports_partial_canvas_updates();
        let live = self.live && !self.retired;
        let pending = live && self.shared.feedback.lock().unwrap().has_pending();
        let trail = live && self.shared.trail.lock().unwrap().has_samples();
        let expanding = self.expanding_since.is_some() && now >= self.next_frame;
        let speaking = live && self.speaking_now(now);
        let tick = expanding
            || (now >= self.next_frame
                && (self.replay.is_some()
                    || (live && (self.animation.active() || self.fading || trail))
                    || speaking))
            || self
                .animation
                .deadline(self.next_frame, partial)
                .is_some_and(|at| at <= now);
        if tick || pending {
            if tick {
                // Bars bounce at up to 24 fps, never faster than the frame floor.
                self.next_frame = now + if speaking { SPEAKING_FRAME } else { FRAME };
            }
            let changed = self.accept_pending(self.context.generation_id);
            if changed
                && self.chrome.compact
                && matches!(state, PillState::Running | PillState::Listening)
            {
                self.chrome.motion.request_frame(now);
            }
            repaint |= expanding || (changed && !self.chrome.compact);
        }
        if self.chrome.compact {
            if let Ok(Some(p)) = self.windows.pointer_position() {
                repaint |= self.chrome.hover(self.layout.as_ref().unwrap(), Some(p));
            }
            repaint |= self.chrome.motion.next.is_some_and(|at| now >= at);
        }
        if repaint
            || tick
            || pending
            || self.deferred
            || (self.pending_remap && self.animation.active())
        {
            self.paint(
                now,
                repaint || self.deferred || tick || pending,
                self.deferred,
            )?;
            self.deferred = false;
            self.countdown = countdown;
        }
        if self.pending_remap
            && let Err(error) = self.set_mapped(true)
        {
            // A transient map failure must not terminate the polling worker.
            tracing::debug!(%error, "HUD remap still pending");
        }
        if let Err(error) = self.acknowledge_layout() {
            tracing::debug!(%error, "HUD presentation acknowledgement still pending");
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(super) struct PanelEvents(broadcast::Sender<PanelAction>);
impl Default for PanelEvents {
    fn default() -> Self {
        Self(broadcast::channel(64).0)
    }
}
impl PanelEvents {
    pub(super) fn send(&self, action: PanelAction) {
        let _ = self.0.send(action);
    }
    pub(super) fn stream(&self) -> BoxStream<'static, PanelAction> {
        Box::pin(futures::stream::unfold(
            self.0.subscribe(),
            |mut rx| async move {
                loop {
                    match rx.recv().await {
                        Ok(item) => return Some((item, rx)),
                        Err(broadcast::error::RecvError::Closed) => return None,
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    }
                }
            },
        ))
    }
}

/// Character index at a UTF-16 offset in `text` (clamped).
pub(super) fn utf16_to_char_index(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (chars, ch) in text.chars().enumerate() {
        if units >= utf16 {
            return chars;
        }
        units += ch.len_utf16();
    }
    text.chars().count()
}
