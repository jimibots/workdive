//! One in-flight operation. Only the owner polls this future, so cancellation
//! never leaves a detached task able to inject input into a later generation.
use std::future::Future;
use tokio_util::sync::CancellationToken;

use crate::{
    desktop::{FocusMatch, Primitive, focus::pick_focus_window},
    models::{Check, Ctx, Decider, Motor, MotorGoal, OsPredicate, Verify, motor::telemetry},
    overlay::{
        ConfirmPreview, HudContext, HudPresentation, PillState, ReviewPrompt, Scene,
        TrustedPresentation,
    },
};

use super::owner::session::Location;
use super::*;

pub(super) struct Work {
    pub ctx: Ctx,
    pub pacing: ActionPacing,
    pub desktop: Arc<dyn DesktopBackend>,
    pub verify: Arc<dyn Verify>,
    pub motor: Arc<dyn Motor>,
    pub decider: Arc<dyn Decider>,
    pub decider_calls_saved: u64,
    pub continuous: bool,
    pub marker: Option<OverlayShape>,
    pub location: Option<Location>,
    pub overlay: Arc<dyn Overlay>,
    pub capture_request: CaptureRequest,
    /// Client captures return to their own slot and never become Brain feedback.
    pub client_frame: bool,
    pub last: Option<Observation>,
    /// Attach a local screen-text proof predicate from the model's quoted
    /// expected effect, so a confirming title or focused value ends the step
    /// without a remote visual call.
    pub local_proof: bool,
    /// Policy lists from `[policy]` / `[privacy]`, checked before any review.
    pub config_policy: crate::config::PolicySettings,
    pub config_privacy: crate::config::PrivacySettings,
    pub review_policy: crate::config::ReviewPolicy,
    pub unknown_text_focus: crate::config::UnknownTextFocus,
    /// The verifier judges pixels (remote/visual): post-action frames need a
    /// settle window before capture.
    pub visual_verify: bool,
    /// The frame the action was planned on, captured before input. The
    /// adaptive settle compares the first post-action frame against it.
    pub before_for_settle: Option<Observation>,
    /// Shared slot with the next queued visual click in the same turn. Read
    /// at verification time: while this step is being verified the motor is
    /// asked to ground that click on the post-action frame, so the next step
    /// reuses the cached location instead of paying a second round trip.
    pub prefetch: Option<Arc<std::sync::Mutex<Option<Target>>>>,
    /// Pacing for this step. Kept separate from `pacing` only to make the
    /// step-2+ speedup explicit at the call site.
    pub burst_pacing: Option<ActionPacing>,
    /// True when this action is the 2nd or later step of the current turn.
    pub follower: bool,
    /// Compare the target area with the model's frame before pointer input.
    pub verify_before_click: bool,
    /// Owner-wide wake signal, fired on physical input or new speech: a
    /// `WaitOn::Step` / `WaitOn::User` wait ends when the operator acts.
    pub wake: Option<Arc<tokio::sync::Notify>>,
    /// True for a step after the first in a fast block: the focused field is
    /// the one admission already checked at the start of the block, so the
    /// text-focus evidence capture is not repeated.
    pub fast_follow: bool,
    /// The editable-focus evidence admission read from the screen for the
    /// current block. Recorded on the owner for the rest of a fast block.
    pub focus_editable: Option<bool>,
    /// Set by the owner when this step executed a scroll: copied back into
    /// `Owner::last_scroll` so `again` / `a little more` can repeat it.
    pub last_scroll: Option<instant::LastScroll>,
    /// True when this instant command is a browser shortcut: the chord is only
    /// sent if the live foreground window is still a browser.
    pub browser_guard: bool,
    /// How old the most recent observation may be and still be reused as the
    /// risk evidence of one admission decision.
    pub risk_frame_max_age: Duration,
    /// Screen-change signals from the owner's background sampler. Empty when
    /// `frame_stream` is off: every wait then falls back to fixed polling.
    pub pump: pump::PumpView,
    /// Risk answers prefetched from the stream (see `verdict_cache`). `None`
    /// for work that must not consult a prefetched answer (a client-supplied
    /// frame, whose observation id is not the owner's).
    pub verdicts: Option<crate::control::verdict_cache::VerdictCache>,
    /// Skip the post-action verification when the screen change stays inside
    /// a region that was already changing on its own and the active window is
    /// unchanged. Input actions never skip.
    pub busy_skip: bool,
    /// The own-changing region from the previous step (padded rectangle) and
    /// the window identity seen then; carried between steps by the owner.
    pub busy_region: Option<Rect>,
    pub busy_window: Option<(String, String)>,
    /// How many post-action verifications were skipped as busy-screen noise.
    pub frames_skipped_busy: u64,
    /// This step's action is one that may skip verification on busy noise
    /// (move / scroll / wait / inspect — never an input action).
    pub action_may_skip: bool,
    /// The current step's post-action frame was classified as busy noise.
    pub busy_skipped: bool,
    /// Start time of the receipt whose post-action frame was already taken, so
    /// a second `after` for the same step reuses it instead of capturing again.
    pub after_done: Option<tokio::time::Instant>,
}

/// True when `after` shows no meaningful change from `before` anywhere, the
/// same evidence the ROI gate uses. Used only to decide whether a second
/// settle window is worth waiting; the verifier still sees the final frame.
fn frame_is_unchanged(before: &Observation, after: &Observation) -> bool {
    use crate::frame::{FrameGate, RoiComparison};
    let gate = FrameGate::default();
    gate.compare_roi(before, after, before.bounds) == RoiComparison::Unchanged
}

/// What changed between two frames, as the stability wait sees it.
enum FrameDelta {
    /// Nothing changed at all (caret blinks count as unchanged).
    Same,
    /// Some pixels changed and nothing else: the bounding box of the change.
    Pixels(crate::desktop::Rect),
    /// Focus, window title, geometry or monitors changed: a real new state.
    Environment,
}

fn frame_delta(before: &Observation, after: &Observation) -> FrameDelta {
    use crate::frame::{FrameGate, RoiComparison};
    let mut gate = FrameGate::default();
    gate.observe(before);
    gate.mark_sent(before.observation_id);
    let decision = gate.observe(after);
    if decision.os_delta.focus_changed
        || decision.os_delta.title_changed
        || decision.os_delta.geometry_changed
    {
        return FrameDelta::Environment;
    }
    if !decision.send_frame {
        return FrameDelta::Same;
    }
    let roi_gate = FrameGate::default();
    if roi_gate.compare_roi(before, after, before.bounds) == RoiComparison::Unchanged {
        return FrameDelta::Same;
    }
    match decision.dirty_rect {
        Some(rect) => FrameDelta::Pixels(rect),
        None => FrameDelta::Same,
    }
}

/// Grow a rectangle by `margin` pixels on every side.
fn padded(rect: crate::desktop::Rect, margin: i32) -> crate::desktop::Rect {
    let x = rect.x.saturating_sub(margin);
    let y = rect.y.saturating_sub(margin);
    let right = rect
        .x
        .saturating_add_unsigned(rect.width)
        .saturating_add(margin);
    let bottom = rect
        .y
        .saturating_add_unsigned(rect.height)
        .saturating_add(margin);
    crate::desktop::Rect {
        x,
        y,
        width: right.saturating_sub(x).max(0) as u32,
        height: bottom.saturating_sub(y).max(0) as u32,
    }
}

