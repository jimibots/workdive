use super::*;
use futures::{FutureExt, StreamExt};
use tokio::time::advance;

const SCREEN: Rect = Rect {
    x: -800,
    y: 0,
    width: 800,
    height: 600,
};
#[derive(Default)]
struct Display {
    poll: Option<Duration>,
    frames: Vec<Instant>,
    canvases: usize,
    region: Option<Rect>,
    inputs: Vec<UiInput>,
    panel: bool,
    panel_dirty: Vec<bool>,
}
impl Surfaces for Display {
    fn poll_interval(&self) -> Option<Duration> {
        self.poll
    }
    fn workspace(&self) -> ResultOf<Rect> {
        Ok(SCREEN)
    }
    fn displays(&self) -> ResultOf<Vec<crate::desktop::MonitorInfo>> {
        Ok(vec![crate::desktop::MonitorInfo {
            id: "clock".into(),
            bounds: SCREEN,
            scale_factor: 1.0,
            primary: true,
            work_area: None,
        }])
    }
    fn draw_update(&mut self, u: DrawUpdate<'_>) -> ResultOf<()> {
        self.region = u.pill_input.map(|shape| shape.rect);
        self.panel = u.panel.is_some();
        self.panel_dirty.push(u.panel_dirty);
        self.draw(u.canvas, u.pill, u.workspace, u.pill_bounds)
    }
    fn draw(&mut self, canvas: Option<&Pixmap>, pill: &Pixmap, _: Rect, b: Rect) -> ResultOf<()> {
        assert_eq!((pill.width(), pill.height()), (b.width, b.height));
        self.frames.push(Instant::now());
        self.canvases += usize::from(canvas.is_some());
        Ok(())
    }
    fn set_visible(&mut self, _: bool) -> ResultOf<()> {
        Ok(())
    }
    fn set_editing(&mut self, _: bool) -> ResultOf<()> {
        Ok(())
    }
    fn poll(&mut self) -> ResultOf<Vec<UiInput>> {
        Ok(std::mem::take(&mut self.inputs))
    }
}

fn hud(pill: PillState) -> Hud<Display> {
    let mut h = Hud::with_options(
        Display::default(),
        Events::default(),
        HudOptions {
            style: HudStyle::Companion,
            ..Default::default()
        },
        Shared::default(),
    );
    h.present_context(
        Scene {
            revision: 1,
            bounds: SCREEN,
            shapes: vec![],
            pill,
        },
        Some(HudContext::default()),
    )
    .unwrap();
    h
}

#[tokio::test(start_paused = true)]
async fn settled_minute_has_no_deadline_or_upload_even_with_backend_polls() {
    let mut h = hud(PillState::Ready);
    assert_eq!(
        h.wait_duration(Instant::now()),
        Some(Duration::from_secs(10))
    );
    advance(Duration::from_secs(10)).await;
    h.poll().unwrap();
    for _ in 0..6 {
        advance(companion::CADENCE).await;
        h.poll().unwrap();
    }
    assert_eq!(h.windows.region.unwrap().width, 18);
    assert_eq!(h.wait_duration(Instant::now()), None);
    let count = h.windows.frames.len();
    advance(Duration::from_secs(60)).await;
    assert_eq!(h.wait_duration(Instant::now()), None);
    h.windows.poll = Some(Duration::from_millis(16));
    for _ in 0..3750 {
        advance(Duration::from_millis(16)).await;
        h.poll().unwrap();
    }
    assert_eq!(h.windows.frames.len(), count);
    assert_eq!(h.windows.canvases, 1);
    h.windows.inputs.push(UiInput::Motion(-5, 48));
    h.poll().unwrap();
    let start = Instant::now();
    for _ in 0..6 {
        advance(companion::CADENCE).await;
        h.poll().unwrap();
    }
    assert!((200..=320).contains(&start.elapsed().as_millis()));
    assert_eq!(h.windows.region.unwrap().width, 56);
    assert_eq!(h.windows.canvases, 1);
}

