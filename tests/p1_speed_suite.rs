//! P1 speed: pacing for follower steps and prefetch during verification.
#[path = "control_support.rs"]
pub mod support;

use futures::future::BoxFuture;
use futures::stream::BoxStream;
use std::sync::{Arc, Mutex};
use support::{Harness, config, envelope};
use workdive::{
    control::*,
    desktop::{
        Capabilities, CaptureRequest, DesktopError, InputEvent, Observation, Primitive, Receipt,
    },
    models::{
        Ctx, ModelBundle, ModelCapabilities, ModelError, NoopDecider, Target, Verdict, Verify,
    },
};

/// Records the pacing of every paced apply.
struct PacingRecorder {
    inner: Arc<Harness>,
    pacings: Mutex<Vec<ActionPacing>>,
}

impl PacingRecorder {
    fn new(inner: Arc<Harness>) -> Self {
        Self {
            inner,
            pacings: Mutex::new(Vec::new()),
        }
    }
}

impl workdive::desktop::DesktopBackend for PacingRecorder {
    fn observe(&self, request: CaptureRequest) -> BoxFuture<'_, Result<Observation, DesktopError>> {
        self.inner.observe(request)
    }

    fn apply(
        &self,
        observation_id: u64,
        primitive: Primitive,
        token: tokio_util::sync::CancellationToken,
    ) -> BoxFuture<'_, Result<Receipt, DesktopError>> {
        self.inner.apply(observation_id, primitive, token)
    }

    fn apply_paced(
        &self,
        observation_id: u64,
        primitive: Primitive,
        pacing: ActionPacing,
        token: tokio_util::sync::CancellationToken,
    ) -> BoxFuture<'_, Result<Receipt, DesktopError>> {
        self.pacings.lock().unwrap().push(pacing);
        self.inner.apply(observation_id, primitive, token)
    }

    fn events(&self) -> BoxStream<'static, Result<InputEvent, DesktopError>> {
        self.inner.events()
    }

    fn release_all_inputs(&self) -> BoxFuture<'_, Result<(), DesktopError>> {
        self.inner.release_all_inputs()
    }

    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }
}

fn query_click(label: &str) -> Update {
    Update::Ready(Action::Click {
        target: Target::Query(label.into()),
        button: workdive::desktop::MouseButton::Left,
        count: 1,
    })
}

async fn brain_click(io: &Harness, control: &ControlHandle, update: Update) -> ResultMsg {
    let env = envelope(&control.status().await.unwrap());
    let command_id = env.command_id.clone();
    io.brains
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .1
        .unbounded_send(workdive::models::BrainEvent::Update {
            envelope: env,
            update,
        })
        .unwrap();
    // Wait for the tool result on the brain input channel.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        if let Some(BrainInput::ToolResult { command_id: id, result }) = io
            .brain_inputs
            .lock()
            .unwrap()
            .iter()
            .find(|input| matches!(input, BrainInput::ToolResult { command_id: existing, .. } if existing == &command_id))
            .cloned()
        {
            assert_eq!(id, command_id);
            return result;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "tool result timed out"
        );
        tokio::task::yield_now().await;
    }
}

use workdive::models::BrainInput;