/// Whether `inner` lies entirely inside `outer`.
fn rect_within(inner: crate::desktop::Rect, outer: crate::desktop::Rect) -> bool {
    let inner_right = inner.x.saturating_add_unsigned(inner.width);
    let inner_bottom = inner.y.saturating_add_unsigned(inner.height);
    let outer_right = outer.x.saturating_add_unsigned(outer.width);
    let outer_bottom = outer.y.saturating_add_unsigned(outer.height);
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner_right <= outer_right
        && inner_bottom <= outer_bottom
}

/// The local predicate that proves a text entry: the focused control's value
/// must digest to what the entry was expected to leave behind. Only offered
/// when the focused value is readable before typing (prior text + typed text);
/// elsewhere no proof is attached and the ordinary executed path stays.
fn typed_proof(before: &Observation, text: &str) -> Option<OsPredicate> {
    if text.is_empty()
        || text
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\r')
    {
        return None;
    }
    // The field stores each typed line break as "\n": normalize CRLF / CR the
    // same way the desktop driver does before hashing.
    let typed = text.replace("\r\n", "\n").replace('\r', "\n");
    let prior = native::screen_text(before)?.focused_value?;
    Some(OsPredicate::FocusedTextMatches {
        expected_digest: crate::models::text_digest(&format!("{prior}{typed}")),
    })
}

/// The first quoted fragment of an `expected_effect` (ascii double quotes,
/// typographic quotes, corner brackets or backticks), 2 to 80 characters and
/// without control characters. `None` when the description has no quote: an
/// unquoted expectation is prose, not a text that must appear on screen.
fn local_text_proof(expected_effect: &str) -> Option<String> {
    const PAIRS: &[(char, char)] = &[
        ('"', '"'),
        ('\u{201c}', '\u{201d}'),
        ('\u{300c}', '\u{300d}'),
        ('`', '`'),
        ('\u{2018}', '\u{2019}'),
    ];
    for &(open, close) in PAIRS {
        let mut rest = expected_effect;
        while let Some(start) = rest.find(open) {
            let after = &rest[start + open.len_utf8()..];
            let Some(end) = after.find(close) else {
                break;
            };
            let text = after[..end].trim();
            let chars = text.chars().count();
            if (2..=80).contains(&chars) && !text.chars().any(char::is_control) {
                return Some(text.to_owned());
            }
            rest = &after[end + close.len_utf8()..];
        }
    }
    None
}

/// The busiest screen condition: the only change since the action is pixel
/// noise inside a region that was already changing on its own, and the active
/// window (id + title) is the same as when that region was recorded. Input
/// actions never reach this check. Returns true when the post-action
/// verification can be skipped as noise.
fn busy_noise(
    before: &Observation,
    after: &Observation,
    region: Option<Rect>,
    window: Option<&(String, String)>,
) -> bool {
    if frame_is_unchanged(before, after) {
        return false;
    }
    let FrameDelta::Pixels(rect) = frame_delta(before, after) else {
        return false;
    };
    let (Some(region), Some((id, title))) = (region, window) else {
        return false;
    };
    let (Some(before_win), Some(after_win)) =
        (before.active_window.as_ref(), after.active_window.as_ref())
    else {
        return false;
    };
    before_win.id == after_win.id
        && before_win.title == after_win.title
        && after_win.id == *id
        && after_win.title == *title
        && rect_within(rect, region)
}

/// Record the own-changing region the first time a pixel-only change appears:
/// its padded rectangle and the window identity at that moment.
fn note_busy_region(before: &Observation, after: &Observation) -> Option<(Rect, (String, String))> {
    if frame_is_unchanged(before, after) {
        return None;
    }
    let FrameDelta::Pixels(rect) = frame_delta(before, after) else {
        return None;
    };
    let win = after.active_window.as_ref()?;
    Some((padded(rect, 24), (win.id.clone(), win.title.clone())))
}

// A sequence of inconclusive tool results must not drive an unbounded
// re-plan / re-apply loop, even if the model varies its proposed coordinates.
#[derive(Default)]
pub(super) struct VerifyBudget {
    misses: u8,
}

impl VerifyBudget {
    /// `counted` is false for actions with no visual ground truth (launches,
    /// URL opens, focus requests): a model can only answer "uncertain" there,
    /// so their answers must not consume the retry budget. Real repeats of
    /// ineffective actions are still caught by `ProgressGuard`.
    pub fn exhausted(&mut self, counted: bool, result: &Result<ResultMsg, ControlError>) -> bool {
        match result {
            Ok(ResultMsg::Verified(Evidence {
                verdict: Verdict::Confirmed { .. },
                ..
            })) => self.misses = 0,
            Ok(ResultMsg::Verified(_) | ResultMsg::AppliedUnverified { .. }) => {
                if !counted {
                    return false;
                }
                self.misses += 1;
            }
            _ => return false,
        }
        self.misses >= 3
    }
}

/// Time an action is given to change the screen before the post-action frame
/// is captured. Sampling in the same instant as the input shows the old
/// frame, which verification can only call uncertain.
pub(super) const VERIFY_SETTLE: Duration = Duration::from_millis(160);

/// After the sampler reports a change, how much longer to let the reacting
/// window finish painting before the frame is sampled. Never extends past
/// the settle window itself.
const VERIFY_PAINT_GRACE: Duration = Duration::from_millis(30);

/// How long a prefetched locate may still run after the verifier has already
/// answered. The next step needs that locate anyway, so waiting is normally
/// a win (measured locate ≈ 2.4–4.5 s vs verify ≈ 2.4–3.1 s: the locate often
/// finishes after the verdict). The bound only keeps a stuck call from
/// delaying this step's result.
const PREFETCH_GRACE: Duration = Duration::from_millis(3000);

impl Work {
    // A short advisory call may expire independently of the enclosing action.
    pub(super) async fn decide<T>(
        &self,
        start: impl FnOnce(&dyn Decider, Ctx) -> crate::models::decider::Decision<T>,
    ) -> Result<T, ModelError> {
        let deadline = self
            .ctx
            .deadline
            .min(Instant::now() + Duration::from_millis(2500));
        let token = self.ctx.cancellation_token.child_token();
        let _cancel = token.clone().drop_guard();
        let ctx = Ctx {
            deadline,
            cancellation_token: token,
            query_preview: self.ctx.query_preview.clone(),
            ..self.ctx.clone()
        };
        tokio::select! {
            biased;
            _ = self.ctx.cancellation_token.cancelled() => Err(ModelError::Cancelled),
            _ = tokio::time::sleep_until(deadline) => Err(ModelError::DeadlineExceeded),
            result = start(self.decider.as_ref(), ctx) => result,
        }
    }

