//! Task execution-time measurement for the README.
//!
//! Runs one deterministic task — entering `123+456=` on a calculator and
//! pressing Enter (9 inputs) — through the real control engine, with the
//! per-operation latencies measured on this Mac by `workdive bench` on 0.7.4:
//!
//!   capture             120 ms  (bench capture p50 119.6 ms)
//!   model turn          800 ms  (bench brain_ttft 806.7 ms)
//!   visual verification 2500 ms (bench verify_cloud p50 2519 ms)
//!   input injection     12 ms
//!
//! Three ways to drive the same task:
//!   A. one action per model turn      (no blocks; pre-0.7.2 default)
//!   B. one guarded action_block       (9 clicks on calculator keys; per-step
//!                                      capture, settle and visual verification)
//!   C. one fast action_block          (whole `123+456=` as one text step + Enter;
//!                                      only one frame after the last step)
//!
//! Run with:
//!   cargo test --test task_time_suite -- --nocapture --test-threads=1
#[path = "control_support.rs"]
pub mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures::{future::BoxFuture, stream::BoxStream};
use support::{Harness, config, envelope};
use tokio_util::sync::CancellationToken;
use workdive::{
    config::ReviewPolicy,
    control::*,
    desktop::*,
    models::{
        BrainEvent, BrainInput, Check, Ctx, ModelBundle, NoopDecider, Target, Verdict, Verify,
    },
};

const CAPTURE_MS: u64 = 120;
const MODEL_TURN_MS: u64 = 800;
const VERIFY_MS: u64 = 2_500;
const APPLY_MS: u64 = 12;

/// Adds the measured capture and input-injection latencies to every call.
struct SlowDesktop {
    inner: Arc<Harness>,
    applies: Arc<AtomicU64>,
}

impl DesktopBackend for SlowDesktop {
    fn observe(&self, request: CaptureRequest) -> BoxFuture<'_, Result<Observation, DesktopError>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(CAPTURE_MS)).await;
            let mut obs = inner.observe(request).await?;
            // A calculator display visibly changes after every key: paint a
            // changing band across the frame so progress detection sees it.
            let tick = self.applies.load(Ordering::Relaxed) as u8;
            let frame = Arc::make_mut(&mut obs.frame);
            let (w, h) = frame.dimensions();
            for y in (h / 3)..(2 * h / 3) {
                for x in 0..w {
                    let v = tick
                        .wrapping_mul(37)
                        .wrapping_add((x as u8).wrapping_mul(3));
                    frame.put_pixel(
                        x,
                        y,
                        image::Rgba([v, v.wrapping_add(80), v.wrapping_add(160), 255]),
                    );
                }
            }
            Ok(obs)
        })
    }

    fn apply(
        &self,
        observation_id: u64,
        primitive: Primitive,
        token: CancellationToken,
    ) -> BoxFuture<'_, Result<Receipt, DesktopError>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(APPLY_MS)).await;
            self.applies.fetch_add(1, Ordering::Relaxed);
            inner.apply(observation_id, primitive, token).await
        })
    }

    fn events(&self) -> BoxStream<'static, Result<InputEvent, DesktopError>> {
        DesktopBackend::events(self.inner.as_ref())
    }

    fn release_all_inputs(&self) -> BoxFuture<'_, Result<(), DesktopError>> {
        self.inner.release_all_inputs()
    }

    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }
}

/// Cloud visual verifier with the measured latency, counting its calls.
struct SlowVerifier(Arc<AtomicU64>);

impl Verify for SlowVerifier {
    fn assess(
        &self,
        _: Ctx,
        _: Check,
    ) -> BoxFuture<'static, Result<Verdict, workdive::models::ModelError>> {
        let count = self.0.clone();
        Box::pin(async move {
            count.fetch_add(1, Ordering::Relaxed);
            tokio::time::sleep(Duration::from_millis(VERIFY_MS)).await;
            Ok(Verdict::Confirmed {
                reason: "matched".into(),
            })
        })
    }
}

fn text(value: &str) -> ActionBlockStep {
    ActionBlockStep::TypeText { text: value.into() }
}

fn enter() -> ActionBlockStep {
    ActionBlockStep::PressKey {
        chord: vec!["Enter".into()],
    }
}

/// One point click on a calculator key (guarded: the block has spatial steps).
fn click_key(x: f64, y: f64) -> ActionBlockStep {
    ActionBlockStep::Click {
        target: Target::Point(NormPoint { x, y }),
        button: MouseButton::Left,
        count: 1,
    }
}

struct Measured {
    turns: u32,
    verifies: u64,
}