#[tokio::test]
async fn follower_steps_use_burst_pacing_while_the_first_keeps_configured_pacing() {
    let io = Arc::new(Harness::default());
    let desk = Arc::new(PacingRecorder::new(io.clone()));
    let control = start_control(
        ControlConfig {
            pacing: ActionPacing::Calm,
            burst_pacing: Some(ActionPacing::Fast),
            ..config()
        },
        desk.clone(),
        io.clone(),
        None,
        ModelBundle {
            decider: Arc::new(NoopDecider),
            brain: io.clone(),
            motor: io.clone(),
            speech: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    control.command("go".into()).await.unwrap();
    // Wait for the brain stream to open and consume its prompt.
    tokio::task::yield_now().await;
    let first = brain_click(&io, &control, query_click("Button A")).await;
    assert!(matches!(first, ResultMsg::Verified(_)), "{first:?}");
    let second = brain_click(&io, &control, query_click("Button B")).await;
    assert!(matches!(second, ResultMsg::Verified(_)), "{second:?}");
    let pacings = desk.pacings.lock().unwrap().clone();
    assert!(
        pacings.len() >= 2,
        "expected two paced applies, got {pacings:?}"
    );
    // First action of the instruction is cautious, the second follows the burst
    // setting. The first verified action may take the settle path, both are clicks.
    assert_eq!(pacings[0], ActionPacing::Calm, "{pacings:?}");
    assert_eq!(pacings[1], ActionPacing::Fast, "{pacings:?}");
}

#[tokio::test]
async fn without_burst_pacing_every_step_keeps_the_configured_pacing() {
    let io = Arc::new(Harness::default());
    let desk = Arc::new(PacingRecorder::new(io.clone()));
    let control = start_control(
        ControlConfig {
            pacing: ActionPacing::Calm,
            burst_pacing: None,
            ..config()
        },
        desk.clone(),
        io.clone(),
        None,
        ModelBundle {
            decider: Arc::new(NoopDecider),
            brain: io.clone(),
            motor: io.clone(),
            speech: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    control.command("go".into()).await.unwrap();
    tokio::task::yield_now().await;
    let first = brain_click(&io, &control, query_click("Button A")).await;
    assert!(matches!(first, ResultMsg::Verified(_)), "{first:?}");
    let second = brain_click(&io, &control, query_click("Button B")).await;
    assert!(matches!(second, ResultMsg::Verified(_)), "{second:?}");
    let pacings = desk.pacings.lock().unwrap().clone();
    assert!(
        pacings.iter().all(|p| *p == ActionPacing::Calm),
        "{pacings:?}"
    );
}

/// A verifier that blocks until released, to observe the prefetch overlap.
struct GateVerifier {
    release: Arc<tokio::sync::Notify>,
    started: Arc<tokio::sync::Notify>,
}

impl Verify for GateVerifier {
    fn assess(
        &self,
        _: Ctx,
        _: workdive::models::Check,
    ) -> BoxFuture<'static, Result<Verdict, ModelError>> {
        let release = self.release.clone();
        let started = self.started.clone();
        Box::pin(async move {
            started.notify_one();
            release.notified().await;
            Ok(Verdict::Confirmed {
                reason: "matched".into(),
            })
        })
    }
}

#[tokio::test(start_paused = true)]
async fn queued_click_is_grounded_while_the_current_step_awaits_verification() {
    let io = Arc::new(Harness {
        capabilities: ModelCapabilities {
            visual_verification: true,
            ..Default::default()
        },
        ..Default::default()
    });
    let release = Arc::new(tokio::sync::Notify::new());
    let started = Arc::new(tokio::sync::Notify::new());
    let control = start_control(
        ControlConfig {
            pacing: ActionPacing::Standard,
            ..config()
        },
        io.clone(),
        io.clone(),
        None,
        ModelBundle {
            decider: Arc::new(NoopDecider),
            brain: io.clone(),
            motor: io.clone(),
            speech: io.clone(),
            verify: Arc::new(GateVerifier {
                release: release.clone(),
                started: started.clone(),
            }),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    control.command("go".into()).await.unwrap();
    tokio::task::yield_now().await;
    let env = envelope(&control.status().await.unwrap());
    {
        let brain = io.brains.lock().unwrap().last().unwrap().1.clone();
        // Queue two clicks in the same turn: while the first is being verified
        // the second is already deferred and becomes the prefetch candidate.
        brain
            .unbounded_send(workdive::models::BrainEvent::Update {
                envelope: env.clone(),
                update: query_click("Button A"),
            })
            .unwrap();
        brain
            .unbounded_send(workdive::models::BrainEvent::Update {
                envelope: env,
                update: query_click("Button B"),
            })
            .unwrap();
    }
    // Wait for the gate into the verifier.
    tokio::time::timeout(std::time::Duration::from_secs(1), started.notified())
        .await
        .expect("verification did not start");
    // While the verifier is blocked, the prefetch locate for Button B starts.
    let prefetched = tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            let goals = io.goals.lock().unwrap().clone();
            if goals.iter().any(|goal| {
                matches!(goal, workdive::models::MotorGoal::Locate { query: Target::Query(q) } if q == "Button B")
            }) {
                return true;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or(false);
    assert!(
        prefetched,
        "Button B was not prefetched during verification"
    );
    release.notify_waiters();
    // Both queued clicks must report back to the brain.
    let done = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let count = io
                .brain_inputs
                .lock()
                .unwrap()
                .iter()
                .filter(|i| matches!(i, BrainInput::ToolResult { .. }))
                .count();
            if count >= 2 {
                return count;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await;
    assert_eq!(done.unwrap_or(0), 2, "both queued clicks should complete");
}

/// A motor that simulates the grounding cache: a query is located with a
/// network delay only the first time it is asked for.
struct CachingMotor {
    delay: std::time::Duration,
    seen: Mutex<std::collections::HashSet<String>>,
}

impl workdive::models::Motor for CachingMotor {
    fn run(
        &self,
        _: Ctx,
        goal: workdive::models::MotorGoal,
        mut input: workdive::models::Input<Observation>,
    ) -> workdive::models::Output<workdive::models::MotorEvent> {
        let delay = self.delay;
        let query = match &goal {
            workdive::models::MotorGoal::Locate {
                query: Target::Query(q),
            }
            | workdive::models::MotorGoal::Click {
                query: Target::Query(q),
                ..
            } => q.clone(),
            _ => String::new(),
        };
        let hit = {
            let mut seen = self.seen.lock().unwrap();
            !seen.insert(query)
        };
        use futures::StreamExt;
        futures::stream::once(async move {
            let id = input.next().await.unwrap().observation_id;
            if !hit && !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            use workdive::models::{MotorEvent, MotorStatus};
            futures::stream::iter(vec![
                Ok(MotorEvent::Target {
                    observation_id: id,
                    point: workdive::desktop::NormPoint {
                        x: if id % 2 == 0 { 0.4 } else { 0.35 },
                        y: if id % 2 == 0 { 0.5 } else { 0.55 },
                    },
                    bounds: None,
                }),
                Ok(MotorEvent::Finished {
                    status: MotorStatus::Completed,
                }),
            ])
        })
        .flatten()
        .boxed()
    }
}

/// A verifier that takes a fixed time, like a remote visual call.
struct SlowVerifier(std::time::Duration);

impl Verify for SlowVerifier {
    fn assess(
        &self,
        _: Ctx,
        _: workdive::models::Check,
    ) -> BoxFuture<'static, Result<Verdict, ModelError>> {
        let delay = self.0;
        Box::pin(async move {
            tokio::time::sleep(delay).await;
            Ok(Verdict::Confirmed {
                reason: "matched".into(),
            })
        })
    }
}

async fn time_two_queued_clicks(prefetch: bool) -> std::time::Duration {
    let io = Arc::new(Harness::default());
    let control = start_control(
        ControlConfig {
            pacing: ActionPacing::Standard,
            ..config()
        },
        io.clone(),
        io.clone(),
        None,
        ModelBundle {
            decider: Arc::new(NoopDecider),
            brain: io.clone(),
            motor: Arc::new(CachingMotor {
                // Locate is slower than verification, as measured on the
                // live model (≈3 s vs ≈2.5 s): the prefetch must survive the
                // verdict to be worth anything.
                delay: std::time::Duration::from_millis(400),
                seen: Mutex::new(Default::default()),
            }),
            speech: io.clone(),
            verify: Arc::new(SlowVerifier(std::time::Duration::from_millis(250))),
            capabilities: ModelCapabilities {
                visual_verification: true,
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    control.command("go".into()).await.unwrap();
    tokio::task::yield_now().await;
    let brain = io.brains.lock().unwrap().last().unwrap().1.clone();
    let base_env = workdive::control::Envelope {
        observation_id: None,
        ..envelope(&control.status().await.unwrap())
    };
    let dispatched = |label: &str| {
        let update = query_click(label);
        brain
            .unbounded_send(workdive::models::BrainEvent::Update {
                envelope: base_env.clone(),
                update,
            })
            .unwrap();
    };
    let started = std::time::Instant::now();
    if prefetch {
        // Both clicks are queued up front, so the running step sees the
        // follower at verification time and prefetches its locate.
        dispatched("Button A");
        dispatched("Button B");
        wait_results(&io, 2).await;
    } else {
        // The follower only arrives after the first step's tool result.
        dispatched("Button A");
        wait_results(&io, 1).await;
        dispatched("Button B");
        wait_results(&io, 2).await;
    }
    started.elapsed()
}

async fn wait_results(io: &Harness, count: usize) {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let n = io
                .brain_inputs
                .lock()
                .unwrap()
                .iter()
                .filter(|i| matches!(i, BrainInput::ToolResult { .. }))
                .count();
            if n >= count {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("tool results should arrive");
}

#[tokio::test]
async fn prefetch_hides_the_second_steps_locate_behind_the_first_verification() {
    let cold = time_two_queued_clicks(false).await;
    let prefetched = time_two_queued_clicks(true).await;
    eprintln!("cold={cold:?} prefetched={prefetched:?}");
    assert!(
        prefetched + std::time::Duration::from_millis(100) < cold,
        "expected prefetch to shorten a two-step run: cold={cold:?} prefetched={prefetched:?}"
    );
}

/// One admission decision captures its risk evidence once: a later check in
/// the same decision (here the policy app list followed by the point-click
/// visual context) reuses that frame inside `risk_frame_max_age_ms`, and
/// captures again when the window is zero.
#[tokio::test]
async fn risk_evidence_is_captured_once_per_decision_inside_the_window() {
    async fn captures(age_ms: u64) -> (u64, ResultMsg) {
        let io = Arc::new(Harness::default());
        let mut cfg = config();
        cfg.risk_frame_max_age = std::time::Duration::from_millis(age_ms);
        // Any denied-app list makes the policy step read the foreground app
        // from its own capture before the risk advice runs.
        cfg.policy.denied_apps = vec!["SomeOtherApp".into()];
        let control = io.start_with_config(cfg).await;
        control.command("go".into()).await.unwrap();
        tokio::task::yield_now().await;
        let before = io.captures.load(std::sync::atomic::Ordering::Relaxed);
        let result = brain_click(
            &io,
            &control,
            Update::Ready(Action::Click {
                target: Target::Point(workdive::desktop::NormPoint { x: 0.4, y: 0.6 }),
                button: workdive::desktop::MouseButton::Left,
                count: 1,
            }),
        )
        .await;
        let after = io.captures.load(std::sync::atomic::Ordering::Relaxed);
        (after - before, result)
    }
    let (shared, first) = captures(5_000).await;
    let (separate, second) = captures(0).await;
    assert!(
        matches!(first, ResultMsg::Executed { .. } | ResultMsg::Verified(_)),
        "{first:?}"
    );
    assert!(
        matches!(second, ResultMsg::Executed { .. } | ResultMsg::Verified(_)),
        "{second:?}"
    );
    assert_eq!(
        separate,
        shared + 1,
        "a zero window must capture the risk frame again: shared={shared} separate={separate}"
    );
}

/// With the background sampler on, a visual-verify action's settle wait ends
/// as soon as the picture changes instead of always sleeping the full window.
/// With it off the wait is the original fixed 160 ms.
#[tokio::test]
async fn the_frame_sampler_ends_the_settle_wait_when_the_picture_changes() {
    async fn click_elapsed(frame_stream: bool) -> std::time::Duration {
        use std::sync::atomic::{AtomicBool, Ordering};
        let io = Arc::new(Harness {
            capabilities: ModelCapabilities {
                visual_verification: true,
                ..Default::default()
            },
            ..Default::default()
        });
        let mut cfg = config();
        cfg.frame_stream = frame_stream;
        let control = start_control(
            cfg,
            io.clone(),
            io.clone(),
            None,
            ModelBundle {
                decider: Arc::new(NoopDecider),
                brain: io.clone(),
                motor: io.clone(),
                speech: io.clone(),
                verify: io.clone(),
                capabilities: io.capabilities,
            },
        )
        .await
        .unwrap();
        // Opening a turn puts the session in Running, which is when the
        // sampler starts.
        control.command("go".into()).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        // The screen reacts to the click 30 ms after it lands.
        let reacted = Arc::new(AtomicBool::new(false));
        let io_for_react = io.clone();
        let reacted_flag = reacted.clone();
        let reactor = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            io_for_react.pixel.store(211, Ordering::SeqCst);
            reacted_flag.store(true, Ordering::SeqCst);
        });
        let status = control.status().await.unwrap();
        let started = std::time::Instant::now();
        let result = control
            .submit(
                envelope(&status),
                Update::Ready(Action::Click {
                    target: Target::Point(workdive::desktop::NormPoint { x: 0.5, y: 0.5 }),
                    button: workdive::desktop::MouseButton::Left,
                    count: 1,
                }),
            )
            .await
            .unwrap();
        let elapsed = started.elapsed();
        reactor.await.unwrap();
        assert!(reacted.load(Ordering::SeqCst));
        assert!(
            matches!(result, ResultMsg::Verified(_) | ResultMsg::Executed { .. }),
            "{result:?}"
        );
        control.stop().await.unwrap();
        elapsed
    }
    let with_sampler = click_elapsed(true).await;
    let without = click_elapsed(false).await;
    eprintln!("settle with_sampler={with_sampler:?} without={without:?}");
    assert!(
        without >= std::time::Duration::from_millis(160),
        "the polling path must keep the full settle window: {without:?}"
    );
    assert!(
        with_sampler + std::time::Duration::from_millis(40) < without,
        "the sampler should end the settle wait at the change: with={with_sampler:?} without={without:?}"
    );
}

/// A region that keeps changing on its own (a clock, a ticker) must not stop
/// `wait on screen` from settling: after the same area changes alone twice,
/// further changes confined to it no longer count as a new screen state.
#[tokio::test]
async fn wait_on_screen_settles_across_a_self_changing_region() {
    use std::sync::atomic::Ordering;
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let tick = io.clone();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_tick = stop.clone();
    let ticker = tokio::spawn(async move {
        let mut v = 10u8;
        while !stop_tick.load(Ordering::Relaxed) {
            v = v.wrapping_add(31);
            tick.pixel.store(v, Ordering::Relaxed);
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        }
    });
    let started = std::time::Instant::now();
    let env = envelope(&control.status().await.unwrap());
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(4),
        control.submit(
            env,
            Update::Ready(Action::WaitOn {
                on: workdive::control::WaitOn::Screen,
                max_ms: 30_000,
            }),
        ),
    )
    .await
    .expect("the wait must settle despite the self-changing region")
    .unwrap();
    let elapsed = started.elapsed();
    stop.store(true, Ordering::Relaxed);
    ticker.await.unwrap();
    assert!(matches!(result, ResultMsg::Executed { .. }), "{result:?}");
    assert!(
        elapsed < std::time::Duration::from_secs(3),
        "waited {elapsed:?}: the noise region should not keep the wait open"
    );
}