    pub async fn wait<T, E: Into<ControlError>>(
        &self,
        future: impl Future<Output = Result<T, E>>,
    ) -> Result<T, ControlError> {
        tokio::select! {
            biased;
            _ = self.ctx.cancellation_token.cancelled() => Err(ModelError::Cancelled.into()),
            _ = tokio::time::sleep_until(self.ctx.deadline) => {
                self.ctx.cancellation_token.cancel();
                Err(ModelError::DeadlineExceeded.into())
            }
            result = future => result.map_err(Into::into),
        }
    }

    pub(super) async fn present_review(
        &self,
        mut scene: Scene,
        mut context: HudContext,
        mut prompt: ReviewPrompt,
        preview: Option<ConfirmPreview>,
        timeout: Duration,
    ) -> Result<(), ControlError> {
        scene.shapes.clear();
        self.wait(self.overlay.present_trusted(
            scene.clone(),
            context.clone(),
            TrustedPresentation::DesktopReview {
                prompt: prompt.clone(),
                preview: preview.clone(),
            },
        ))
        .await?;
        // The trusted slot has acknowledged the draw. Synchronize its immutable
        // countdown with the owner, keeping the same target and presentation ID
        // so the native 250 ms settle guard is neither bypassed nor restarted.
        prompt.deadline = Instant::now() + timeout;
        scene.pill = PillState::Reviewing(prompt.clone());
        context.presentation =
            HudPresentation::Trusted(TrustedPresentation::DesktopReview { prompt, preview });
        self.wait(self.overlay.present_hud(scene, context)).await
    }

    /// Read the local screen text for a text wait. Always a fresh capture:
    /// the last observation is from before the wait started and would never
    /// show a change that happened while waiting. The frame is read only for
    /// the active window and the focused control's text, never sent or stored.
    async fn text_probe(&self) -> Option<native::ScreenText> {
        let frame = self
            .capture_raw(self.capture_request.clone(), None)
            .await
            .ok()?;
        native::screen_text(&frame)
    }

    pub(super) async fn capture_raw(
        &self,
        request: CaptureRequest,
        stop: Option<&CancellationToken>,
    ) -> Result<Observation, ControlError> {
        if stop.is_some_and(CancellationToken::is_cancelled)
            || self.ctx.cancellation_token.is_cancelled()
        {
            return Err(ModelError::Cancelled.into());
        }
        if Instant::now() >= self.ctx.deadline {
            self.ctx.cancellation_token.cancel();
            return Err(ModelError::DeadlineExceeded.into());
        }
        let observe = async {
            self.wait(self.overlay.hide_for_capture()).await?;
            self.wait(self.desktop.observe(request)).await
        };
        let result = match stop {
            Some(local) => tokio::select! {
                biased;
                _ = local.cancelled() => Err(ModelError::Cancelled.into()),
                frame = observe => frame,
            },
            None => observe.await,
        };
        // Local playback completion must drain restoration without cancelling the command.
        let restored = self.overlay.restore_after_capture().await;
        match result {
            Ok(observation) => {
                restored?;
                Ok(observation)
            }
            Err(ControlError::Model(ModelError::Cancelled))
                if stop.is_some_and(CancellationToken::is_cancelled)
                    && !self.ctx.cancellation_token.is_cancelled() =>
            {
                restored?;
                Err(ModelError::Cancelled.into())
            }
            Err(err) => Err(err),
        }
    }

    pub async fn release_all(&self) -> Result<(), ControlError> {
        let started = Instant::now();
        let result = self.desktop.release_all_inputs().await;
        telemetry::record_release(started.elapsed());
        Ok(result?)
    }

    pub async fn capture(&mut self, request: CaptureRequest) -> Result<Observation, ControlError> {
        let observation = self.capture_raw(request.clone(), None).await?;
        self.capture_request = request;
        self.last = Some(observation.clone());
        Ok(observation)
    }

    pub async fn before(&mut self) -> Result<Observation, ControlError> {
        match &self.last {
            Some(value) => Ok(value.clone()),
            None => self.capture(self.capture_request.clone()).await,
        }
    }

    /// Sleep for the settle window, abortable through Stop/pause and the
    /// command deadline. Returns the error in the same shape `after` reports.
    /// With the background sampler running, the wait ends as soon as the
    /// picture changes (plus a short painting grace) instead of always
    /// sleeping the full window; the sampler is kicked first so it looks at
    /// the screen right after the action landed. Without a sampler this is
    /// exactly the original fixed sleep.
    async fn settle(&self, receipt: Receipt, delay: Duration) -> Result<(), ResultMsg> {
        let kicked = self.pump.kick();
        let pump = &self.pump;
        let settled = self
            .wait(async {
                match kicked {
                    Some(after) => {
                        let deadline = Instant::now() + delay;
                        if pump.wait_change(after, deadline).await.is_some() {
                            let grace = deadline
                                .saturating_duration_since(Instant::now())
                                .min(VERIFY_PAINT_GRACE);
                            if !grace.is_zero() {
                                tokio::time::sleep(grace).await;
                            }
                        }
                        Ok::<(), ModelError>(())
                    }
                    None => {
                        tokio::time::sleep(delay).await;
                        Ok(())
                    }
                }
            })
            .await;
        settled.map_err(|err| ResultMsg::AppliedUnverified {
            receipt,
            reason: format!("Action executed. Settle wait interrupted: {err}"),
        })
    }

    // A failed refresh after an input cannot leave its original frame current.
    pub async fn after(&mut self, receipt: Receipt) -> Result<Observation, ResultMsg> {
        // The owner may ask for the post-action frame twice for one step (the
        // wait path and the generic path); the second ask reuses the frame.
        if self.after_done == Some(receipt.started_at)
            && let Some(frame) = self.last.clone()
        {
            return Ok(frame);
        }
        self.last = None;
        // Give the UI a moment to react before sampling it: a window switch or
        // dialog animation is still in flight right after the input lands.
        // Only visual verification looks at pixels; a local predicate does not
        // need a settle window. The wait honours Stop/pause and the deadline.
        if self.visual_verify {
            self.settle(receipt, VERIFY_SETTLE).await?;
        }
        let frame = self
            .capture(self.capture_request.clone())
            .await
            .map_err(|err| ResultMsg::AppliedUnverified {
                receipt,
                reason: format!("Action executed. Capture failed: {err}"),
            })?;
        // A slow dialog or window switch can take longer than one settle
        // window. When the screen is still identical to the frame the action
        // was planned on, wait once more before letting the verifier call it
        // unchanged. The second sample is only taken when nothing moved.
        if self.visual_verify
            && let Some(before) = self.before_for_settle.as_ref()
            && before.observation_id != frame.observation_id
            && before.bounds == frame.bounds
            && before.frame.dimensions() == frame.frame.dimensions()
            && frame_is_unchanged(before, &frame)
        {
            self.last = Some(frame);
            self.settle(receipt, VERIFY_SETTLE).await?;
            let fresh = self
                .capture(self.capture_request.clone())
                .await
                .map_err(|err| ResultMsg::AppliedUnverified {
                    receipt,
                    reason: format!("Action executed. Capture failed: {err}"),
                })?;
            self.after_done = Some(receipt.started_at);
            Ok(fresh)
        } else {
            self.note_busy_frame(&frame);
            self.after_done = Some(receipt.started_at);
            Ok(frame)
        }
    }