#[tokio::test(start_paused = true)]
async fn active_helmet_frames_never_upload_canvas_or_exceed_24_fps() {
    use companion::CompanionState;
    let mut h = hud(PillState::Listening);
    assert_eq!(h.chrome.motion.state, CompanionState::Idle);
    for _ in 0..6 {
        advance(companion::CADENCE).await;
        h.poll().unwrap();
    }
    advance(Duration::from_secs(10)).await;
    h.poll().unwrap();
    for _ in 0..6 {
        advance(companion::CADENCE).await;
        h.poll().unwrap();
    }
    assert_eq!(h.wait_duration(Instant::now()), None);
    h.windows.poll = Some(Duration::from_millis(16));
    let settled_frames = h.windows.frames.len();
    for _ in 0..3750 {
        advance(Duration::from_millis(16)).await;
        h.poll().unwrap();
    }
    assert_eq!(h.windows.frames.len(), settled_frames);
    assert_eq!(h.windows.canvases, 1);

    h.shared.feedback.lock().unwrap().push(HudCue {
        generation_id: 0,
        seq: 1,
        at: Instant::now(),
        kind: HudCueKind::Partial("hello".into()),
    });
    h.poll().unwrap();
    let start = h.windows.frames.len();
    for _ in 0..1000 {
        advance(Duration::from_millis(1)).await;
        h.poll().unwrap();
    }
    assert_eq!(h.chrome.motion.state, CompanionState::Listening);
    assert!((20..=24).contains(&(h.windows.frames.len() - start)));
    assert_eq!(h.windows.canvases, 1);

    h.shared.feedback.lock().unwrap().push(HudCue {
        generation_id: 0,
        seq: 2,
        at: Instant::now(),
        kind: HudCueKind::Partial(String::new()),
    });
    advance(companion::CADENCE).await;
    h.poll().unwrap();
    assert_eq!(h.chrome.motion.state, CompanionState::Idle);

    let mut h = hud(PillState::Running);
    for _ in 0..1000 {
        advance(Duration::from_millis(1)).await;
        h.poll().unwrap();
    }
    assert!((20..=24).contains(&(h.windows.frames.len() - 1)));
    for times in h.windows.frames.windows(2) {
        assert!(times[1] - times[0] >= Duration::from_secs_f64(1. / 24.));
    }
    assert_eq!(h.windows.canvases, 1);
    assert_eq!(h.pill.unwrap().width(), 96);
}

#[tokio::test(start_paused = true)]
async fn paused_helmet_is_static_and_distinct_from_ready() {
    use companion::CompanionState;
    let ready = hud(PillState::Ready);
    let mut paused = hud(PillState::Paused);
    assert_eq!(paused.chrome.motion.state, CompanionState::Idle);
    assert_ne!(
        ready.pill.as_ref().unwrap().data(),
        paused.pill.as_ref().unwrap().data()
    );
    advance(Duration::from_secs(10)).await;
    paused.poll().unwrap();
    for _ in 0..6 {
        advance(companion::CADENCE).await;
        paused.poll().unwrap();
    }
    assert_eq!(paused.wait_duration(Instant::now()), None);
    let count = paused.windows.frames.len();
    for _ in 0..3750 {
        advance(Duration::from_millis(16)).await;
        paused.poll().unwrap();
    }
    assert_eq!(paused.windows.frames.len(), count);
    assert_eq!(paused.windows.canvases, 1);
}

#[tokio::test(start_paused = true)]
async fn drag_never_toggles_or_resumes_and_review_disables_drag() {
    let mut h = hud(PillState::Paused);
    let mut events = h.events.stream();
    let mut actions = h.shared.actions.stream();
    h.windows.inputs.extend([
        UiInput::Press(-48, 48),
        UiInput::Motion(-700, 510),
        UiInput::Release(-700, 510),
    ]);
    h.poll().unwrap();
    assert!(!h.windows.panel);
    assert_eq!(
        actions.next().now_or_never(),
        Some(Some(PanelAction::SetHudPosition(
            crate::config::HudPosition { x: 52, y: 462 }
        )))
    );
    h.windows.inputs.push(UiInput::Click(
        48,
        48,
        InputSource::Physical,
        Instant::now(),
    ));
    h.poll().unwrap();
    assert!(h.windows.panel);
    assert!(events.next().now_or_never().is_none());
    let mut scene = h.scene.clone().unwrap();
    scene.pill = PillState::Reviewing(ReviewPrompt {
        review_id: 1,
        presentation_id: 1,
        details: ReviewDetails::from_summary("Review"),
        deadline: Instant::now() + Duration::from_secs(5),
    });
    h.present_context(scene, Some(HudContext::default()))
        .unwrap();
    assert!(!h.windows.panel);
    h.windows
        .inputs
        .extend([UiInput::Press(-752, 552), UiInput::Release(-48, 48)]);
    h.poll().unwrap();
    assert!(actions.next().now_or_never().is_none());
}

