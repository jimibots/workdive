//! Background frame sampling: a screen-change signal, never an observation.
//!
//! The sampler captures with `observe_passive` (it takes no slot in the
//! 16-entry observation pool and never increments `observation_id`), compares
//! each frame with the previous one through `FrameGate`, and publishes a
//! `FrameSignal` only when the picture changed or a heartbeat is due. It never
//! feeds `self.last` and never replaces a capture: a waiter that sees a signal
//! still calls `capture()` for the frame it verifies, so the observation pool,
//! `apply(observation_id, …)` staleness and the single-writer owner are
//! untouched. `frame_stream = "off"` drops the sampler and restores the
//! original fixed-interval polling.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{Notify, watch};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::desktop::{CaptureRequest, DesktopBackend};
use crate::frame::FrameGate;

/// Sampling period. The sampler never overlaps itself: the effective period is
/// `max(interval, capture cost)`.
const PUMP_INTERVAL: Duration = Duration::from_millis(250);
/// A signal is sent on a sample with no change this often, so a waiter cannot
/// hang because a platform stopped delivering frames.
const PUMP_HEARTBEAT: Duration = Duration::from_millis(1000);
/// HUD interaction (typing, hover, a click) pauses sampling for this long, so
/// the companion's own animation is not mistaken for a screen change.
pub(super) const PUMP_HUD_PAUSE: Duration = Duration::from_millis(300);

/// What the sampler publishes: only what changed, plus an id a waiter can
/// remember. It never carries a frame, so nothing can act on a sampled picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FrameSignal {
    pub id: u64,
    pub at: Instant,
    /// True when this is the unchanged heartbeat rather than a changed frame.
    pub heartbeat: bool,
}

impl Default for FrameSignal {
    fn default() -> Self {
        Self {
            id: 0,
            at: Instant::now(),
            heartbeat: true,
        }
    }
}

/// Sampling state shared between the sampler task and its owner. `paused_until`
/// is pushed forward by HUD interaction; the sampler skips frames until then.
/// `wake` lets an action land and have the next sample taken at once instead
/// of waiting out the current period.
#[derive(Clone, Default)]
pub(super) struct PumpControl {
    paused_until: Arc<Mutex<Option<Instant>>>,
    wake: Arc<Notify>,
}

impl PumpControl {
    pub(super) fn pause(&self, duration: Duration) {
        if let Ok(mut guard) = self.paused_until.lock() {
            let until = Instant::now() + duration;
            *guard = Some(guard.map_or(until, |current| current.max(until)));
        }
    }

    /// Sample now instead of at the next period.
    pub(super) fn kick(&self) {
        self.wake.notify_one();
    }

    fn paused(&self) -> bool {
        self.paused_until
            .lock()
            .map(|guard| guard.is_some_and(|until| until > Instant::now()))
            .unwrap_or(false)
    }
}

/// A running sampler. Dropping it stops the task.
pub(super) struct FramePump {
    cancel: CancellationToken,
    view: PumpView,
}