    /// Classify one post-action frame for the busy-screen skip: a change that
    /// is only pixel noise inside the region recorded on a previous step, with
    /// the same window, marks the step skipped; otherwise the region is learned
    /// or an environment change ends the episode. Input actions never call it.
    fn note_busy_frame(&mut self, frame: &Observation) {
        if !self.action_may_skip {
            return;
        }
        let Some(before) = self.before_for_settle.as_ref() else {
            return;
        };
        if busy_noise(before, frame, self.busy_region, self.busy_window.as_ref()) {
            self.busy_skipped = true;
            self.frames_skipped_busy += 1;
            return;
        }
        if let Some((region, window)) = note_busy_region(before, frame) {
            self.busy_region = Some(region);
            self.busy_window = Some(window);
        } else if !frame_is_unchanged(before, frame) {
            self.busy_region = None;
            self.busy_window = None;
        }
    }

    pub(super) fn drift_check_enabled(&self) -> bool {
        self.verify_before_click
    }

    pub(super) async fn apply_now(
        &self,
        id: u64,
        primitive: Primitive,
    ) -> Result<Receipt, ControlError> {
        if self.ctx.cancellation_token.is_cancelled() {
            return Err(DesktopError::Cancelled.into());
        }
        if self
            .ctx
            .execution_mode
            .is_stricter_than(ExecutionMode::StepConfirm)
        {
            return Err(ControlError::InvalidRequest(
                "Desktop input disabled".into(),
            ));
        }
        let pacing = if self.follower {
            self.burst_pacing.unwrap_or(self.pacing)
        } else {
            self.pacing
        };
        self.wait(self.desktop.apply_paced(
            id,
            primitive,
            pacing,
            self.ctx.cancellation_token.clone(),
        ))
        .await
    }

    pub(super) fn record_pointer(
        &mut self,
        frame: &Observation,
        from: Option<NormPoint>,
        to: NormPoint,
    ) -> Result<(), DesktopError> {
        self.location = Some(Location::new(
            frame,
            from.map(|point| point.to_pixel(frame.bounds)).transpose()?,
            to.to_pixel(frame.bounds)?,
        )?);
        Ok(())
    }

    pub async fn apply(
        &mut self,
        frame: &Observation,
        primitive: Primitive,
    ) -> Result<Receipt, ControlError> {
        match primitive {
            Primitive::Move { point }
            | Primitive::Click { point, .. }
            | Primitive::Scroll { target: point, .. } => self.record_pointer(frame, None, point)?,
            Primitive::Drag { from, to, .. } => self.record_pointer(frame, Some(from), to)?,
            _ => {}
        }
        // Even a backend returning immediately must give pending takeover events
        // a chance to preempt the next primitive in a burst.
        tokio::task::yield_now().await;
        self.apply_now(frame.observation_id, primitive).await
    }

    pub(super) async fn resolve(
        &self,
        update: &Update,
        frame: &Observation,
        source: Rect,
    ) -> Result<ResolvedAction, ControlError> {
        let step = match update {
            Update::Ready(Action::Move { target }) => {
                ResolvedStep::Move(self.locate(frame, source, target).await?)
            }
            Update::Ready(Action::Click {
                target,
                button,
                count,
            }) => ResolvedStep::Click {
                target: self.locate(frame, source, target).await?,
                button: *button,
                count: *count,
            },
            Update::Ready(Action::Scroll { target, delta }) => ResolvedStep::Scroll {
                target: self.locate(frame, source, target).await?,
                delta: *delta,
            },
            Update::Ready(Action::Drag { from, to }) => ResolvedStep::Drag {
                from: self.locate(frame, source, from).await?,
                to: self.locate(frame, source, to).await?,
            },
            Update::Ready(Action::Key { chord }) => ResolvedStep::Key {
                chord: chord.clone(),
            },
            Update::Ready(Action::Text(text)) => ResolvedStep::Text(text.clone()),
            Update::SemanticAction { intent, target, .. } => {
                match intent.to_ascii_lowercase().as_str() {
                    "open_url" => ResolvedStep::OpenUrl(target.clone()),
                    "launch_app" => ResolvedStep::LaunchApp(target.clone()),
                    "focus_window" => ResolvedStep::FocusWindow(target.clone()),
                    "clipboard_paste" if target.is_empty() => ResolvedStep::Key {
                        chord: self.desktop.paste_chord(),
                    },
                    "clipboard_paste" => ResolvedStep::Text(target.clone()),
                    name if name == "click" || gate::destructive(name) => ResolvedStep::Click {
                        target: self
                            .locate(frame, source, &Target::Query(target.clone()))
                            .await?,
                        button: MouseButton::Left,
                        count: 1,
                    },
                    _ => {
                        return Err(ControlError::InvalidRequest(
                            "Unsupported semantic action".into(),
                        ));
                    }
                }
            }
            Update::Block(_) => {
                return Err(ControlError::InvalidRequest(
                    "Action block resolution pending scheduler integration".into(),
                ));
            }
            _ => {
                return Err(ControlError::InvalidRequest(
                    "Unsupported desktop action".into(),
                ));
            }
        };
        Ok(ResolvedAction {
            observation_id: frame.observation_id,
            bounds: frame.bounds,
            step,
        })
    }

    async fn drive_fresh(
        &mut self,
        before: &mut Observation,
        goal: MotorGoal,
        pin: Option<&ResolvedAction>,
    ) -> Result<Result<(Receipt, Option<Rect>), String>, ControlError> {
        if self.continuous
            && motion::needs_continuous_samples(&goal)
            && before.captured_at.elapsed() >= motion::FRAME_PERIOD
        {
            let fresh = self.capture(self.capture_request.clone()).await?;
            if pin.is_some()
                && let Gate::Block(reason) = gate::recheck(before, &fresh)
            {
                return Ok(Err(reason));
            }
            *before = fresh;
        }
        if let Some(pin) = pin {
            let point = |(x, y)| NormPoint::from_pixel(before.bounds, x, y);
            let primitive = match pin.step {
                ResolvedStep::Move(target) => Primitive::Move {
                    point: point(target.point)?,
                },
                ResolvedStep::Click {
                    target,
                    button,
                    count,
                } => Primitive::Click {
                    point: point(target.point)?,
                    button,
                    count,
                },
                ResolvedStep::Scroll { target, delta } => Primitive::Scroll {
                    target: point(target.point)?,
                    delta,
                },
                ResolvedStep::Drag { from, to } => Primitive::Drag {
                    from: point(from.point)?,
                    to: point(to.point)?,
                    button: MouseButton::Left,
                },
                _ => return Ok(Err("Missing reviewed coordinates".into())),
            };
            let roi = match pin.step {
                ResolvedStep::Click { target, .. } | ResolvedStep::Scroll { target, .. } => {
                    motion::target_roi(before.bounds, target, None)
                }
                ResolvedStep::Drag { from, to } => {
                    motion::target_roi(before.bounds, from, Some(to))
                }
                _ => None,
            };
            let receipt = self.apply(before, primitive).await?;
            return Ok(Ok((receipt, roi)));
        }
        self.drive(before, goal).await
    }