#[tokio::test(start_paused = true)]
async fn acting_tracks_the_target_and_retires_without_showing_done() {
    use companion::CompanionState;
    let mut h = hud(PillState::Running);
    for (seq, x) in [(1, -790), (3, -1)] {
        {
            let mut pending = h.shared.feedback.lock().unwrap();
            for (seq, kind) in [
                (seq, HudCueKind::Phase(HudPhase::Moving)),
                (
                    seq + 1,
                    HudCueKind::Target(HudTarget {
                        point: (x, 48),
                        bounds: None,
                    }),
                ),
            ] {
                pending.push(HudCue {
                    generation_id: 0,
                    seq,
                    at: Instant::now(),
                    kind,
                });
            }
        }
        advance(companion::CADENCE).await;
        h.poll().unwrap();
        assert_eq!(h.chrome.motion.state, CompanionState::Acting);
        let p = h.pill.as_ref().unwrap();
        let eye = if x < -48 { 37 } else { 45 };
        assert_eq!(p.pixel(eye, 50).unwrap().red(), 244);
        assert_eq!(h.windows.canvases, 1);
    }
    advance(Duration::from_secs(2)).await;
    h.poll().unwrap();
    assert_eq!(h.chrome.motion.state, CompanionState::Thinking);
}

#[tokio::test(start_paused = true)]
async fn pointer_leave_returns_to_tuck_with_zero_settled_wakeups() {
    let mut h = hud(PillState::Ready);
    advance(Duration::from_secs(10)).await;
    h.poll().unwrap();
    for _ in 0..6 {
        advance(companion::CADENCE).await;
        h.poll().unwrap();
    }
    assert_eq!(h.wait_duration(Instant::now()), None);
    h.windows.inputs.push(UiInput::Motion(-5, 48));
    h.poll().unwrap();
    for _ in 0..6 {
        advance(companion::CADENCE).await;
        h.poll().unwrap();
    }
    assert!(h.chrome.motion.hovered);
    h.windows.inputs.push(UiInput::Leave);
    h.poll().unwrap();
    assert!(!h.chrome.motion.hovered);
    assert_eq!(
        h.wait_duration(Instant::now()),
        Some(Duration::from_secs(10))
    );
    advance(Duration::from_secs(10)).await;
    h.poll().unwrap();
    for _ in 0..6 {
        advance(companion::CADENCE).await;
        h.poll().unwrap();
    }
    assert_eq!(h.wait_duration(Instant::now()), None);
}

#[tokio::test(start_paused = true)]
async fn toggle_panel_opens_in_tray_only_and_press_click_does_not_double_toggle() {
    let mut h = hud(PillState::Ready);
    h.request(Command::Style(HudStyle::TrayOnly)).unwrap();
    h.request(Command::Tray(TrayAvailability::Available))
        .unwrap();
    assert!(!h.windows.panel);
    h.request(Command::TogglePanel).unwrap();
    assert!(h.chrome.open && h.windows.panel);
    assert_eq!(h.windows.panel_dirty.last().copied(), Some(true));
    h.request(Command::TogglePanel).unwrap();
    assert!(!h.chrome.open && !h.windows.panel);

    h.request(Command::Style(HudStyle::Companion)).unwrap();
    h.windows.panel_dirty.clear();
    // Native backends may emit Press + Click on down, then Release on up; only one toggle may fire.
    h.windows.inputs.extend([
        UiInput::Press(-48, 48),
        UiInput::Click(48, 48, InputSource::Physical, Instant::now()),
    ]);
    h.poll().unwrap();
    assert!(!h.chrome.open);
    h.windows.inputs.push(UiInput::Release(-48, 48));
    h.poll().unwrap();
    assert!(h.chrome.open && h.windows.panel);
}

