//! The post-action settle window: visual verification waits for the screen to
//! change before sampling it, a local predicate does not need to.
#[path = "control_support.rs"]
pub mod support;

use futures::future::BoxFuture;
use std::sync::Arc;
use std::time::Duration;
use support::{Harness, config, envelope};
use workdive::{
    control::*,
    desktop::MouseButton,
    models::{
        Check, Ctx, ModelBundle, ModelCapabilities, ModelError, NoopDecider, Target, Verdict,
        Verify,
    },
};

/// Counts how many times the verifier was asked.
struct CountingVerifier;

impl Verify for CountingVerifier {
    fn assess(&self, _: Ctx, _: Check) -> BoxFuture<'static, Result<Verdict, ModelError>> {
        Box::pin(async {
            Ok(Verdict::Confirmed {
                reason: "matched".into(),
            })
        })
    }
}

async fn submit_click(visual: bool) -> Duration {
    let io = Arc::new(Harness {
        capabilities: ModelCapabilities {
            visual_verification: visual,
            ..Default::default()
        },
        ..Default::default()
    });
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
            verify: Arc::new(CountingVerifier),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    let status = control.status().await.unwrap();
    let started = tokio::time::Instant::now();
    let result = control
        .submit(
            envelope(&status),
            Update::Ready(Action::Click {
                target: Target::Point(workdive::desktop::NormPoint { x: 0.5, y: 0.5 }),
                button: MouseButton::Left,
                count: 1,
            }),
        )
        .await
        .unwrap();
    let elapsed = started.elapsed();
    assert!(
        matches!(result, ResultMsg::Verified(_)),
        "expected a verified result, got {result:?}"
    );
    elapsed
}

#[tokio::test(start_paused = true)]
async fn visual_verification_waits_for_the_screen_to_settle() {
    let visual = submit_click(true).await;
    let local = submit_click(false).await;
    // 160 ms settle only applies when pixels are judged.
    assert!(
        visual >= Duration::from_millis(160),
        "visual verification did not wait: {visual:?}"
    );
    assert!(
        local < Duration::from_millis(160),
        "local predicate should not wait: {local:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn an_unchanged_frame_waits_a_second_settle_window() {
    // The harness frame does not change after the click, so the first
    // post-action frame matches the baseline exactly: one more settle window
    // is granted before verification sees the frame.
    let io = Arc::new(Harness {
        capabilities: ModelCapabilities {
            visual_verification: true,
            ..Default::default()
        },
        ..Default::default()
    });
    // The settle windows are the fixed polling path; pin the background
    // sampler off so a change signal cannot end the wait early.
    let control = start_control(
        ControlConfig {
            pacing: ActionPacing::Standard,
            frame_stream: false,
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
            verify: Arc::new(CountingVerifier),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    let status = control.status().await.unwrap();
    let started = tokio::time::Instant::now();
    let result = control
        .submit(
            envelope(&status),
            Update::Ready(Action::Click {
                target: Target::Point(workdive::desktop::NormPoint { x: 0.5, y: 0.5 }),
                button: MouseButton::Left,
                count: 1,
            }),
        )
        .await
        .unwrap();
    let elapsed = started.elapsed();
    assert!(matches!(result, ResultMsg::Verified(_)), "{result:?}");
    // Two settle windows on an unchanged screen (the single extra wait is the
    // whole point of the adaptive second look).
    assert!(
        elapsed >= Duration::from_millis(320),
        "expected a second settle window on an unchanged frame: {elapsed:?}"
    );
}