    /// Refresh the live foreground observation whenever `before` appears to
    /// match the requested window (whether `before` came from cache or from
    /// before async `list_windows()`), updating `Owner`'s progress baseline so
    /// subsequent activation compares live pre-activation against post-activation.
    async fn confirm_already_focused(
        &mut self,
        before: &mut Observation,
        before_out: Option<&mut Observation>,
        started_at: Instant,
        matches: impl Fn(&Observation) -> bool,
    ) -> Result<Option<ResultMsg>, ControlError> {
        if !matches(before) {
            return Ok(None);
        }
        *before = self.capture(self.capture_request.clone()).await?;
        if let Some(baseline) = before_out {
            *baseline = before.clone();
        }
        Ok(matches(before).then(|| {
            ResultMsg::Verified(Evidence {
                observation_id: before.observation_id,
                verdict: Verdict::Confirmed {
                    reason: "Window already focused".into(),
                },
                elapsed: started_at.elapsed(),
            })
        }))
    }

    pub async fn execute(
        &mut self,
        update: Update,
        instant: bool,
        pin: Option<&ResolvedAction>,
        before_out: Option<&mut Observation>,
    ) -> Result<ResultMsg, ControlError> {
        telemetry::scope_motion(self.execute_inner(update, instant, pin, before_out)).await
    }