#[test]
fn waker_and_wait_wake_immediately_and_drop_exits_cleanly() {
    use std::sync::{Condvar, Mutex};

    struct WakeState {
        woken: bool,
        waits: usize,
        panels: usize,
        wake_cb: Option<Arc<dyn Fn() + Send + Sync>>,
    }

    struct WakeSurfaces {
        state: Arc<(Mutex<WakeState>, Condvar)>,
    }

    impl Surfaces for WakeSurfaces {
        fn poll_interval(&self) -> Option<Duration> {
            None
        }
        fn waker(&self) -> Option<Arc<dyn Fn() + Send + Sync>> {
            let state = self.state.clone();
            Some(Arc::new(move || {
                let (lock, cvar) = &*state;
                lock.lock().unwrap().woken = true;
                cvar.notify_all();
            }))
        }
        fn wait(&mut self, timeout: Option<Duration>) -> ResultOf<()> {
            let (lock, cvar) = &*self.state;
            let mut guard = lock.lock().unwrap();
            guard.waits += 1;
            cvar.notify_all();
            while !guard.woken {
                match timeout {
                    Some(d) => {
                        let (next, res) = cvar.wait_timeout(guard, d).unwrap();
                        guard = next;
                        if res.timed_out() {
                            break;
                        }
                    }
                    None => guard = cvar.wait(guard).unwrap(),
                }
            }
            guard.woken = false;
            Ok(())
        }
        fn set_wake(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
            let (lock, _) = &*self.state;
            lock.lock().unwrap().wake_cb = Some(wake);
        }
        fn supports_confirmation(&self) -> bool {
            false
        }
        fn workspace(&self) -> ResultOf<Rect> {
            Ok(SCREEN)
        }
        fn displays(&self) -> ResultOf<Vec<crate::desktop::MonitorInfo>> {
            Ok(vec![crate::desktop::MonitorInfo {
                id: "wake".into(),
                bounds: SCREEN,
                scale_factor: 1.0,
                primary: true,
                work_area: None,
            }])
        }
        fn draw_update(&mut self, u: DrawUpdate<'_>) -> ResultOf<()> {
            if u.panel.is_some() {
                let (lock, cvar) = &*self.state;
                lock.lock().unwrap().panels += 1;
                cvar.notify_all();
            }
            Ok(())
        }
        fn draw(&mut self, _: Option<&Pixmap>, _: &Pixmap, _: Rect, _: Rect) -> ResultOf<()> {
            Ok(())
        }
        fn set_visible(&mut self, _: bool) -> ResultOf<()> {
            Ok(())
        }
        fn set_editing(&mut self, _: bool) -> ResultOf<()> {
            Ok(())
        }
        fn poll(&mut self) -> ResultOf<Vec<UiInput>> {
            Ok(Vec::new())
        }
    }

    let state = Arc::new((
        Mutex::new(WakeState {
            woken: false,
            waits: 0,
            panels: 0,
            wake_cb: None,
        }),
        Condvar::new(),
    ));
    let clone = state.clone();
    let overlay = NativeOverlay::start(
        move || Ok(WakeSurfaces { state: clone }),
        HudOptions::default(),
    )
    .unwrap();
    assert!(!overlay.supports_confirmation());
    assert!(overlay.is_visible_surface());
    {
        let (lock, cvar) = &*state;
        let mut guard = lock.lock().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while guard.waits == 0 {
            let (next, res) = cvar
                .wait_timeout(
                    guard,
                    deadline.saturating_duration_since(std::time::Instant::now()),
                )
                .unwrap();
            guard = next;
            assert!(!res.timed_out());
        }
        if let Some(cb) = guard.wake_cb.clone() {
            drop(guard);
            cb();
        }
    }
    overlay.toggle_quick_panel();
    {
        let (lock, cvar) = &*state;
        let mut guard = lock.lock().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while guard.panels == 0 {
            let (next, res) = cvar
                .wait_timeout(
                    guard,
                    deadline.saturating_duration_since(std::time::Instant::now()),
                )
                .unwrap();
            guard = next;
            assert!(!res.timed_out());
        }
    }
    drop(overlay);
}

#[tokio::test(start_paused = true)]
async fn quiet_listening_pill_has_no_tick_and_one_press_per_gesture() {
    let mut h = hud(PillState::Listening);
    h.request(Command::Style(HudStyle::Pill)).unwrap();
    let mut actions = h.shared.actions.stream();
    advance(Duration::from_secs(60)).await;
    h.poll().unwrap();
    assert!(h.wait_duration(Instant::now()).is_none());
    let n = h.windows.frames.len();
    advance(Duration::from_secs(60)).await;
    h.poll().unwrap();
    assert_eq!(n, h.windows.frames.len());
    h.windows.inputs = vec![
        UiInput::Press(-400, 40),
        UiInput::Click(44, 22, InputSource::Physical, Instant::now()),
        UiInput::Release(-400, 40),
    ];
    h.poll().unwrap();
    assert!(h.windows.panel);
    let (r, _) = h
        .chrome
        .view
        .as_ref()
        .unwrap()
        .targets()
        .find(|(_, t)| **t == panel::PanelTarget::Action(PanelAction::Pause))
        .unwrap();
    h.windows.inputs = vec![
        UiInput::PanelClick(r.x + 5, r.y + 5),
        UiInput::PanelClick(r.x + 5, r.y + 5),
    ];
    h.poll().unwrap();
    assert!(!h.windows.panel);
    assert_eq!(
        actions.next().now_or_never(),
        Some(Some(PanelAction::Pause))
    );
    assert!(actions.next().now_or_never().is_none());
    h.windows.inputs = vec![UiInput::PillClick(0, 0)];
    h.poll().unwrap();
    assert!(!h.windows.panel);
    // Layer-shell: body press arms the drag, release without movement toggles.
    let b = h.layout.as_ref().unwrap().bounds;
    h.windows.inputs = vec![
        UiInput::PillClick(44, 22),
        UiInput::Release(b.x + 44, b.y + 22),
    ];
    h.poll().unwrap();
    assert!(h.windows.panel);
}