impl FramePump {
    /// Start sampling on a dedicated task. The task ends when `cancel` is
    /// cancelled or the handle is dropped. `view` is filled in place, so a
    /// `Work` that already holds a clone starts seeing signals at once.
    pub(super) fn start(
        desktop: Arc<dyn DesktopBackend>,
        request: CaptureRequest,
        cancel: CancellationToken,
        view: &PumpView,
    ) -> Self {
        let (tx, rx) = watch::channel(FrameSignal::default());
        let control = PumpControl::default();
        let task_control = control.clone();
        let task_cancel = cancel.child_token();
        view.install(rx, control);
        tokio::spawn(async move {
            let mut gate = FrameGate::default();
            let mut last_publish = Instant::now();
            let mut id = 0u64;
            loop {
                tokio::select! {
                    biased;
                    _ = task_cancel.cancelled() => break,
                    // An action just landed: sample now, not at the next period.
                    _ = task_control.wake.notified() => {}
                    _ = tokio::time::sleep(PUMP_INTERVAL) => {}
                }
                if task_cancel.is_cancelled() {
                    break;
                }
                if task_control.paused() {
                    // Keep the paused window from looking like a change: skip
                    // the sample entirely and try again next period.
                    continue;
                }
                let frame = match desktop.observe_passive(request.clone()).await {
                    Ok(frame) => frame,
                    Err(_) => continue,
                };
                let decision = gate.observe(&frame);
                // `FrameGate` compares a pending frame with the last committed
                // one; promote it so the next sample is compared with this one.
                gate.mark_sent(frame.observation_id);
                let heartbeat_due = last_publish.elapsed() >= PUMP_HEARTBEAT;
                if !decision.send_frame && !heartbeat_due {
                    continue;
                }
                id += 1;
                last_publish = Instant::now();
                let signal = FrameSignal {
                    id,
                    at: last_publish,
                    heartbeat: !decision.send_frame,
                };
                // No receivers left: the owner dropped its view, stop sampling.
                if tx.send(signal).is_err() {
                    break;
                }
            }
        });
        Self {
            cancel,
            view: view.clone(),
        }
    }
}

impl Drop for FramePump {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.view.clear();
    }
}

/// What a `Work` holds to hear the sampler: a shared slot the owner fills
/// while a session is Running and clears when it leaves Running. A `Work`
/// created before the pump started still sees it once it starts.
#[derive(Clone, Default)]
pub(super) struct PumpView {
    slot: Arc<Mutex<Option<PumpChannel>>>,
}

/// The live sampler channel: the signal receiver plus the control half.
type PumpChannel = (watch::Receiver<FrameSignal>, PumpControl);

impl PumpView {
    fn install(&self, rx: watch::Receiver<FrameSignal>, control: PumpControl) {
        if let Ok(mut slot) = self.slot.lock() {
            *slot = Some((rx, control));
        }
    }

    fn clear(&self) {
        if let Ok(mut slot) = self.slot.lock() {
            *slot = None;
        }
    }

    fn snapshot(&self) -> Option<(watch::Receiver<FrameSignal>, PumpControl)> {
        self.slot.lock().ok().and_then(|slot| slot.clone())
    }

    /// HUD interaction just happened: stop sampling for a moment so the HUD's
    /// own animation is not mistaken for a screen change.
    pub(super) fn hud_pause(&self) {
        if let Some((_, control)) = self.snapshot() {
            control.pause(PUMP_HUD_PAUSE);
        }
    }

    /// Ask the sampler to look now, and return the id of the last signal this
    /// caller has observed. `None` when no sampler runs.
    pub(super) fn kick(&self) -> Option<u64> {
        let (rx, control) = self.snapshot()?;
        let after = rx.borrow().id;
        control.kick();
        Some(after)
    }

    /// Wait until the picture changed (a non-heartbeat signal newer than
    /// `after`) or `until` passes. `None` without a sampler or on timeout.
    pub(super) async fn wait_change(&self, after: u64, until: Instant) -> Option<FrameSignal> {
        let (mut rx, _) = self.snapshot()?;
        let mut last = after;
        loop {
            let signal = wait_after(&mut rx, last, until).await?;
            last = signal.id;
            if !signal.heartbeat {
                return Some(signal);
            }
        }
    }
}

/// Wait until a signal with a strictly larger `id` arrives, or `until` passes.
/// Returns `None` on timeout or once the sampler task has stopped.
async fn wait_after(
    rx: &mut watch::Receiver<FrameSignal>,
    after: u64,
    until: Instant,
) -> Option<FrameSignal> {
    loop {
        let current = *rx.borrow_and_update();
        if current.id > after {
            return Some(current);
        }
        let remaining = until.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        if tokio::time::timeout(remaining, rx.changed()).await.is_err() {
            return None;
        }
    }
}