    async fn execute_inner(
        &mut self,
        update: Update,
        instant: bool,
        pin: Option<&ResolvedAction>,
        before_out: Option<&mut Observation>,
    ) -> Result<ResultMsg, ControlError> {
        if self.ctx.cancellation_token.is_cancelled() {
            return Err(ModelError::Cancelled.into());
        }
        // A new action never reuses the previous action's baseline frame, and
        // a busy-screen skip is a per-step decision: start each step clean.
        self.before_for_settle = None;
        self.action_may_skip = false;
        self.busy_skipped = false;
        self.after_done = None;
        if let Update::Ready(Action::Wait(delay)) = update {
            let started_at = Instant::now();
            let until = started_at
                .checked_add(delay)
                .ok_or_else(|| ControlError::InvalidRequest("Invalid wait".into()))?;
            self.wait(async {
                tokio::time::sleep_until(until).await;
                Ok::<_, ModelError>(())
            })
            .await?;
            let observation_id = self
                .last
                .as_ref()
                .map(|o| o.observation_id)
                .unwrap_or_default();
            return Ok(executed(
                Receipt {
                    observation_id,
                    started_at,
                    completed_at: Instant::now(),
                },
                None,
            ));
        }
        if let Update::Ready(Action::WaitOn { on, max_ms }) = update {
            let started_at = Instant::now();
            let cap = Duration::from_millis(max_ms);
            let until = started_at
                .checked_add(cap)
                .ok_or_else(|| ControlError::InvalidRequest("Invalid wait".into()))?;
            match on {
                crate::control::WaitOn::Screen => {
                    // Wait for two consecutive identical frames (the screen has
                    // settled), or the cap. Each poll also honours Stop/deadline.
                    // With the sampler running, the 150 ms sleep is replaced by
                    // "until the next signal (or 150 ms)": a settled screen
                    // stops producing changed signals, so the heartbeat and
                    // the cap bound the wait and a change wakes it early.
                    let mut stable = 0u8;
                    let mut previous: Option<Observation> = None;
                    // A region that is changing on its own (a ticker, a video,
                    // a clock) must not keep the screen from settling: once the
                    // same area has changed alone twice in a row without any
                    // window change, later changes confined to it are noise.
                    let mut changing: Option<crate::desktop::Rect> = None;
                    let deadline = until;
                    loop {
                        if tokio::time::Instant::now() >= deadline {
                            break;
                        }
                        let frame = self.capture_raw(self.capture_request.clone(), None).await?;
                        let delta = previous.as_ref().map(|before| frame_delta(before, &frame));
                        let unchanged = match delta {
                            None | Some(FrameDelta::Same) => true,
                            // A pixel-only change confined to the area that
                            // was already changing on its own (a ticker, a
                            // video, a clock): not a new state.
                            Some(FrameDelta::Pixels(rect)) => {
                                match changing {
                                    Some(known) if rect_within(rect, known) => true,
                                    Some(_) => {
                                        // A change elsewhere is new content.
                                        changing = Some(padded(rect, 24));
                                        false
                                    }
                                    None => {
                                        changing = Some(padded(rect, 24));
                                        false
                                    }
                                }
                            }
                            // A window/focus/title change clears the mask.
                            Some(FrameDelta::Environment) => {
                                changing = None;
                                false
                            }
                        };
                        // The first frame is the baseline, never a change.
                        let unchanged = unchanged && previous.is_some();
                        if unchanged {
                            stable += 1;
                            if stable >= 2 {
                                break;
                            }
                        } else {
                            stable = 0;
                        }
                        previous = Some(frame);
                        match self.pump.kick() {
                            Some(after) => {
                                let limit = Instant::now() + Duration::from_millis(150);
                                let wake = limit.min(deadline);
                                self.wait(async {
                                    let _ = self.pump.wait_change(after, wake).await;
                                    Ok::<_, ModelError>(())
                                })
                                .await?;
                            }
                            None => {
                                self.wait(async {
                                    tokio::time::sleep(Duration::from_millis(150)).await;
                                    Ok::<_, ModelError>(())
                                })
                                .await?;
                            }
                        }
                    }
                }
                crate::control::WaitOn::Step | crate::control::WaitOn::User => {
                    let wake = self.wake.clone();
                    let sleep = tokio::time::sleep_until(until);
                    match wake {
                        Some(wake) => {
                            tokio::select! {
                                biased;
                                _ = self.ctx.cancellation_token.cancelled() => {
                                    return Err(ModelError::Cancelled.into());
                                }
                                _ = sleep => {}
                                _ = wake.notified() => {}
                            }
                        }
                        None => {
                            self.wait(async {
                                sleep.await;
                                Ok::<_, ModelError>(())
                            })
                            .await?;
                        }
                    }
                }
                // Semantic text waits: local screen text (window title, app
                // name, focused control value) is polled with the same pump
                // signal / 150 ms fallback as a stable-screen wait; the wait
                // ends as soon as the condition holds or the cap elapses. No
                // model call and no pixel change is required.
                crate::control::WaitOn::WaitFor(ref text)
                | crate::control::WaitOn::WaitGone(ref text) => {
                    let want_present = matches!(on, crate::control::WaitOn::WaitFor(_));
                    loop {
                        if let Some(screen) = self.text_probe().await
                            && screen.contains(text) == want_present
                        {
                            break;
                        }
                        if tokio::time::Instant::now() >= until {
                            break;
                        }
                        let limit = Instant::now() + Duration::from_millis(150);
                        let wake = limit.min(until);
                        match self.pump.kick() {
                            Some(after) => {
                                self.wait(async {
                                    let _ = self.pump.wait_change(after, wake).await;
                                    Ok::<_, ModelError>(())
                                })
                                .await?;
                            }
                            None => {
                                self.wait(async {
                                    tokio::time::sleep(Duration::from_millis(150)).await;
                                    Ok::<_, ModelError>(())
                                })
                                .await?;
                            }
                        }
                        if self.ctx.cancellation_token.is_cancelled() {
                            return Err(ModelError::Cancelled.into());
                        }
                    }
                }
            }
            let observation_id = self
                .last
                .as_ref()
                .map(|o| o.observation_id)
                .unwrap_or_default();
            return Ok(executed(
                Receipt {
                    observation_id,
                    started_at,
                    completed_at: Instant::now(),
                },
                None,
            ));
        }
        if matches!(update, Update::Ready(Action::Inspect { target: None })) {
            let started_at = Instant::now();
            let observation_id = self
                .capture(self.capture_request.clone())
                .await?
                .observation_id;
            return Ok(executed(
                Receipt {
                    observation_id,
                    started_at,
                    completed_at: Instant::now(),
                },
                None,
            ));
        }
        if gate::acts_on_desktop(&update) {
            let permitted = if pin.is_some() {
                ExecutionMode::StepConfirm
            } else {
                ExecutionMode::Standard
            };
            if self.ctx.execution_mode.is_stricter_than(permitted) {
                return Ok(ResultMsg::Failed(
                    "Desktop input not authorized in this mode".into(),
                ));
            }
        }
        let mut before =
            if instant && self.browser_guard && matches!(update, Update::Ready(Action::Key { .. }))
            {
                let fresh = if pin.is_some() {
                    self.before().await?
                } else {
                    self.capture(self.capture_request.clone()).await?
                };
                if !instant::is_browser(fresh.active_window.as_ref()) {
                    return Ok(ResultMsg::Failed(
                        "Focused window is no longer a browser".into(),
                    ));
                }
                fresh
            } else {
                self.before().await?
            };
        // The baseline for the adaptive settle: the frame the action intends
        // to change.
        self.before_for_settle = Some(before.clone());
        let mut id = before.observation_id;
        let started_at = Instant::now();
        let mut predicate = None;
        let mut resolved_window_id: Option<String> = None;
        let mut grounded = false;
        let mut located_query: Option<String> = None;
        let mut effect = String::new();
        // Captured before the action match consumes `update`.
        let busy_skip_eligible = matches!(
            &update,
            Update::Ready(
                Action::Move { .. }
                    | Action::Scroll { .. }
                    | Action::Wait(_)
                    | Action::WaitOn { .. }
                    | Action::Inspect { .. }
            )
        );
        let (receipt, target_roi) = match update {
            Update::SemanticAction {
                intent,
                target,
                expected_effect,
            } => {
                if predicate.is_none() && self.local_proof {
                    predicate = local_text_proof(&expected_effect)
                        .map(|text| OsPredicate::ScreenTextContains { text });
                }
                effect = expected_effect;
                match intent.to_ascii_lowercase().as_str() {
                    "clipboard_paste" => {
                        let primitive = if target.is_empty() {
                            Primitive::Key {
                                chord: self.desktop.paste_chord(),
                            }
                        } else {
                            Primitive::Text(target)
                        };
                        (self.apply(&before, primitive).await?, None)
                    }
                    "focus_window" => {
                        native::validate_focus_target(&target)?;
                        if let Some(candidates) = self.wait(self.desktop.list_windows()).await? {
                            match pick_focus_window(&candidates, &target) {
                                FocusMatch::Unique(chosen) => {
                                    if let Some(confirmed) = self
                                        .confirm_already_focused(
                                            &mut before,
                                            before_out,
                                            started_at,
                                            |obs| {
                                                obs.active_window.as_ref().is_some_and(|active| {
                                                    active.id.eq_ignore_ascii_case(&chosen.id)
                                                })
                                            },
                                        )
                                        .await?
                                    {
                                        return Ok(confirmed);
                                    }
                                    id = before.observation_id;
                                    let activated = self
                                        .wait(self.desktop.focus_window_by_id(&chosen.id))
                                        .await?;
                                    // A unique ID or app can still have a shared title.
                                    // Never retry by title if it loses that distinction.
                                    if !activated
                                        && matches!(
                                            pick_focus_window(&candidates, &chosen.title),
                                            FocusMatch::Unique(window) if window.id == chosen.id
                                        )
                                    {
                                        // The exact-ID check below reports the real
                                        // outcome, so a fallback that exits non-zero
                                        // (AppActivate sometimes does after it has
                                        // focused the window) must not end the step.
                                        // Cancellation and deadline errors still do.
                                        match self
                                            .wait(native::launch("focus_window", &chosen.title))
                                            .await
                                        {
                                            Ok(())
                                            | Err(ControlError::Desktop(DesktopError::Backend(
                                                _,
                                            ))) => {}
                                            Err(error) => return Err(error),
                                        }
                                    }
                                    resolved_window_id = Some(chosen.id.clone());
                                }
                                FocusMatch::Ambiguous(matches) => {
                                    return Ok(ResultMsg::Failed(
                                        crate::desktop::focus::format_ambiguous(&target, &matches),
                                    ));
                                }
                                FocusMatch::None => {
                                    return Err(DesktopError::Backend(format!(
                                        "focus_window failed: no window matches \"{target}\""
                                    ))
                                    .into());
                                }
                            }
                        } else {
                            if let Some(confirmed) = self
                                .confirm_already_focused(
                                    &mut before,
                                    before_out,
                                    started_at,
                                    |obs| native::focused(obs, &target),
                                )
                                .await?
                            {
                                return Ok(confirmed);
                            }
                            id = before.observation_id;
                            self.wait(native::launch("focus_window", &target)).await?;
                            predicate = Some(OsPredicate::WindowTitleContains(target));
                        }
                        let receipt = Receipt {
                            observation_id: id,
                            started_at,
                            completed_at: Instant::now(),
                        };
                        (receipt, None)
                    }
                    name @ ("open_url" | "launch_app") => {
                        self.wait(native::launch(name, &target)).await?;
                        let receipt = Receipt {
                            observation_id: id,
                            started_at,
                            completed_at: Instant::now(),
                        };
                        (receipt, None)
                    }
                    name if name == "click" || gate::destructive(name) => {
                        let query = if target.trim().is_empty() {
                            intent
                        } else {
                            target
                        };
                        located_query = Some(query.clone());
                        let goal = motion::goal(Action::Click {
                            target: Target::Query(query),
                            button: MouseButton::Left,
                            count: 1,
                        })?;
                        grounded = true;
                        match self.drive_fresh(&mut before, goal, pin).await? {
                            Ok(result) => result,
                            Err(reason) => return Ok(ResultMsg::Failed(reason)),
                        }
                    }
                    _ => return Ok(ResultMsg::Failed("Unsupported semantic action".into())),
                }
            }
            Update::Ready(Action::Key { chord }) => {
                let receipt = self.apply(&before, Primitive::Key { chord }).await?;
                // After Enter/Tab/Backspace a deterministic key can be proven
                // by the focused value when the model quoted what it expects;
                // the key has no expected_effect text of its own, so only the
                // textual verification path (below) can attach one.
                (receipt, None)
            }
            Update::Ready(Action::Text(text)) => {
                let receipt = self.apply(&before, Primitive::Text(text.clone())).await?;
                // Typing is a deterministic text entry: when the focused
                // control's value is readable before and after, the local
                // proof confirms it (same digest) without a remote visual call.
                // Anything less stays the ordinary executed path, so a working
                // step never becomes a retry.
                if self.local_proof
                    && !instant
                    && let Some(proof) = typed_proof(&before, &text)
                {
                    if let Ok(after) = self.after(receipt).await {
                        let verdict = crate::models::verify::evaluate(
                            &crate::models::Check {
                                target_roi: None,
                                before: before.clone(),
                                after: after.clone(),
                                expected_effect: format!("Typed {text}"),
                                stop_condition: None,
                                predicate: Some(proof),
                            },
                            None,
                        );
                        if matches!(verdict, Verdict::Confirmed { .. }) {
                            return Ok(ResultMsg::Verified(Evidence {
                                observation_id: after.observation_id,
                                verdict,
                                elapsed: receipt.completed_at.saturating_duration_since(started_at),
                            }));
                        }
                        // Not confirmed: keep this frame; the owner's own
                        // `after` in the same step reuses it (after_done).
                    }
                }
                (receipt, None)
            }
            Update::Ready(Action::Scroll {
                target: Target::Point(target),
                delta,
            }) if instant && pin.is_none() => (
                self.apply(&before, Primitive::Scroll { target, delta })
                    .await?,
                None,
            ),
            Update::Ready(action) => {
                // Name the control inside the claim: a generic "target was
                // clicked" gives the verifier nothing to look for.
                let describe = |target: &Target| match target {
                    Target::Query(query) => format!("{query:?}"),
                    Target::Point(point) => format!("at ({:.2}, {:.2})", point.x, point.y),
                };
                located_query = match &action {
                    Action::Click { target, .. }
                    | Action::Drag { to: target, .. }
                    | Action::Scroll { target, .. } => match target {
                        Target::Query(query) => Some(query.clone()),
                        Target::Point(_) => None,
                    },
                    _ => None,
                };
                effect = match &action {
                    Action::Click { target, .. } => {
                        format!("The control {} was clicked.", describe(target))
                    }
                    Action::Drag { to, .. } => {
                        format!("The item moved to {}.", describe(to))
                    }
                    Action::Scroll { target, .. } => {
                        format!("The view at {} scrolled.", describe(target))
                    }
                    _ => String::new(),
                };
                grounded = true;
                match self
                    .drive_fresh(&mut before, motion::goal(action)?, pin)
                    .await?
                {
                    Ok(result) => result,
                    Err(reason) => return Ok(ResultMsg::Failed(reason)),
                }
            }
            Update::Block(_) => {
                return Ok(ResultMsg::Failed(
                    "Action block execution pending scheduler integration".into(),
                ));
            }
            _ => return Ok(ResultMsg::Failed("Unsupported action".into())),
        };
        self.action_may_skip = self.busy_skip && !instant && busy_skip_eligible;
        let grounding = grounded.then(|| receipt.started_at.saturating_duration_since(started_at));
        if instant || effect.is_empty() {
            return Ok(executed(receipt, grounding));
        }
        let after = match self.after(receipt).await {
            Ok(frame) => frame,
            Err(failure) => return Ok(failure),
        };
        // Busy-screen skip: the only post-action change was pixel noise inside
        // a region that was already changing on its own with the same active
        // window. No verdict is asked (remote visual skipped); the step
        // reports Executed rather than a verdict about noise.
        if self.busy_skipped {
            return Ok(executed(receipt, grounding));
        }
        let observation_id = after.observation_id;
        let check = Check {
            target_roi,
            before,
            after,
            expected_effect: effect,
            predicate,
            stop_condition: None,
        };
        let verdict = if let Some(expected_id) = resolved_window_id.as_deref() {
            native::verify_focused_window_id(&check.after, expected_id)
        } else if let Some(OsPredicate::WindowTitleContains(target)) = &check.predicate
            && native::focused(&check.after, target)
        {
            Verdict::Confirmed {
                reason: "Window focused".into(),
            }
        } else {
            // The verifier judges the post-action frame; at the same time the
            // next queued visual click can be grounded on that same frame, so
            // its step finds a cache hit instead of a second round trip. The
            // prefetch is advisory: once the verifier answers, only a short
            // grace period remains, and a deadline or error only drops it.
            let prefetched = self
                .prefetch
                .as_ref()
                .and_then(|slot| slot.lock().ok().and_then(|mut next| next.take()));
            let locate = prefetched.map(|query| {
                let (motor, ctx, frame) =
                    (self.motor.clone(), self.ctx.clone(), check.after.clone());
                async move {
                    use futures::StreamExt;
                    let mut events = motor.run(
                        ctx,
                        MotorGoal::Locate { query },
                        futures::stream::iter([frame]).boxed(),
                    );
                    while let Some(Ok(event)) = events.next().await {
                        if matches!(event, crate::models::MotorEvent::Finished { .. }) {
                            break;
                        }
                    }
                }
            });
            let assess = self.verify.assess(self.ctx.clone(), check);
            let merged = self
                .wait(async move {
                    let Some(locate) = locate else {
                        return assess.await;
                    };
                    let mut locate = Box::pin(locate);
                    let mut assess = Box::pin(assess);
                    let mut locate_done = false;
                    // The prefetch starts now and runs beside the verifier.
                    let verdict = tokio::select! {
                        biased;
                        v = &mut assess => v,
                        _ = &mut locate => {
                            locate_done = true;
                            (&mut assess).await
                        }
                    };
                    if !locate_done {
                        // Past the verdict only a bounded grace window remains,
                        // so a slow prefetch never delays the current step.
                        let _ = tokio::time::timeout(PREFETCH_GRACE, &mut locate).await;
                    }
                    verdict
                })
                .await;
            match merged {
                Ok(verdict) => verdict,
                Err(error) => {
                    return Ok(ResultMsg::AppliedUnverified {
                        receipt,
                        reason: format!("Action executed. Verification failed: {error}"),
                    });
                }
            }
        };
        if let Some(query) = &located_query {
            match &verdict {
                Verdict::Confirmed { .. } => self.motor.note_effective(query),
                // Contradicted means the screen clearly shows the effect did
                // not happen; Uncertain may be a timing artefact but a retry
                // should still look afresh. Both drop the cached point.
                Verdict::Contradicted { .. } | Verdict::Uncertain { .. } => {
                    self.motor.note_ineffective(query)
                }
            }
        }
        Ok(ResultMsg::Verified(Evidence {
            observation_id,
            verdict,
            elapsed: started_at.elapsed(),
        }))
    }
}