#[tokio::test(start_paused = true)]
async fn transcript_outlives_the_speech_and_retires_on_its_own_deadline() {
    let mut h = hud(PillState::Listening);
    let cue = |seq, text: &str, at| HudCue {
        generation_id: 0,
        seq,
        at,
        kind: HudCueKind::Partial(text.into()),
    };
    let heard = Instant::now();
    // The worker delivers to whatever the latest ride begins with; the clue
    // has to be visible on that side of the request.
    h.shared.minimum_generation.store(0, Ordering::Release);
    h.shared
        .feedback
        .lock()
        .unwrap()
        .push(cue(1, "open the calendar", heard));
    h.poll().unwrap();
    assert_eq!(h.animation.partial, "open the calendar");
    assert_eq!(
        quoted(&h, &PillState::Listening).as_deref(),
        Some("open the calendar")
    );
    let first = h.pill.as_ref().unwrap().clone();

    // The turn starts: the pill leaves Listening, the words stay.
    h.present_context(
        Scene {
            revision: 2,
            bounds: SCREEN,
            shapes: vec![],
            pill: PillState::Running,
        },
        Some(HudContext {
            generation_id: 0,
            ..Default::default()
        }),
    )
    .unwrap();
    // A new pill state starts a fresh motion record, not a fresh transcript:
    // the words outlive the state that received them.
    assert_eq!(h.animation.partial, "open the calendar");
    assert_eq!(
        quoted(&h, &PillState::Running).as_deref(),
        Some("open the calendar")
    );
    assert!(h.wait_duration(Instant::now()).is_some());

    // While speech was heard less than 5 s ago the pill keeps the speaking
    // presentation: bars bounce (frames redraw the pill) and the transcript
    // stays until its own listening window closes.
    let held = h.wait_duration(Instant::now());
    assert!(
        held.is_some_and(|wait| wait <= SPEAKING_WINDOW),
        "the held transcript arms its own wake: {held:?}"
    );
    advance(Duration::from_millis(FRAME.as_millis() as u64)).await;
    h.poll().unwrap();
    let second = h.pill.as_ref().unwrap().clone();
    assert!(
        first.data() != second.data(),
        "bouncing bars must redraw during the speaking window"
    );
    for _ in 0..30 {
        if h.animation.partial.is_empty() {
            break;
        }
        advance(Duration::from_millis(200)).await;
        h.poll().unwrap();
    }
    assert!(h.animation.partial.is_empty());
    assert_eq!(quoted(&h, &PillState::Running), None);
    // A retired transcript arms nothing: no deadline, no frames.
    let quiet = h.windows.frames.len();
    advance(Duration::from_secs(1)).await;
    h.poll().unwrap();
    assert!(
        h.animation.partial_at.is_none(),
        "a quiet pill keeps no transcript deadline (drew {})",
        h.windows.frames.len() - quiet
    );
}