async fn start(blocks: bool) -> (Arc<Harness>, ControlHandle, Arc<AtomicU64>) {
    let io = Arc::new(Harness::default());
    let applies = Arc::new(AtomicU64::new(0));
    let desk = Arc::new(SlowDesktop {
        inner: io.clone(),
        applies,
    });
    let verifies = Arc::new(AtomicU64::new(0));
    let handle = start_control(
        ControlConfig {
            execution_mode: ExecutionMode::Standard,
            pacing: ActionPacing::Standard,
            action_block_enabled: blocks,
            // Routine Enter confirmation would otherwise stall on a card; the
            // timing is about execution, not human approval.
            review_policy: ReviewPolicy::Reduced,
            ..config()
        },
        desk.clone(),
        io.clone(),
        None,
        ModelBundle {
            decider: Arc::new(NoopDecider),
            brain: io.clone(),
            speech: io.clone(),
            motor: io.clone(),
            verify: Arc::new(SlowVerifier(verifies.clone())),
            capabilities: workdive::models::ModelCapabilities {
                visual_verification: true,
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    (io, handle, verifies)
}

/// Sends each scripted Update as one model turn (paying the think time) and
/// waits for its tool result.
async fn drive(io: &Arc<Harness>, handle: &ControlHandle, turns: &[Update]) -> u32 {
    let (_, brain) = io.brains.lock().unwrap().last().unwrap().clone();
    let mut count = 0;
    for update in turns {
        tokio::time::sleep(Duration::from_millis(MODEL_TURN_MS)).await;
        count += 1;
        let env = envelope(&handle.status().await.unwrap());
        let command_id = env.command_id.clone();
        brain
            .unbounded_send(BrainEvent::Update {
                envelope: env,
                update: update.clone(),
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let done = io.brain_inputs.lock().unwrap().iter().any(|input| {
                matches!(input, BrainInput::ToolResult { command_id: id, .. } if id == &command_id)
            });
            if done {
                break;
            }
            if Instant::now() >= deadline {
                let st = handle.status().await.unwrap();
                panic!(
                    "tool result timed out: state={:?} pause={:?} applied={}",
                    st.state,
                    st.pause_error,
                    io.applied.lock().unwrap().len()
                );
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    count
}

fn block(steps: Vec<ActionBlockStep>) -> Update {
    Update::Block(ActionBlock::new(steps).unwrap())
}

fn expected_applies(turns: &[Update]) -> usize {
    turns
        .iter()
        .map(|u| match u {
            Update::Block(b) => b.steps().len(),
            Update::Ready(Action::Text(_))
            | Update::Ready(Action::Key { .. })
            | Update::Ready(Action::Click { .. }) => 1,
            _ => 0,
        })
        .sum()
}

async fn measure(label: &str, blocks: bool, turns: Vec<Update>) -> Measured {
    let (io, handle, verifies) = start(blocks).await;
    // Opening observation + brain session settle before the clock starts.
    handle.command("计算 123+456".into()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let captures_before = io.captures.load(Ordering::Relaxed);
    let t0 = Instant::now();
    let turns_sent = drive(&io, &handle, &turns).await;
    let elapsed = t0.elapsed();
    let captures = io.captures.load(Ordering::Relaxed) - captures_before;
    let verifies = verifies.load(Ordering::Relaxed);
    let applies = io.applied.lock().unwrap().len();
    assert_eq!(
        applies,
        expected_applies(&turns),
        "{label}: applied {applies}"
    );
    println!(
        "MEASURE {label}: elapsed={:.2}s turns={turns_sent} captures={captures} verifies={verifies} applies={applies}",
        elapsed.as_secs_f64()
    );
    Measured {
        turns: turns_sent,
        verifies,
    }
}

/// Nine individual actions sent one per model turn (the pre-block way).
fn nine_individual_turns() -> Vec<Update> {
    let mut updates: Vec<Update> = ["1", "2", "3", "+", "4", "5", "6", "="]
        .into_iter()
        .map(|c| Update::Ready(Action::Text(c.into())))
        .collect();
    updates.push(Update::Ready(Action::Key {
        chord: vec!["Enter".into()],
    }));
    updates
}

/// Nine point clicks on a 3x3 keypad in one guarded block, ending in Enter.
fn nine_click_block() -> Vec<Update> {
    let coords = [
        (0.25, 0.55),
        (0.50, 0.55),
        (0.75, 0.55), // 1 2 3
        (0.75, 0.65), // +
        (0.25, 0.75),
        (0.50, 0.75),
        (0.75, 0.75), // 4 5 6
        (0.75, 0.85),
        (0.75, 0.95), // = Enter
    ];
    vec![block(
        coords.into_iter().map(|(x, y)| click_key(x, y)).collect(),
    )]
}

/// Whole expression in one text step plus Enter (fast block).
fn whole_string_fast() -> Vec<Update> {
    vec![block(vec![text("123+456="), enter()])]
}

/// Nine separate text/key steps inside one fast block (step count with no captures).
fn nine_key_fast_block() -> Vec<Update> {
    vec![block(
        ["1", "2", "3", "+", "4", "5", "6", "="]
            .into_iter()
            .map(text)
            .chain([enter()])
            .collect(),
    )]
}

#[tokio::test]
async fn task_time_one_action_per_turn() {
    let m = measure(
        "A 逐步: 每次一个动作(9次模型往返)",
        false,
        nine_individual_turns(),
    )
    .await;
    assert_eq!(m.turns, 9);
}

#[tokio::test]
async fn task_time_guarded_click_block() {
    let m = measure(
        "B guarded 块: 9 次点按(每步截图+校验)",
        true,
        nine_click_block(),
    )
    .await;
    assert_eq!(m.turns, 1);
    assert_eq!(m.verifies, 9);
}

#[tokio::test]
async fn task_time_fast_text_block() {
    let m = measure(
        "C fast 块: 整串输入+回车(收尾一帧)",
        true,
        whole_string_fast(),
    )
    .await;
    assert_eq!(m.turns, 1);
    assert_eq!(m.verifies, 0);
}

#[tokio::test]
async fn task_time_fast_key_block() {
    let m = measure(
        "E fast 块: 9 个按键步骤(仍只收尾一帧)",
        true,
        nine_key_fast_block(),
    )
    .await;
    assert_eq!(m.turns, 1);
    assert_eq!(m.verifies, 0);
}