pub(super) fn executed(receipt: Receipt, grounding: Option<Duration>) -> ResultMsg {
    ResultMsg::Executed {
        timings: Timings {
            queued: Duration::ZERO,
            grounding,
            execution: receipt.completed_at.duration_since(receipt.started_at),
        },
        receipt,
    }
}

#[cfg(test)]
mod verify_budget_tests {
    use super::*;
    use crate::control::{ControlError, ResultMsg, SessionState};
    use crate::models::Verdict;

    fn evidence(verdict: Verdict) -> Result<ResultMsg, ControlError> {
        Ok(ResultMsg::Verified(Evidence {
            observation_id: 1,
            verdict,
            elapsed: Duration::ZERO,
        }))
    }

    fn uncertain() -> Result<ResultMsg, ControlError> {
        evidence(Verdict::Uncertain {
            reason: "no visible change".into(),
        })
    }

    fn confirmed() -> Result<ResultMsg, ControlError> {
        evidence(Verdict::Confirmed {
            reason: "matched".into(),
        })
    }

    fn applied() -> Result<ResultMsg, ControlError> {
        Ok(ResultMsg::AppliedUnverified {
            receipt: crate::desktop::Receipt {
                observation_id: 1,
                started_at: tokio::time::Instant::now(),
                completed_at: tokio::time::Instant::now(),
            },
            reason: "capture failed".into(),
        })
    }