#[tokio::test(start_paused = true)]
async fn speaking_window_bounces_bars_then_falls_back_to_listening() {
    // Pill style draws the waveform we are asserting on (Companion uses its
    // own helmet instead).
    let pill_hud = || {
        let mut h = Hud::with_options(
            Display::default(),
            Events::default(),
            HudOptions {
                style: HudStyle::Pill,
                ..Default::default()
            },
            Shared::default(),
        );
        h.present_context(
            Scene {
                revision: 1,
                bounds: SCREEN,
                shapes: vec![],
                pill: PillState::Listening,
            },
            Some(HudContext::default()),
        )
        .unwrap();
        h
    };
    let mut h = pill_hud();
    let cue = |seq, text: &str, at| HudCue {
        generation_id: 0,
        seq,
        at,
        kind: HudCueKind::Partial(text.into()),
    };
    let now = Instant::now();
    h.shared.minimum_generation.store(0, Ordering::Release);
    h.shared
        .feedback
        .lock()
        .unwrap()
        .push(cue(1, "open the calendar", now));
    h.poll().unwrap();
    // Within the 5 s window the bars animate: frames run and the pill changes.
    let before = h.pill.as_ref().unwrap().clone();
    advance(FRAME).await;
    h.poll().unwrap();
    let during = h.pill.as_ref().unwrap().clone();
    assert!(
        before.data() != during.data(),
        "bars should bounce while speaking"
    );
    assert!(h.animation.speaking(Instant::now()));
    // No speech for 5 s: the transcript retires on its own deadline and the
    // pill returns to the Listening presentation.
    advance(SPEAKING_WINDOW).await;
    h.poll().unwrap();
    assert!(!h.animation.speaking(Instant::now()));
    assert!(h.animation.partial.is_empty());
    advance(FRAME).await;
    h.poll().unwrap();
    let quiet = h.pill.as_ref().unwrap().clone();
    let mut reference = pill_hud();
    advance(Duration::from_secs(10)).await;
    h.poll().unwrap();
    reference.poll().unwrap();
    assert_eq!(quiet.data(), reference.pill.as_ref().unwrap().data());
}

#[tokio::test(start_paused = true)]
async fn voice_running_turn_keeps_the_spoken_words_and_bars_until_the_window_ends() {
    let pill_hud = |pill, context: HudContext| {
        let mut h = Hud::with_options(
            Display::default(),
            Events::default(),
            HudOptions {
                style: HudStyle::Pill,
                ..Default::default()
            },
            Shared::default(),
        );
        h.present_context(
            Scene {
                revision: 2,
                bounds: SCREEN,
                shapes: vec![],
                pill,
            },
            Some(context),
        )
        .unwrap();
        h
    };
    let mut h = pill_hud(
        PillState::Listening,
        HudContext {
            generation_id: 1,
            command: Some("open inbox".into()),
            voice: true,
            ..Default::default()
        },
    );
    // The voice turn enters Running through a fresh generation with the spoken
    // command carried in the context. It must seed the transcript so the pill
    // keeps the words and bouncing bars instead of Thinking/Running labels.
    h.present_context(
        Scene {
            revision: 3,
            bounds: SCREEN,
            shapes: vec![],
            pill: PillState::Running,
        },
        Some(HudContext {
            generation_id: 1,
            command: Some("open inbox".into()),
            voice: true,
            ..Default::default()
        }),
    )
    .unwrap();
    assert_eq!(h.animation.partial, "open inbox");
    assert!(h.animation.speaking(Instant::now()));
    // Bars bounce: a frame later the pill pixels change.
    let before = h.pill.as_ref().unwrap().clone();
    advance(FRAME).await;
    h.poll().unwrap();
    assert!(
        before.data() != h.pill.as_ref().unwrap().data(),
        "voice turn bars should bounce"
    );
    // No further speech for 5 s: falls back to the plain Listening look.
    advance(SPEAKING_WINDOW).await;
    h.poll().unwrap();
    assert!(h.animation.partial.is_empty());
    assert!(!h.animation.speaking(Instant::now()));
    let mut reference = pill_hud(PillState::Listening, HudContext::default());
    reference.poll().unwrap();
    advance(FRAME).await;
    h.poll().unwrap();
    reference.poll().unwrap();
    assert_eq!(
        h.pill.as_ref().unwrap().data(),
        reference.pill.as_ref().unwrap().data(),
        "after 5 s without speech the pill is the Listening state"
    );
}

#[test]
fn the_pill_quotes_the_transcript_only_where_it_fits() {
    let mut animation = Animation::default();
    animation.hear("check the inbox".into(), Instant::now());
    // The panel and tray quote the same rule the pill draws by.
    assert_eq!(
        animation.partial.trim(),
        "check the inbox",
        "the quote is the transcript itself"
    );
    animation.expire_partial(Instant::now() + SPEAKING_WINDOW);
    assert!(animation.partial.is_empty());
}

/// Read the pill's current quote the way the panel and tray do.
fn quoted<S: Surfaces>(h: &Hud<S>, state: &PillState) -> Option<String> {
    matches!(
        state,
        PillState::Listening | PillState::Running | PillState::Paused
    )
    .then(|| (!h.animation.partial.trim().is_empty()).then(|| h.animation.partial.clone()))
    .flatten()
}