    #[test]
    fn uncounted_misses_never_accumulate() {
        let mut budget = VerifyBudget::default();
        for _ in 0..10 {
            assert!(!budget.exhausted(false, &uncertain()));
            assert!(!budget.exhausted(false, &applied()));
        }
        // The misses above left no residue: a counted run still gets three.
        assert!(!budget.exhausted(true, &uncertain()));
        assert!(!budget.exhausted(true, &uncertain()));
        assert!(budget.exhausted(true, &uncertain()));
    }

    #[test]
    fn counted_misses_trip_on_the_third_and_confirmation_resets() {
        let mut budget = VerifyBudget::default();
        assert!(!budget.exhausted(true, &uncertain()));
        assert!(!budget.exhausted(true, &applied()));
        // Third miss trips the pause.
        assert!(budget.exhausted(true, &uncertain()));
        // Confirmation clears the streak.
        assert!(!budget.exhausted(true, &confirmed()));
        assert!(!budget.exhausted(true, &uncertain()));
        assert!(!budget.exhausted(true, &uncertain()));
        assert!(budget.exhausted(true, &uncertain()));
    }

    #[test]
    fn uncounted_confirmation_still_clears_the_streak() {
        let mut budget = VerifyBudget::default();
        assert!(!budget.exhausted(true, &uncertain()));
        assert!(!budget.exhausted(true, &uncertain()));
        // A launch that succeeds is positive evidence of progress even though
        // its own failures are not counted.
        assert!(!budget.exhausted(false, &confirmed()));
        assert!(!budget.exhausted(true, &uncertain()));
        assert!(!budget.exhausted(true, &uncertain()));
        assert!(budget.exhausted(true, &uncertain()));
    }

    #[test]
    fn results_without_a_verdict_do_not_count() {
        let mut budget = VerifyBudget::default();
        let blocked = Err(ControlError::Blocked(SessionState::Paused));
        let failed = Ok(ResultMsg::Failed("no such window".into()));
        for _ in 0..5 {
            assert!(!budget.exhausted(true, &blocked));
            assert!(!budget.exhausted(true, &failed));
        }
        // Still three counted misses before a pause.
        assert!(!budget.exhausted(true, &uncertain()));
        assert!(!budget.exhausted(true, &uncertain()));
        assert!(budget.exhausted(true, &uncertain()));
    }
}

#[cfg(test)]
mod adaptive_settle_tests {
    use super::*;
    use crate::desktop::{Observation, Rect};
    use image::{Rgba, RgbaImage};
    use std::sync::Arc;

    fn frame(id: u64, pixel: u8) -> Observation {
        Observation {
            observation_id: id,
            captured_at: Instant::now(),
            bounds: Rect {
                x: 0,
                y: 0,
                width: 64,
                height: 48,
            },
            frame: Arc::new(RgbaImage::from_pixel(64, 48, Rgba([pixel; 4]))),
            monitors: Vec::new(),
            active_window: None,
            pointer: None,
        }
    }

    #[test]
    fn identical_frames_are_unchanged_and_a_repaint_is_not() {
        assert!(frame_is_unchanged(&frame(1, 10), &frame(2, 10)));
        assert!(!frame_is_unchanged(&frame(1, 10), &frame(2, 200)));
    }
}

#[cfg(test)]
mod local_proof_tests {
    use super::*;

    fn with_focus(focused: Option<&str>) -> Observation {
        Observation {
            observation_id: 1,
            captured_at: Instant::now(),
            bounds: Rect {
                x: 0,
                y: 0,
                width: 8,
                height: 4,
            },
            frame: Arc::new(image::RgbaImage::new(8, 4)),
            monitors: Vec::new(),
            active_window: Some(crate::desktop::WindowInfo {
                editable: Some(true),
                id: "w1".into(),
                title: "Notes".into(),
                app: Some("Notes".into()),
                bounds: None,
            }),
            pointer: None,
        }
    }

    #[test]
    fn a_quoted_expectation_becomes_a_local_screen_text_proof() {
        assert_eq!(
            local_text_proof("The title bar shows \u{201c}Saved\u{201d}"),
            Some("Saved".into())
        );
        assert_eq!(
            local_text_proof("banner says \"Done\""),
            Some("Done".into())
        );
        assert_eq!(
            local_text_proof("显示\u{300c}已完成\u{300d}"),
            Some("已完成".into())
        );
        // Prose without a quote is not a proof text.
        assert_eq!(local_text_proof("the dialog closed"), None);
        // Too short or with control characters is refused.
        assert_eq!(local_text_proof("\"x\""), None);
        assert_eq!(local_text_proof("\"a\nb\""), None);
    }

    #[test]
    fn typing_proves_the_focused_value_only_when_it_is_readable() {
        // Without a focused value (no AX / non-macOS / not a text field) no
        // proof is offered and the ordinary executed path remains.
        assert_eq!(typed_proof(&with_focus(None), "hello"), None);
        // Empty text or erasing control characters are refused.
        assert_eq!(typed_proof(&with_focus(None), ""), None);
        assert_eq!(typed_proof(&with_focus(None), "a\x08b"), None);
        // A line break is ordinary text: the proof still needs a readable
        // focused value, but the break itself is no longer refused.
        assert!(typed_proof(&with_focus(None), "a\nb").is_none());
    }

    #[test]
    fn a_screen_text_proof_confirms_on_a_title_hit_and_stays_uncertain_on_a_miss() {
        let evaluate = |text: &str| {
            crate::models::verify::evaluate(
                &Check {
                    target_roi: None,
                    before: with_focus(None),
                    after: with_focus(None),
                    expected_effect: "saved".into(),
                    stop_condition: None,
                    predicate: Some(OsPredicate::ScreenTextContains { text: text.into() }),
                },
                None,
            )
        };
        // The fixture's active window title is "Notes".
        assert_eq!(
            evaluate("note"),
            Verdict::Confirmed {
                reason: "Screen text matches".into()
            }
        );
        // A miss is uncertain, never a contradiction: the visual verifier
        // still decides and a working step does not turn into a retry.
        assert_eq!(
            evaluate("Saved"),
            Verdict::Uncertain {
                reason: "Screen text does not match".into()
            }
        );
    }
}
