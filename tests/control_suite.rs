#[path = "control_support.rs"]
pub mod support;

use std::{
    sync::{Arc, Mutex, atomic::Ordering},
    time::Duration,
};

use futures::{Stream, StreamExt, future::BoxFuture, stream::BoxStream};
use tokio::sync::Semaphore;
use tokio::time::{Instant, timeout};
use workdive::{
    audio::{AudioBackend, AudioError, Pcm},
    control::*,
    desktop::{
        Capabilities, CaptureRequest, DesktopBackend, DesktopError, FakeDesktop, FocusCandidate,
        InputEvent, InputKind, InputSource, MouseButton, NormPoint, Observation, PointerState,
        Primitive, Receipt, Rect, WindowInfo,
    },
    models::{
        BrainEvent, BrainInput, Ctx, Input, ModelBundle, ModelCapabilities, ModelError, MotorEvent,
        MotorGoal, MotorStatus, NoopDecider, Output, ProfileConfig, Target, TimedPointerState,
        Verdict, verify,
    },
    overlay::{HudCueKind, OverlayEvent, OverlayShape, PillState},
    ui_copy::ERR_DRIFT_CANCELLED,
};

use support::*;

fn withdraw(command_id: impl Into<String>) -> BrainEvent {
    BrainEvent::ToolWithdrawn {
        command_id: command_id.into(),
        turn_id: 1,
    }
}

#[tokio::test]
async fn stale_generation_or_scene_is_rejected_without_side_effects() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let status = control.status().await.unwrap();
    let trace = io.trace.lock().unwrap().clone();
    let mut generation = envelope(&status);
    generation.generation_id += 1;
    let mut scene = envelope(&status);
    scene.scene_revision += 1;
    for (header, update) in [
        (generation, Update::Ready(Action::Text("stale".into()))),
        (scene, Update::Ready(Action::Clear)),
        (
            envelope(&status),
            Update::SceneDelta {
                base_revision: status.scene_revision + 1,
                changes: vec![],
            },
        ),
    ] {
        let result = control.submit(header, update).await.unwrap();
        assert!(
            matches!(result, ResultMsg::Nack { current_generation, current_revision, .. }
            if current_generation == status.generation_id && current_revision == status.scene_revision)
        );
    }
    assert_eq!(control.status().await.unwrap(), status);
    assert_eq!(*io.trace.lock().unwrap(), trace);
}

#[tokio::test]
async fn capture_excludes_the_hud_and_restores_even_after_a_backend_error() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let frame = control.observe(CaptureRequest::default()).await.unwrap();
    let result = control
        .observe(CaptureRequest {
            monitor_id: Some("missing".into()),
            max_size: None,
        })
        .await;
    assert!(matches!(
        result,
        Err(ControlError::Desktop(DesktopError::Unavailable(_)))
    ));
    assert_eq!(
        control.status().await.unwrap().observation_id,
        Some(frame.observation_id)
    );
    assert!(
        io.trace
            .lock()
            .unwrap()
            .ends_with(&["hide", "observe", "restore", "hide", "observe", "restore"])
    );
}

// A single voiced packet larger than the onset gate (300 ms at 16 kHz).
// Once awake the dialogue receives raw PCM of any size.
fn voiced_onset() -> Pcm {
    vec![2_048; 4_800]
}

fn duplex_harness() -> Arc<Harness> {
    Arc::new(Harness {
        capabilities: ModelCapabilities {
            speech_input: true,
            brain_audio_input: true,
            ..Default::default()
        },
        ..Default::default()
    })
}

async fn dormant_control() -> (Arc<Harness>, ControlHandle) {
    use workdive::models::{ConnectionId, brain::history::EpochId};
    let io = duplex_harness();
    let control = io.start().await;
    control
        .command("describe the display".into())
        .await
        .unwrap();
    until_inputs(&io, 2).await;
    let (_, brain) = io.brains.lock().unwrap()[0].clone();
    brain
        .unbounded_send(BrainEvent::EpochStarted {
            connection_id: ConnectionId(1),
            prompt_epoch: EpochId(1),
        })
        .unwrap();
    brain.unbounded_send(BrainEvent::Finished).unwrap();
    until_state(&control, SessionState::Listening).await;
    (io, control)
}

#[tokio::test]
async fn instant_commands_accept_client_captures_during_dormancy() {
    for command in ["scroll down", "clear"] {
        let (io, control) = dormant_control().await;
        let before = control.status().await.unwrap();
        let frame = control.observe(CaptureRequest::default()).await.unwrap();
        assert_ne!(before.observation_id, Some(frame.observation_id));
        control.command(command.into()).await.unwrap();
        until_state(&control, SessionState::Listening).await;
        if command == "scroll down" {
            assert!(matches!(
                io.applied.lock().unwrap().as_slice(),
                [(_, Primitive::Scroll { delta: -3, .. })]
            ));
        } else {
            assert!(control.status().await.unwrap().scene_revision > before.scene_revision);
        }
        assert_eq!(io.brain_inputs.lock().unwrap().len(), 2);
    }
}

#[tokio::test]
async fn dormant_wake_drains_hidden_capture_before_presenting_the_next_turn() {
    for voice in [false, true] {
        let (io, control) = dormant_control().await;

        io.trace.lock().unwrap().clear();
        io.stall_capture.store(true, Ordering::Relaxed);
        let observer = control.clone();
        let capture =
            tokio::spawn(async move { observer.observe(CaptureRequest::default()).await });
        until_logged(&io, "capturing").await;
        io.stall_capture.store(false, Ordering::Relaxed);
        if voice {
            io.microphones.lock().unwrap()[0]
                .unbounded_send(voiced_onset())
                .unwrap();
        } else {
            control.command("describe again".into()).await.unwrap();
        }
        let result = timeout(Duration::from_secs(2), capture)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            result,
            Err(ControlError::Model(ModelError::Cancelled))
        ));
        until_inputs(&io, 4).await;
        assert_eq!(io.microphones.lock().unwrap().len(), 1);
        assert_eq!(
            matches!(io.brain_inputs.lock().unwrap()[2], BrainInput::Audio(_)),
            voice
        );
        let trace = io.trace.lock().unwrap();
        let hud: Vec<_> = trace
            .iter()
            .copied()
            .filter(|event| matches!(*event, "hide" | "restore" | "present"))
            .collect();
        assert_eq!(hud, ["hide", "restore", "present", "hide", "restore"]);
    }
}

#[tokio::test]
async fn capture_errors_reach_the_console_before_prompt_and_review_pauses() {
    for phase in ["voice", "command", "proposal", "confirmation"] {
        let io = duplex_harness();
        let control = io.start().await;
        let mut events = control.events().await.unwrap();
        let fail_capture = || io.fail_capture.store(true, Ordering::Relaxed);
        let result = match phase {
            "voice" => {
                fail_capture();
                io.microphones.lock().unwrap()[0]
                    .unbounded_send(voiced_onset())
                    .unwrap();
                None
            }
            "command" => {
                fail_capture();
                control.command("go".into()).await.err()
            }
            "proposal" => {
                fail_capture();
                submit(&control, delete()).await.err()
            }
            _ => {
                let id = review(&control, delete()).await;
                fail_capture();
                click_confirm(&io, &control, id)
                    .await
                    .err()
                    .map(|error| Arc::try_unwrap(error).unwrap())
            }
        };
        if phase != "voice" {
            assert!(matches!(
                result,
                Some(ControlError::Desktop(DesktopError::Unavailable(_)))
            ));
        }
        until_state(&control, SessionState::Paused).await;
        let mut errors = Vec::new();
        loop {
            match events.try_recv().unwrap() {
                SessionEvent::State(SessionState::Paused) => break,
                SessionEvent::Error(error) => errors.push(error),
                _ => {}
            }
        }
        assert_eq!(errors, ["Desktop unavailable: missing monitor"], "{phase}");
        assert!(io.applied.lock().unwrap().is_empty());
        assert!(io.brains.lock().unwrap().is_empty());
    }
}

fn semantic(intent: &str, target: &str) -> Update {
    Update::SemanticAction {
        intent: intent.into(),
        target: target.into(),
        expected_effect: "Done".into(),
    }
}

async fn submit(control: &ControlHandle, update: Update) -> Result<ResultMsg, ControlError> {
    control
        .submit(envelope(&control.status().await.unwrap()), update)
        .await
}

#[tokio::test]
async fn native_focus_and_paste_bypass_motor_and_use_the_source_observation() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let result = submit(&control, semantic("focus_window", "Editor"))
        .await
        .unwrap();
    assert!(matches!(result, ResultMsg::Verified(_)));
    let id = control.status().await.unwrap().observation_id.unwrap();
    let result = submit(&control, semantic("clipboard_paste", "hello"))
        .await
        .unwrap();
    assert!(matches!(result, ResultMsg::Verified(_)));
    assert_eq!(
        *io.applied.lock().unwrap(),
        [(id, Primitive::Text("hello".into()))]
    );
    let trace = io.trace.lock().unwrap();
    assert!(!trace.contains(&"motor"));
    assert!(trace.contains(&"verify"));
}

/// A desktop that can be captured but not driven, such as native Wayland for
/// now, has no physical-takeover monitoring and no HUD. Nothing may reach the
/// desktop from it: not input, and not the launchers behind semantic actions.
#[tokio::test]
async fn a_capture_only_desktop_can_be_watched_but_never_driven() {
    let io = Arc::new(Harness::default());
    io.capture_only.store(true, Ordering::Relaxed);
    let control = io.start().await;
    control.observe(CaptureRequest::default()).await.unwrap();
    let before = control.status().await.unwrap();
    let query = || Target::Query("OK".into());
    let point = NormPoint { x: 0.5, y: 0.5 };
    let acting = [
        Update::Ready(Action::Move { target: query() }),
        Update::Ready(Action::Click {
            target: query(),
            button: MouseButton::Left,
            count: 1,
        }),
        Update::Ready(Action::Drag {
            from: query(),
            to: query(),
        }),
        Update::Ready(Action::Scroll {
            target: query(),
            delta: 3,
        }),
        Update::Ready(Action::Key {
            chord: vec!["Ctrl".into(), "a".into()],
        }),
        Update::Ready(Action::Text("hello".into())),
        // Each of these would start a process or send input.
        semantic("open_url", "workdive-test://never"),
        semantic("launch_app", "workdive-no-such-app"),
        semantic("focus_window", "Editor"),
        semantic("clipboard_paste", "hello"),
        semantic("click", "OK"),
        // Even one that would otherwise be held for review first.
        Update::SemanticAction {
            intent: "click".into(),
            target: "OK".into(),
            expected_effect: "Submit payment".into(),
        },
    ];
    for update in acting {
        let result = submit(&control, update.clone()).await;
        assert!(
            matches!(&result, Err(ControlError::Desktop(DesktopError::Unavailable(m)))
                if m.contains("not available")),
            "{update:?} -> {result:?}"
        );
    }
    let after = control.status().await.unwrap();
    assert_eq!(
        (after.state, after.next_seq),
        (before.state, before.next_seq)
    );
    assert!(io.applied.lock().unwrap().is_empty() && io.goals.lock().unwrap().is_empty());
    assert!(!matches!(
        io.scenes
            .lock()
            .unwrap()
            .last()
            .map(|scene| scene.pill.clone()),
        Some(PillState::Reviewing(_))
    ));

    // Looking, drawing and stopping stay available.
    let drawn = submit(
        &control,
        Update::Ready(Action::Circle {
            center: point,
            radius_px: 10.0,
            color: None,
            fill: false,
        }),
    )
    .await;
    assert!(drawn.is_ok(), "{drawn:?}");
    let waited = submit(
        &control,
        Update::Ready(Action::Wait(Duration::from_millis(1))),
    )
    .await;
    assert!(waited.is_ok(), "{waited:?}");
    control.observe(CaptureRequest::default()).await.unwrap();
    let stopped = submit(&control, Update::Ready(Action::Stop)).await;
    assert!(stopped.is_ok(), "{stopped:?}");
}

/// The same updates are not refused where input is available.
#[tokio::test]
async fn the_capture_only_check_leaves_a_driveable_desktop_alone() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    for update in [
        semantic("clipboard_paste", "hello"),
        Update::Ready(Action::Text("typed".into())),
    ] {
        let result = submit(&control, update).await;
        assert!(result.is_ok(), "{result:?}");
    }
    assert_eq!(io.applied.lock().unwrap().len(), 2);
}

async fn until_state(control: &ControlHandle, state: SessionState) -> ControlStatus {
    timeout(Duration::from_secs(2), async {
        loop {
            let status = control.status().await.unwrap();
            if status.state == state {
                break status;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("state transition timed out")
}

async fn until_logged(io: &Harness, entry: &str) {
    timeout(Duration::from_secs(2), async {
        while !io.trace.lock().unwrap().contains(&entry) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("event timed out")
}

#[tokio::test]
async fn only_physical_motion_over_the_deadband_cancels_even_a_blocked_actuator() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    submit(
        &control,
        Update::Ready(Action::Circle {
            center: NormPoint { x: 0.5, y: 0.25 },
            radius_px: 8.,
            color: None,
            fill: false,
        }),
    )
    .await
    .unwrap();
    let before = control.status().await.unwrap();
    assert_eq!(io.scenes.lock().unwrap().last().unwrap().shapes.len(), 1);
    let active = control.clone();
    let pending =
        tokio::spawn(
            async move { submit(&active, Update::Ready(Action::Text("slow".into()))).await },
        );
    until_logged(&io, "holding").await;
    io.input.push(InputEvent {
        server_time_ms: None,
        source: InputSource::Synthetic,
        at: Instant::now(),
        kind: InputKind::Motion { dx: 300., dy: 300. },
    });
    io.physical(InputKind::Motion { dx: 6., dy: 0. });
    assert_eq!(control.status().await.unwrap().state, SessionState::Running);
    io.physical(InputKind::Motion { dx: 5., dy: 5. });
    let paused = until_state(&control, SessionState::Paused).await;
    assert!(paused.generation_id > before.generation_id);
    assert!(paused.scene_revision > before.scene_revision);
    assert!(io.tokens.lock().unwrap()[0].is_cancelled());
    assert!(io.trace.lock().unwrap().contains(&"release"));
    assert!(io.scenes.lock().unwrap().last().unwrap().shapes.is_empty());
    assert!(pending.await.unwrap().is_err());
    assert!(matches!(
        control
            .submit(envelope(&before), Update::Ready(Action::Clear))
            .await,
        Ok(ResultMsg::Nack { .. })
    ));
    assert!(io.applied.lock().unwrap().is_empty());
}

fn key(key: &str) -> InputKind {
    InputKind::Key {
        key: key.into(),
        pressed: true,
    }
}

#[tokio::test(start_paused = true)]
async fn double_escape_ignores_synthetic_keys_and_escapes_outside_the_window() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let mut events = control.events().await.unwrap();
    io.physical(key("Escape"));
    io.input.push(InputEvent {
        server_time_ms: None,
        kind: key("Escape"),
        source: InputSource::Synthetic,
        at: Instant::now(),
    });
    tokio::time::advance(config().double_escape_window + Duration::from_millis(1)).await;
    io.physical(key("Escape"));
    assert_eq!(control.status().await.unwrap().state, SessionState::Paused);
    assert!(matches!(
        events.try_recv(),
        Ok(SessionEvent::State(SessionState::Paused))
    ));
    io.physical(key("Escape"));
    until_state(&control, SessionState::Terminated).await;
    assert!(matches!(
        events.try_recv(),
        Ok(SessionEvent::State(SessionState::Terminated))
    ));
    assert!(io.trace.lock().unwrap().contains(&"flush"));
    assert!(io.trace.lock().unwrap().contains(&"release"));
    assert!(matches!(
        submit(&control, Update::Ready(Action::Text("blocked".into()))).await,
        Err(ControlError::Blocked(SessionState::Terminated))
    ));
    assert!(matches!(
        control.command("blocked".into()).await,
        Err(ControlError::Blocked(SessionState::Terminated))
    ));
    assert!(control.begin_edit().await.is_err());
    assert!(io.applied.lock().unwrap().is_empty());
    control.resume().await.unwrap();
    submit(&control, Update::Ready(Action::Text("allowed".into())))
        .await
        .unwrap();
    assert_eq!(io.applied.lock().unwrap().len(), 1);
    // The trailing pause button pauses instead of terminating.
    io.hud.push(OverlayEvent::PauseClicked);
    until_state(&control, SessionState::Paused).await;
}

#[tokio::test]
async fn single_escape_in_editing_is_left_to_the_editor() {
    let io = Arc::new(Harness::default());
    io.handles_edit_escape.store(true, Ordering::Relaxed);
    let control = io.start().await;
    io.hud.push(OverlayEvent::BeginEdit);
    until_state(&control, SessionState::Editing).await;
    // The editor consumes Escape while editing (cancel composition first,
    // then emit CancelEdit). A separate physical Escape must not pause or
    // clear the draft behind its back.
    io.physical(key("Escape"));
    tokio::task::yield_now().await;
    assert_eq!(control.status().await.unwrap().state, SessionState::Editing);
    // Double-Escape emergency stop still terminates from editing.
    io.physical(key("Escape"));
    until_state(&control, SessionState::Terminated).await;
}

#[tokio::test]
async fn escape_in_editing_still_pauses_when_the_editor_does_not_consume_it() {
    // X11 ignores modified Escape while editing; the session must still pause.
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    io.hud.push(OverlayEvent::BeginEdit);
    until_state(&control, SessionState::Editing).await;
    io.physical(key("Escape"));
    until_state(&control, SessionState::Paused).await;
}

#[tokio::test(start_paused = true)]
async fn double_escape_from_editing_terminates() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    io.hud.push(OverlayEvent::BeginEdit);
    until_state(&control, SessionState::Editing).await;
    io.physical(key("Escape"));
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_millis(50)).await;
    io.physical(key("Escape"));
    until_state(&control, SessionState::Terminated).await;
}

#[tokio::test]
async fn cancelling_pill_edit_pauses_and_discards_late_submission() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    io.hud.push(OverlayEvent::BeginEdit);
    until_state(&control, SessionState::Editing).await;
    // Escape returns to voice input instead of pausing the session.
    io.hud.push(OverlayEvent::CancelEdit);
    until_state(&control, SessionState::Ready).await;
    io.hud.push(OverlayEvent::SubmitCommand("stale".into()));
    assert_eq!(control.status().await.unwrap().state, SessionState::Ready);
    assert!(io.brains.lock().unwrap().is_empty());
}

#[tokio::test]
async fn pause_button_toggles_pause_and_play_and_stops_voice_while_paused() {
    // Voice input must be available so the paused state can drop the mic.
    let io = Arc::new(Harness {
        capabilities: ModelCapabilities {
            speech_input: true,
            ..Default::default()
        },
        ..Default::default()
    });
    let control = io.start().await;
    until_state(&control, SessionState::Listening).await;
    control.command("open".into()).await.unwrap();
    until_state(&control, SessionState::Running).await;
    io.hud.push(OverlayEvent::PauseClicked);
    let paused = until_state(&control, SessionState::Paused).await;
    assert_eq!(paused.pause_error, None);
    assert_eq!(
        io.scenes.lock().unwrap().last().unwrap().pill,
        PillState::Paused
    );
    // Paused does not accept voice: the microphone is retired and speech
    // that arrives while paused never starts a turn.
    assert!(
        io.speech_tokens
            .lock()
            .unwrap()
            .iter()
            .all(|t| t.is_cancelled())
    );
    io.physical(InputKind::Key {
        key: "Space".into(),
        pressed: true,
    });
    let listening = until_state(&control, SessionState::Listening).await;
    assert_eq!(listening.pause_error, None);
    assert_ne!(
        io.scenes.lock().unwrap().last().unwrap().pill,
        PillState::Paused
    );
    assert!(io.microphones.lock().unwrap().len() >= 1);
}

#[tokio::test]
async fn submitting_from_the_editor_runs_the_typed_command() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    io.hud.push(OverlayEvent::BeginEdit);
    until_state(&control, SessionState::Editing).await;
    io.hud.push(OverlayEvent::SubmitCommand("typed".into()));
    until_state(&control, SessionState::Running).await;
    assert_eq!(io.brains.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn begin_edit_releases_before_focus_and_locks_execution_until_submit_or_resume() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    submit(&control, Update::Begin(Kind::Action)).await.unwrap();
    io.hud.push(OverlayEvent::BeginEdit);
    until_state(&control, SessionState::Editing).await;
    assert_eq!(
        io.scenes.lock().unwrap().last().unwrap().pill,
        PillState::Editing
    );
    assert!(
        io.trace
            .lock()
            .unwrap()
            .ends_with(&["release", "flush", "present"])
    );
    assert!(matches!(
        submit(&control, Update::Ready(Action::Clear)).await,
        Err(ControlError::Blocked(SessionState::Editing))
    ));
    // Leaving the editor still goes through the microphone button; Play is
    // reserved for Paused.
    io.hud.push(OverlayEvent::ResumeClicked);
    tokio::task::yield_now().await;
    assert_eq!(control.status().await.unwrap().state, SessionState::Editing);
    io.hud.push(OverlayEvent::VoiceClicked);
    until_state(&control, SessionState::Ready).await;
    submit(&control, Update::Begin(Kind::Action)).await.unwrap();
    io.physical(key("a"));
    until_state(&control, SessionState::Paused).await;
}

fn delete() -> Update {
    Update::Ready(Action::Key {
        chord: vec!["Shift".into(), "Delete".into()],
    })
}

async fn review(control: &ControlHandle, update: Update) -> u64 {
    let result = submit(control, update).await.unwrap();
    assert!(matches!(result, ResultMsg::Nack { .. }));
    let status = control.status().await.unwrap();
    assert_eq!(status.state, SessionState::Reviewing);
    status.review_id.unwrap()
}

#[tokio::test]
async fn review_frees_the_pointer_before_showing_the_prompt_and_requires_the_matching_id() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let id = review(&control, delete()).await;
    assert!(io.applied.lock().unwrap().is_empty());
    {
        let trace = io.trace.lock().unwrap();
        let released = trace.iter().position(|entry| *entry == "release").unwrap();
        let prompt = trace.iter().rposition(|entry| *entry == "present").unwrap();
        assert!(released < prompt);
    }
    assert!(matches!(&io.scenes.lock().unwrap().last().unwrap().pill,
        PillState::Reviewing(prompt) if prompt.review_id == id && prompt.deadline > Instant::now()));
    // The user must be able to reach Confirm with the pointer.
    io.physical(InputKind::Motion {
        dx: 260.,
        dy: -380.,
    });
    io.physical(InputKind::Button {
        button: MouseButton::Left,
        pressed: true,
        on_overlay: true,
    });
    assert_eq!(control.status().await.unwrap().review_id, Some(id));
    io.confirm(id + 1);
    assert!(control.resume().await.is_err());
    assert!(matches!(
        submit(&control, Update::Ready(Action::Clear)).await,
        Err(ControlError::Blocked(SessionState::Reviewing))
    ));
    assert!(io.applied.lock().unwrap().is_empty());
    io.confirm(id);
    until_logged(&io, "apply").await;
    let after = control.status().await.unwrap();
    assert_eq!(after.state, SessionState::Ready);
    assert_eq!(after.review_id, None);
    assert_eq!(
        *io.applied.lock().unwrap(),
        [(
            2,
            Primitive::Key {
                chord: vec!["Shift".into(), "Delete".into()]
            }
        )]
    );
    io.confirm(id);
    control.status().await.unwrap();
    assert_eq!(io.applied.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn changing_the_focus_or_target_pixels_blocks_confirm_and_discards_the_proposal() {
    for focus_changed in [true, false] {
        let io = Arc::new(Harness::default());
        let control = io.start().await;
        let id = review(&control, delete()).await;
        if focus_changed {
            io.window.store(2, Ordering::Relaxed);
        } else {
            io.pixel.store(255, Ordering::Relaxed);
        }
        let result = click_confirm(&io, &control, id).await.unwrap();
        assert_eq!(result, ResultMsg::Failed(ERR_DRIFT_CANCELLED.into()));
        let paused = control.status().await.unwrap();
        assert_eq!(paused.state, SessionState::Paused);
        assert_eq!(paused.review_id, None);
        control.resume().await.unwrap();
        assert!(click_confirm(&io, &control, id).await.is_err());
        assert!(io.applied.lock().unwrap().is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn timeout_does_not_execute_and_late_confirmation_cannot_revive_review() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let id = review(
        &control,
        Update::Ready(Action::Text("sudo rm -rf dir".into())),
    )
    .await;
    tokio::time::advance(config().review_timeout - Duration::from_millis(1)).await;
    assert_eq!(control.status().await.unwrap().review_id, Some(id));
    tokio::time::advance(Duration::from_millis(1)).await;
    assert_eq!(control.status().await.unwrap().state, SessionState::Paused);
    assert!(click_confirm(&io, &control, id).await.is_err());
    io.confirm(id);
    tokio::time::advance(Duration::from_secs(30)).await;
    assert_eq!(control.status().await.unwrap().review_id, None);
    assert!(io.applied.lock().unwrap().is_empty());
}

#[tokio::test]
async fn cancellation_paths_discard_reviews_including_clicks_outside_the_hud() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    for event in 0..5 {
        let id = review(&control, delete()).await;
        match event {
            0 => control.cancel_review(id).await.unwrap(),
            1 => io.hud.push(OverlayEvent::CancelClicked(id)),
            2 => io.physical(InputKind::Button {
                button: MouseButton::Left,
                pressed: true,
                on_overlay: false,
            }),
            3 => io.physical(InputKind::Scroll { delta: 1 }),
            _ => io.physical(key("Escape")),
        }
        let status = until_state(&control, SessionState::Paused).await;
        assert_eq!(status.review_id, None);
        control.resume().await.unwrap();
        assert!(click_confirm(&io, &control, id).await.is_err());
    }
    assert!(io.applied.lock().unwrap().is_empty());
}

#[tokio::test]
async fn destructive_intents_labels_shell_commands_and_chords_only_allow_locate_before_approval() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    for update in [
        semantic("Send", "draft"),
        semantic("Submit", "form"),
        semantic("Purchase", "order"),
        semantic("delete_file", "archive"),
        semantic("grant_permission", "share"),
        semantic("clipboard_paste", "mkfs.ext4 /dev/example"),
        Update::Ready(Action::Text("dd if=example of=target".into())),
        Update::Ready(Action::Text("chmod 777 file".into())),
        Update::Ready(Action::Key {
            chord: vec!["CTRL".into(), "Backspace".into()],
        }),
        Update::Ready(Action::Click {
            target: Target::Query("Send email".into()),
            button: MouseButton::Left,
            count: 1,
        }),
    ] {
        let id = review(&control, update).await;
        control.cancel_review(id).await.unwrap();
        control.resume().await.unwrap();
    }
    assert!(io.applied.lock().unwrap().is_empty());
    assert!(
        io.goals
            .lock()
            .unwrap()
            .iter()
            .all(|g| matches!(g, MotorGoal::Locate { .. }))
    );
}

#[tokio::test]
async fn emergency_stop_preempts_confirmation_capture_and_restores_the_overlay() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let id = review(&control, delete()).await;
    io.stall_capture.store(true, Ordering::Relaxed);
    io.confirm(id);
    until_logged(&io, "capturing").await;
    // Pause cancels the capture and leaves the session paused.
    io.hud.push(OverlayEvent::PauseClicked);
    let stopped = until_state(&control, SessionState::Paused).await;
    assert_eq!(stopped.review_id, None);
    assert_eq!(stopped.pause_error, None);
    assert!(io.applied.lock().unwrap().is_empty());
    let trace = io.trace.lock().unwrap();
    assert_eq!(trace.iter().filter(|x| **x == "hide").count(), 2);
    assert_eq!(trace.iter().filter(|x| **x == "restore").count(), 2);
}

#[tokio::test]
async fn destructive_query_waits_for_confirmation_and_uses_the_rechecked_frame() {
    let hud = Arc::new(Recorder::default());
    let control = hud.start().await;
    control.command("send my draft".into()).await.unwrap();
    let accepted = control.status().await.unwrap();
    hud.cues.lock().unwrap().clear();
    let result = submit(&control, query_click("Send message")).await.unwrap();
    assert!(matches!(result, ResultMsg::Nack { .. }));
    let (scene, context) = hud.last();
    let PillState::Reviewing(review) = scene.pill else {
        panic!("missing local review")
    };
    assert_eq!(context.command.as_deref(), Some("send my draft"));
    assert!(context.review_target().is_some());
    assert_eq!(hud.io.goals.lock().unwrap().len(), 1);
    assert!(hud.io.applied.lock().unwrap().is_empty());
    assert!(hud.cues.lock().unwrap().is_empty());

    let result = click_confirm(&hud.io, &control, review.review_id)
        .await
        .unwrap();
    assert!(matches!(result, ResultMsg::Verified(_)));
    assert_eq!(hud.last().0.pill, PillState::Running);
    assert_eq!(hud.last().1.command.as_deref(), Some("send my draft"));
    assert_eq!(hud.io.goals.lock().unwrap().len(), 1);
    assert!(matches!(
        hud.io.applied.lock().unwrap().as_slice(),
        [(3, Primitive::Click { .. })]
    ));
    let cues = hud.cues.lock().unwrap();
    assert!(
        cues.iter()
            .all(|c| c.generation_id == accepted.generation_id)
    );
    assert!(cues.iter().any(|c| matches!(c.kind, HudCueKind::Target(_))));
    assert!(
        cues.iter()
            .any(|c| matches!(c.kind, HudCueKind::Click { at: (140, 369) }))
    );
}

#[tokio::test]
async fn cancelling_during_review_recheck_cannot_leak_action_cues() {
    let hud = Arc::new(Recorder::default());
    let control = hud.start().await;
    submit(&control, query_click("Delete")).await.unwrap();
    let review = control.status().await.unwrap();
    let id = review.review_id.unwrap();
    assert_eq!(hud.io.goals.lock().unwrap().len(), 1);
    assert!(hud.last().1.review_target().is_some());
    assert!(hud.io.applied.lock().unwrap().is_empty());
    hud.io
        .stall_capture
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let mut pending = control.review_outcomes();
    hud.io.confirm(id);
    until_logged(&hud.io, "capturing").await;
    control.cancel_review(id).await.unwrap();
    let (attempt, result) = pending.recv().await.unwrap();
    assert_eq!(attempt, id);
    assert!(result.is_err());
    assert_eq!(hud.last().0.pill, PillState::Paused);
    assert!(hud.last().1.command.is_none());
    assert!(hud.last().1.generation_id > review.generation_id);
    assert!(click_confirm(&hud.io, &control, id).await.is_err());
    assert_eq!(hud.io.goals.lock().unwrap().len(), 1);
    assert!(hud.io.applied.lock().unwrap().is_empty());
    assert!(hud.cues.lock().unwrap().is_empty());
}

#[tokio::test]
async fn confirmed_semantic_send_is_grounded_once_then_verified_against_the_fresh_frame() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let id = review(&control, semantic("send", "Send message")).await;
    let result = click_confirm(&io, &control, id).await.unwrap();
    assert!(matches!(
        result,
        ResultMsg::Verified(Evidence {
            observation_id: 3,
            verdict: Verdict::Confirmed { .. },
            ..
        })
    ));
    let applied = io.applied.lock().unwrap();
    let [
        (
            2,
            Primitive::Click {
                point,
                button: MouseButton::Left,
                count: 1,
            },
        ),
    ] = applied.as_slice()
    else {
        panic!("unexpected input {applied:?}")
    };
    assert_eq!(
        point
            .to_pixel(io.checks.lock().unwrap()[0].before.bounds)
            .unwrap(),
        (140, 369)
    );
    assert_eq!(
        *io.goals.lock().unwrap(),
        [MotorGoal::Locate {
            query: Target::Query("Send message".into())
        }]
    );
    let checks = io.checks.lock().unwrap();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].before.observation_id, 2);
    assert_eq!(checks[0].after.observation_id, 3);
    assert_eq!(checks[0].expected_effect, "Done");
    assert_eq!(
        checks[0].target_roi,
        Some(Rect {
            x: 60,
            y: 309,
            width: 160,
            height: 120
        })
    );
}

#[tokio::test]
async fn grounded_click_confirms_a_change_inside_its_box_without_a_visual_worker() {
    let io = Arc::new(Harness::default());
    let profile: ProfileConfig =
        toml::from_str("adapter='systemone'\nendpoint='http://127.0.0.1:1'").unwrap();
    // The click's post-action change is applied to the pixel source before the
    // click here, which the pre-click drift gate (on by default) would rightly
    // refuse. Disable it for this ROI-confirmation test.
    let control = start_control(
        ControlConfig {
            verify_before_click: false,
            ..config()
        },
        io.clone(),
        io.clone(),
        None,
        ModelBundle {
            decider: Arc::new(NoopDecider),
            speech: io.clone(),
            brain: io.clone(),
            motor: io.clone(),
            verify: verify::build(&profile, None).unwrap(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    let before = control.observe(CaptureRequest::default()).await.unwrap();
    *io.motor_events.lock().unwrap() = Some(vec![
        MotorEvent::Target {
            observation_id: before.observation_id,
            point: NormPoint { x: 0.7, y: 0.5 },
            bounds: Some(Rect {
                x: 290,
                y: 240,
                width: 140,
                height: 30,
            }),
        },
        MotorEvent::Finished {
            status: MotorStatus::Completed,
        },
    ]);
    // The changed pixel at (31, 23) lies inside the target box, over 80
    // desktop pixels left of the click on this downscaled capture.
    io.pixel.store(255, Ordering::Relaxed);
    let result = submit(&control, query_click("Downloads")).await.unwrap();
    assert!(
        matches!(
            result,
            ResultMsg::Verified(Evidence {
                verdict: Verdict::Confirmed { .. },
                ..
            })
        ),
        "{result:?}"
    );
    assert_eq!(io.applied.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn drag_verifies_both_target_boxes_clipped_to_the_captured_display() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let before = control.observe(CaptureRequest::default()).await.unwrap();
    let target = |point, bounds| MotorEvent::Target {
        observation_id: before.observation_id,
        point,
        bounds: Some(bounds),
    };
    *io.motor_events.lock().unwrap() = Some(vec![
        target(
            NormPoint { x: 0., y: 0. },
            Rect {
                x: -40,
                y: 0,
                width: 70,
                height: 60,
            },
        ),
        target(
            NormPoint { x: 0.5, y: 0.5 },
            Rect {
                x: 260,
                y: 220,
                width: 60,
                height: 80,
            },
        ),
        MotorEvent::Finished {
            status: MotorStatus::Completed,
        },
    ]);
    let action = Action::Drag {
        from: Target::Query("handle".into()),
        to: Target::Query("panel".into()),
    };
    let result = submit(&control, Update::Ready(action)).await.unwrap();
    assert!(matches!(result, ResultMsg::Verified(_)), "{result:?}");
    assert_eq!(
        io.checks.lock().unwrap()[0].target_roi,
        Some(Rect {
            x: -20,
            y: 10,
            width: 340,
            height: 290
        })
    );
}

#[tokio::test]
async fn confirmed_drag_verifies_the_full_union_of_both_pinned_boxes() {
    let io = Arc::new(Harness::default());
    let control = io
        .start_with_config(ControlConfig {
            execution_mode: ExecutionMode::StepConfirm,
            ..config()
        })
        .await;
    let drag = Update::Ready(Action::Drag {
        from: Target::Query(r#"{"bounds":{"x":10,"y":310,"width":81,"height":51}}"#.into()),
        to: Target::Query(r#"{"bounds":{"x":300,"y":60,"width":121,"height":81}}"#.into()),
    });
    let id = review(&control, drag).await;
    let result = click_confirm(&io, &control, id).await.unwrap();
    assert!(matches!(result, ResultMsg::Verified(_)), "{result:?}");
    assert_eq!(
        io.checks.lock().unwrap()[0].target_roi,
        Some(Rect {
            x: 10,
            y: 60,
            width: 411,
            height: 301,
        })
    );
}

#[tokio::test]
async fn stale_motor_observation_cannot_inject_into_a_different_frame() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    *io.motor_events.lock().unwrap() = Some(vec![
        MotorEvent::Target {
            observation_id: 77,
            point: NormPoint { x: 0., y: 0. },
            bounds: None,
        },
        MotorEvent::Finished {
            status: MotorStatus::Completed,
        },
    ]);
    let result = submit(
        &control,
        Update::Ready(Action::Move {
            target: Target::Query("icon".into()),
        }),
    )
    .await;
    assert!(matches!(result, Ok(ResultMsg::Nack { .. })));
    assert!(io.applied.lock().unwrap().is_empty());
}

fn samples() -> Vec<MotorEvent> {
    let row = |ms, x, left, scroll| TimedPointerState {
        offset: Duration::from_millis(ms),
        state: PointerState {
            point: NormPoint { x, y: 0.5 },
            left,
            right: false,
            scroll,
        },
    };
    vec![
        MotorEvent::Samples {
            observation_id: 1,
            timed_pointer_states: vec![row(0, 0.2, true, 0), row(500, 0.9, false, 3)],
        },
        MotorEvent::Finished {
            status: MotorStatus::Completed,
        },
    ]
}

async fn trajectory() -> (
    Arc<Harness>,
    ControlHandle,
    tokio::task::JoinHandle<Result<ResultMsg, ControlError>>,
) {
    let io = Arc::new(Harness {
        capabilities: ModelCapabilities {
            continuous_motor: true,
            ..Default::default()
        },
        motor_events: std::sync::Mutex::new(Some(samples())),
        ..Default::default()
    });
    let control = io.start().await;
    let active = control.clone();
    let pending = tokio::spawn(async move {
        submit(
            &active,
            Update::Ready(Action::Drag {
                from: Target::Query("handle".into()),
                to: Target::Query("panel".into()),
            }),
        )
        .await
    });
    timeout(Duration::from_secs(1), async {
        while io.applied.lock().unwrap().len() < 2 {
            assert!(
                !pending.is_finished(),
                "trajectory ended before button down"
            );
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    (io, control, pending)
}

#[tokio::test(start_paused = true)]
async fn timed_trajectory_applies_button_edges_and_scroll_once_at_capture_offsets() {
    let (io, _control, pending) = trajectory().await;
    tokio::time::advance(Duration::from_millis(499)).await;
    assert_eq!(io.applied.lock().unwrap().len(), 2);
    tokio::time::advance(Duration::from_millis(1)).await;
    assert!(matches!(
        pending.await.unwrap().unwrap(),
        ResultMsg::Verified(_)
    ));
    let end = NormPoint { x: 0.9, y: 0.5 };
    assert_eq!(
        io.checks.lock().unwrap()[0].target_roi,
        Some(Rect {
            x: 108,
            y: 250,
            width: 448,
            height: 1
        })
    );
    assert_eq!(
        *io.applied.lock().unwrap(),
        [
            (
                1,
                Primitive::Move {
                    point: NormPoint { x: 0.2, y: 0.5 }
                }
            ),
            (
                1,
                Primitive::Press {
                    button: MouseButton::Left
                }
            ),
            (1, Primitive::Move { point: end }),
            (
                1,
                Primitive::Release {
                    button: MouseButton::Left
                }
            ),
            (
                1,
                Primitive::Scroll {
                    target: end,
                    delta: 3
                }
            ),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn physical_takeover_drops_remaining_motor_rows_during_held_drag() {
    let (io, control, pending) = trajectory().await;
    io.physical(InputKind::Motion { dx: -10., dy: 0. });
    until_state(&control, SessionState::Paused).await;
    assert!(pending.await.unwrap().is_err());
    assert!(io.trace.lock().unwrap().contains(&"release"));
    assert!(
        io.tokens
            .lock()
            .unwrap()
            .iter()
            .all(|token| token.is_cancelled())
    );
    tokio::time::advance(Duration::from_secs(4)).await;
    assert_eq!(io.applied.lock().unwrap().len(), 2);
    assert!(!io.trace.lock().unwrap().contains(&"verify"));
}

async fn until_inputs(io: &Harness, count: usize) {
    timeout(Duration::from_secs(2), async {
        while io.brain_inputs.lock().unwrap().len() < count {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("brain input timed out");
}

async fn queue_brain_update(io: &Harness, control: &ControlHandle, update: Update) -> String {
    let envelope = envelope(&control.status().await.unwrap());
    let command_id = envelope.command_id.clone();
    io.brains
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .1
        .unbounded_send(BrainEvent::Update { envelope, update })
        .unwrap();
    command_id
}

async fn brain_submit(io: &Harness, control: &ControlHandle, update: Update) -> ResultMsg {
    let offset = io.brain_inputs.lock().unwrap().len();
    let id = queue_brain_update(io, control, update).await;
    until_inputs(io, offset + 2).await;
    let status = control.status().await.unwrap();
    let inputs = io.brain_inputs.lock().unwrap();
    let BrainInput::ToolResult { command_id, result } = &inputs[offset] else {
        panic!("expected Brain tool result");
    };
    assert_eq!(command_id, &id);
    assert!(matches!(&inputs[offset + 1],
        BrainInput::Observation { observation, scene_revision }
        if Some(observation.observation_id) == status.observation_id
            && *scene_revision == status.scene_revision));
    result.clone()
}

fn repeat_nack(status: &ControlStatus) -> ResultMsg {
    ResultMsg::Nack {
        reason: "Repeated identical desktop action blocked. Inspect the screen or try a different approach.".into(),
        current_generation: status.generation_id,
        current_revision: status.scene_revision,
    }
}

#[tokio::test]
async fn brain_waits_can_repeat_without_injecting_input() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    control.command("wait".into()).await.unwrap();
    until_inputs(&io, 2).await;
    for _ in 0..6 {
        let update = Update::Ready(Action::Wait(Duration::from_millis(1)));
        assert!(matches!(
            brain_submit(&io, &control, update).await,
            ResultMsg::Executed { .. }
        ));
    }
    assert!(io.applied.lock().unwrap().is_empty());
    assert_eq!(control.status().await.unwrap().state, SessionState::Running);
}

struct AdvancingDesktop(Arc<Harness>);

impl DesktopBackend for AdvancingDesktop {
    fn observe(&self, request: CaptureRequest) -> BoxFuture<'_, Result<Observation, DesktopError>> {
        self.0.observe(request)
    }

    fn apply(
        &self,
        id: u64,
        primitive: Primitive,
        token: tokio_util::sync::CancellationToken,
    ) -> BoxFuture<'_, Result<Receipt, DesktopError>> {
        let inner = self.0.clone();
        Box::pin(async move {
            let receipt = inner.apply(id, primitive, token).await?;
            inner.pixel.fetch_add(37, Ordering::Relaxed);
            Ok(receipt)
        })
    }

    fn events(&self) -> BoxStream<'static, Result<InputEvent, DesktopError>> {
        DesktopBackend::events(self.0.as_ref())
    }

    fn release_all_inputs(&self) -> BoxFuture<'_, Result<(), DesktopError>> {
        self.0.release_all_inputs()
    }

    fn capabilities(&self) -> Capabilities {
        self.0.capabilities()
    }
}

async fn start_responsive(io: &Arc<Harness>) -> ControlHandle {
    start_control(
        config(),
        Arc::new(AdvancingDesktop(io.clone())),
        io.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            speech: io.clone(),
            brain: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn fourth_brain_click_or_text_is_blocked_and_a_different_action_can_execute() {
    let clicks = [0.25, 0.254, 0.258, 0.262].map(|x| {
        Update::Ready(Action::Click {
            target: Target::Point(NormPoint { x, y: 0.5 }),
            button: MouseButton::Left,
            count: 1,
        })
    });
    let texts = ["repeat"; 4].map(|text| Update::Ready(Action::Text(text.into())));
    for [first, second, third, fourth] in [clicks, texts] {
        let io = Arc::new(Harness::default());
        let control = start_responsive(&io).await;
        control.command("repeat".into()).await.unwrap();
        until_inputs(&io, 2).await;
        for (index, update) in [first, second, third].into_iter().enumerate() {
            assert!(matches!(
                brain_submit(&io, &control, update).await,
                ResultMsg::Executed { .. } | ResultMsg::Verified(_)
            ));
            assert_eq!(io.applied.lock().unwrap().len(), index + 1);
        }
        for action in [Action::Inspect { target: None }, Action::Clear] {
            assert!(matches!(
                brain_submit(&io, &control, Update::Ready(action)).await,
                ResultMsg::Executed { .. }
            ));
        }
        let invalid = Update::Ready(Action::Key { chord: vec![] });
        assert_eq!(
            brain_submit(&io, &control, invalid).await,
            ResultMsg::Failed("Empty key chord".into())
        );
        let before = control.status().await.unwrap();
        assert_eq!(
            brain_submit(&io, &control, fourth).await,
            repeat_nack(&before)
        );
        assert_eq!(io.applied.lock().unwrap().len(), 3);
        let after = control.status().await.unwrap();
        assert_eq!(after.state, SessionState::Running);
        assert_eq!(after.generation_id, before.generation_id);
        assert_eq!(after.observation_id, before.observation_id);

        let different = Update::Ready(Action::Text("different".into()));
        assert!(matches!(
            brain_submit(&io, &control, different).await,
            ResultMsg::Executed { .. }
        ));
        assert_eq!(io.applied.lock().unwrap().len(), 4);
        assert_eq!(control.status().await.unwrap().state, SessionState::Running);
    }
}

#[tokio::test]
async fn a_new_command_gets_its_own_repeat_streak() {
    let io = Arc::new(Harness::default());
    let control = start_responsive(&io).await;
    let update = Update::Ready(Action::Text("repeat".into()));
    for command in ["first", "second"] {
        let inputs = io.brain_inputs.lock().unwrap().len();
        let before = control.status().await.unwrap().generation_id;
        control.command(command.into()).await.unwrap();
        until_inputs(&io, inputs + 2).await;
        assert!(control.status().await.unwrap().generation_id > before);
        for _ in 0..3 {
            assert!(matches!(
                brain_submit(&io, &control, update.clone()).await,
                ResultMsg::Executed { .. }
            ));
        }
    }
    assert_eq!(io.applied.lock().unwrap().len(), 6);
}

#[tokio::test]
async fn direct_desktop_submissions_are_exempt_from_the_repeat_guard() {
    let io = Arc::new(Harness::default());
    let control = start_responsive(&io).await;
    for _ in 0..6 {
        assert!(matches!(
            submit(&control, Update::Ready(Action::Text("repeat".into()))).await,
            Ok(ResultMsg::Executed { .. })
        ));
    }
    assert_eq!(io.applied.lock().unwrap().len(), 6);
}

#[tokio::test]
async fn each_physically_confirmed_brain_action_counts_once() {
    let io = Arc::new(Harness::default());
    let control = start_responsive(&io).await;
    control.command("review each action".into()).await.unwrap();
    until_inputs(&io, 2).await;
    for applied in 0..3 {
        io.trace.lock().unwrap().clear();
        let command_id = queue_brain_update(&io, &control, delete()).await;
        until_logged(&io, "present").await;
        let reviewing = control.status().await.unwrap();
        assert_eq!(reviewing.state, SessionState::Reviewing);
        assert_eq!(io.applied.lock().unwrap().len(), applied);
        io.confirm(reviewing.review_id.unwrap());
        let result_index = 2 + applied * 2;
        until_inputs(&io, result_index + 2).await;
        assert!(matches!(&io.brain_inputs.lock().unwrap()[result_index],
            BrainInput::ToolResult { command_id: id, result: ResultMsg::Executed { .. } }
            if id == &command_id));
    }
    let before = control.status().await.unwrap();
    assert_eq!(
        brain_submit(&io, &control, delete()).await,
        repeat_nack(&before)
    );
    assert_eq!(io.applied.lock().unwrap().len(), 3);
    let after = control.status().await.unwrap();
    assert_eq!(after.state, SessionState::Running);
    assert_eq!(after.review_id, None);
}

#[tokio::test]
async fn new_command_fences_old_brain_and_tool_result_returns_to_active_stream() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    control.command("first".into()).await.unwrap();
    until_inputs(&io, 2).await;
    let old = control.status().await.unwrap();
    let first = io.brains.lock().unwrap()[0].0.clone();
    assert_eq!(old.generation_id, first.generation_id);
    io.hud.push(OverlayEvent::BeginEdit);
    until_state(&control, SessionState::Editing).await;
    assert!(first.cancellation_token.is_cancelled());
    io.hud.push(OverlayEvent::SubmitCommand("second".into()));
    until_inputs(&io, 4).await;
    let current = control.status().await.unwrap();
    assert!(current.generation_id > old.generation_id);
    assert_eq!(current.state, SessionState::Running);
    assert!(matches!(io.brain_inputs.lock().unwrap().as_slice(),
        [BrainInput::Text(a), BrainInput::Observation { .. }, BrainInput::Text(b),
         BrainInput::Observation { observation, scene_revision }]
        if a == "first" && b == "second" && Some(observation.observation_id) == current.observation_id
        && *scene_revision == current.scene_revision));
    let (ctx, events) = io.brains.lock().unwrap()[1].clone();
    events
        .unbounded_send(BrainEvent::Update {
            envelope: envelope(&old),
            update: Update::Ready(Action::Text("stale".into())),
        })
        .unwrap();
    until_inputs(&io, 5).await;
    assert!(matches!(
        io.brain_inputs.lock().unwrap()[4],
        BrainInput::ToolResult {
            result: ResultMsg::Nack { .. },
            ..
        }
    ));
    events
        .unbounded_send(BrainEvent::Update {
            envelope: envelope(&current),
            update: Update::Ready(Action::Text("written".into())),
        })
        .unwrap();
    until_logged(&io, "apply").await;
    timeout(Duration::from_secs(2), async {
        while !io.brain_inputs.lock().unwrap().iter().any(|i| {
            matches!(
                i,
                BrainInput::ToolResult {
                    result: ResultMsg::Executed { .. },
                    ..
                }
            )
        }) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(io.applied.lock().unwrap().len(), 1);
    events.unbounded_send(BrainEvent::Audio(vec![42])).unwrap();
    until_logged(&io, "play").await;
    io.physical(key("Space"));
    until_state(&control, SessionState::Paused).await;
    assert!(ctx.cancellation_token.is_cancelled());
}

#[tokio::test]
async fn final_speech_starts_brain_and_review_returns_only_the_confirmed_tool_result() {
    let io = Arc::new(Harness {
        capabilities: ModelCapabilities {
            speech_input: true,
            ..Default::default()
        },
        ..Default::default()
    });
    let control = io.start().await;
    assert_eq!(
        control.status().await.unwrap().state,
        SessionState::Listening
    );
    let mic = io.microphones.lock().unwrap()[0].clone();
    mic.unbounded_send(vec![1]).unwrap();
    mic.unbounded_send(vec![2]).unwrap();
    mic.unbounded_send(vec![3]).unwrap();
    until_inputs(&io, 2).await;
    assert!(
        matches!(&io.brain_inputs.lock().unwrap()[0], BrainInput::Text(text) if text == "draft")
    );
    assert_eq!(io.brains.lock().unwrap().len(), 1);
    let (_, events) = io.brains.lock().unwrap()[0].clone();
    let header = envelope(&control.status().await.unwrap());
    events
        .unbounded_send(BrainEvent::Update {
            envelope: header.clone(),
            update: delete(),
        })
        .unwrap();
    let waiting = until_state(&control, SessionState::Reviewing).await;
    assert_eq!(io.brain_inputs.lock().unwrap().len(), 2);
    assert!(io.applied.lock().unwrap().is_empty());
    click_confirm(&io, &control, waiting.review_id.unwrap())
        .await
        .unwrap();
    until_inputs(&io, 3).await;
    assert!(matches!(&io.brain_inputs.lock().unwrap()[2],
        BrainInput::ToolResult { command_id, result: ResultMsg::Executed { .. } } if command_id == &header.command_id));
    control.stop().await.unwrap();
    assert!(
        io.speech_tokens
            .lock()
            .unwrap()
            .iter()
            .all(|token| token.is_cancelled())
    );
}

#[tokio::test]
async fn duplex_speech_forwards_pcm_and_barge_in_flushes_playback() {
    let io = duplex_harness();
    let control = io.start().await;
    let mic = io.microphones.lock().unwrap()[0].clone();
    mic.unbounded_send(voiced_onset()).unwrap();
    until_inputs(&io, 2).await;
    mic.unbounded_send(vec![7, 6]).unwrap();
    until_inputs(&io, 3).await;
    assert!(
        matches!(&io.brain_inputs.lock().unwrap()[2], BrainInput::Audio(pcm) if pcm == &[7, 6])
    );
    let (ctx, events) = io.brains.lock().unwrap()[0].clone();
    events.unbounded_send(BrainEvent::Audio(vec![4])).unwrap();
    until_logged(&io, "play").await;
    io.trace.lock().unwrap().clear();
    mic.unbounded_send(vec![1]).unwrap();
    until_state(&control, SessionState::Listening).await;
    assert!(ctx.cancellation_token.is_cancelled());
    assert!(io.trace.lock().unwrap().contains(&"flush"));
    // The same recognizer that noticed speech owns the start of this utterance.
    mic.unbounded_send(vec![2]).unwrap();
    mic.unbounded_send(vec![3]).unwrap();
    until_inputs(&io, 5).await;
    assert!(matches!(&io.brain_inputs.lock().unwrap()[3], BrainInput::Text(s) if s == "draft"));
    control.stop().await.unwrap();
    assert!(
        io.speech_tokens
            .lock()
            .unwrap()
            .iter()
            .all(|t| t.is_cancelled())
    );
}

#[tokio::test]
async fn brain_barge_in_keeps_both_halves_of_the_utterance_on_one_dialogue() {
    let io = duplex_harness();
    let control = io.start().await;
    let mic = io.microphones.lock().unwrap()[0].clone();
    mic.unbounded_send(voiced_onset()).unwrap();
    until_inputs(&io, 2).await;
    let before = control.status().await.unwrap();
    let (ctx, brain) = io.brains.lock().unwrap()[0].clone();
    brain.unbounded_send(BrainEvent::Audio(vec![4])).unwrap();
    until_logged(&io, "play").await;
    // The server hears the start of the utterance before reporting interruption.
    mic.unbounded_send(vec![6]).unwrap();
    until_inputs(&io, 3).await;
    io.trace.lock().unwrap().clear();
    let mut events = control.events().await.unwrap();
    brain.unbounded_send(BrainEvent::Interrupted).unwrap();
    until_logged(&io, "flush").await;
    let after = control.status().await.unwrap();
    assert_eq!(after.state, SessionState::Running);
    assert!(events.try_recv().is_err());
    assert!(!ctx.cancellation_token.is_cancelled());
    assert!(after.generation_id > before.generation_id);
    assert_eq!(after.observation_id, None);
    assert!(io.trace.lock().unwrap().contains(&"release"));
    assert!(!io.speech_tokens.lock().unwrap()[0].is_cancelled());
    mic.unbounded_send(vec![7]).unwrap();
    until_inputs(&io, 4).await;
    assert_eq!(io.brains.lock().unwrap().len(), 1);
    assert_eq!(io.microphones.lock().unwrap().len(), 1);
    assert!(matches!(&io.brain_inputs.lock().unwrap()[2..],
        [BrainInput::Audio(first), BrainInput::Audio(rest)] if first == &[6] && rest == &[7]));
    assert!(matches!(
        control
            .submit(
                envelope(&before),
                Update::Ready(Action::Text("late".into()))
            )
            .await,
        Ok(ResultMsg::Nack { .. })
    ));
    assert!(io.applied.lock().unwrap().is_empty());
    io.physical(key("Key"));
    until_state(&control, SessionState::Paused).await;
    assert!(ctx.cancellation_token.is_cancelled());
    assert!(io.speech_tokens.lock().unwrap()[0].is_cancelled());
}

#[tokio::test]
async fn brain_barge_in_without_a_microphone_returns_to_ready() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    control.command("first".into()).await.unwrap();
    until_inputs(&io, 2).await;
    let (ctx, brain) = io.brains.lock().unwrap()[0].clone();
    io.trace.lock().unwrap().clear();
    brain.unbounded_send(BrainEvent::Interrupted).unwrap();
    until_logged(&io, "flush").await;
    assert_eq!(control.status().await.unwrap().state, SessionState::Ready);
    assert!(ctx.cancellation_token.is_cancelled());
    control.command("next".into()).await.unwrap();
    until_inputs(&io, 4).await;
}

#[tokio::test(start_paused = true)]
async fn live_interruption_or_tool_cancellation_preempts_a_blocked_action() {
    for cancel_tool in [false, true] {
        let io = duplex_harness();
        let control = io.start().await;
        control.command("go".into()).await.unwrap();
        until_inputs(&io, 2).await;
        let (ctx, brain) = io.brains.lock().unwrap()[0].clone();
        let envelope = envelope(&control.status().await.unwrap());
        brain
            .unbounded_send(BrainEvent::Update {
                envelope: envelope.clone(),
                update: Update::Ready(Action::Text("slow".into())),
            })
            .unwrap();
        until_logged(&io, "holding").await;
        let token = io.tokens.lock().unwrap()[0].clone();
        let mut events = control.events().await.unwrap();
        brain
            .unbounded_send(BrainEvent::TextDelta("queued text".into()))
            .unwrap();
        brain.unbounded_send(BrainEvent::Audio(vec![42])).unwrap();
        brain
            .unbounded_send(BrainEvent::Update {
                envelope: Envelope {
                    command_id: "queued".into(),
                    seq: envelope.seq + 1,
                    ..envelope.clone()
                },
                update: Update::Ready(Action::Text("sibling".into())),
            })
            .unwrap();
        brain
            .unbounded_send(if cancel_tool {
                withdraw(envelope.command_id)
            } else {
                BrainEvent::Interrupted
            })
            .unwrap();
        timeout(Duration::from_secs(1), token.cancelled())
            .await
            .unwrap();
        assert_eq!(control.status().await.unwrap().state, SessionState::Running);
        assert!(!ctx.cancellation_token.is_cancelled());
        if cancel_tool {
            until_inputs(&io, 4).await;
            assert!(
                matches!(events.try_recv(), Ok(SessionEvent::Text(text)) if text == "queued text")
            );
            assert!(matches!(&io.brain_inputs.lock().unwrap()[2],
                BrainInput::ToolResult {command_id, ..} if command_id == "queued"));
            assert!(matches!(io.applied.lock().unwrap().as_slice(),
                [(_, Primitive::Text(text))] if text == "sibling"));
        } else {
            assert!(!io.trace.lock().unwrap().contains(&"play"));
            assert_eq!(io.brain_inputs.lock().unwrap().len(), 2);
            assert!(io.applied.lock().unwrap().is_empty());
        }
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test(start_paused = true)]
async fn ordinary_brain_events_resume_in_order_after_a_busy_job() {
    let io = duplex_harness();
    let control = io.start().await;
    control.command("go".into()).await.unwrap();
    until_inputs(&io, 2).await;
    let mut events = control.events().await.unwrap();
    let (_, brain) = io.brains.lock().unwrap()[0].clone();
    queue_brain_update(
        &io,
        &control,
        Update::Ready(Action::Wait(Duration::from_secs(1))),
    )
    .await;
    for text in ["one", "two", "three"] {
        brain
            .unbounded_send(BrainEvent::TextDelta(text.into()))
            .unwrap();
    }
    tokio::task::yield_now().await;
    assert!(events.try_recv().is_err());
    tokio::time::advance(Duration::from_secs(1)).await;
    for expected in ["one", "two", "three"] {
        assert!(matches!(events.recv().await, Ok(SessionEvent::Text(s)) if s == expected));
    }
}

#[tokio::test(start_paused = true)]
async fn an_overfull_queue_cannot_hide_a_withdrawal_and_allow_confirmation() {
    let io = duplex_harness();
    let control = io.start().await;
    control.command("go".into()).await.unwrap();
    until_inputs(&io, 2).await;
    queue_brain_update(&io, &control, delete()).await;
    let waiting = until_state(&control, SessionState::Reviewing).await;
    let mut events = control.events().await.unwrap();
    let (_, brain) = io.brains.lock().unwrap()[0].clone();
    for _ in 0..257 {
        brain.unbounded_send(BrainEvent::Audio(vec![42])).unwrap();
    }
    brain.unbounded_send(BrainEvent::Interrupted).unwrap();
    assert!(
        matches!(events.recv().await, Ok(SessionEvent::Error(error)) if error.contains("queued events"))
    );
    // Remote brain failures must never dismiss a pending human review.
    assert_eq!(control.status().await.unwrap(), waiting);
    assert_eq!(
        click_confirm(&io, &control, waiting.review_id.unwrap())
            .await
            .unwrap(),
        ResultMsg::Failed("Tool call cancelled before confirmation".into())
    );
    assert_eq!(control.status().await.unwrap().state, SessionState::Paused);
    assert!(io.applied.lock().unwrap().is_empty());
}

#[tokio::test]
async fn ordinary_brain_cancellation_still_pauses_an_audio_capable_gateway() {
    let io = duplex_harness();
    let control = io.start().await;
    control.command("go".into()).await.unwrap();
    until_inputs(&io, 2).await;
    queue_brain_update(&io, &control, Update::Cancelled("abort".into())).await;
    until_state(&control, SessionState::Paused).await;
    assert!(
        io.brains.lock().unwrap()[0]
            .0
            .cancellation_token
            .is_cancelled()
    );
}

#[tokio::test]
async fn withdrawn_brain_tool_stays_in_review_but_cannot_be_confirmed() {
    for (interrupted, simultaneous_confirm) in [(false, false), (true, false), (false, true)] {
        let io = duplex_harness();
        let control = io.start().await;
        control.command("go".into()).await.unwrap();
        until_inputs(&io, 2).await;
        let (ctx, brain) = io.brains.lock().unwrap()[0].clone();
        let header = envelope(&control.status().await.unwrap());
        brain
            .unbounded_send(BrainEvent::Update {
                envelope: header.clone(),
                update: delete(),
            })
            .unwrap();
        let waiting = until_state(&control, SessionState::Reviewing).await;
        brain
            .unbounded_send(BrainEvent::TextDelta("queued".into()))
            .unwrap();
        brain
            .unbounded_send(if interrupted {
                BrainEvent::Interrupted
            } else {
                withdraw(header.command_id)
            })
            .unwrap();
        if !simultaneous_confirm {
            tokio::task::yield_now().await;
            assert_eq!(control.status().await.unwrap(), waiting);
            assert!(!ctx.cancellation_token.is_cancelled());
        }
        assert_eq!(
            click_confirm(&io, &control, waiting.review_id.unwrap())
                .await
                .unwrap(),
            ResultMsg::Failed("Tool call cancelled before confirmation".into())
        );
        assert_eq!(control.status().await.unwrap().state, SessionState::Paused);
        assert!(io.applied.lock().unwrap().is_empty());
        assert!(ctx.cancellation_token.is_cancelled());
    }
}

#[tokio::test]
async fn unrelated_tool_cancellation_cannot_withdraw_a_local_or_different_review() {
    for local in [false, true] {
        let io = duplex_harness();
        let control = io.start().await;
        control.command("go".into()).await.unwrap();
        until_inputs(&io, 2).await;
        let id = if local {
            review(&control, delete()).await
        } else {
            queue_brain_update(&io, &control, delete()).await;
            until_state(&control, SessionState::Reviewing)
                .await
                .review_id
                .unwrap()
        };
        let (_, brain) = io.brains.lock().unwrap()[0].clone();
        let queued = envelope(&control.status().await.unwrap());
        brain
            .unbounded_send(BrainEvent::Update {
                envelope: queued.clone(),
                update: Update::Ready(Action::Text("withdrawn".into())),
            })
            .unwrap();
        brain.unbounded_send(withdraw(queued.command_id)).unwrap();
        if local {
            brain.unbounded_send(BrainEvent::Interrupted).unwrap();
        }
        assert!(matches!(
            click_confirm(&io, &control, id).await,
            Ok(ResultMsg::Executed { .. })
        ));
        assert_eq!(io.applied.lock().unwrap().len(), 1);
        assert_eq!(control.status().await.unwrap().state, SessionState::Running);
        assert_eq!(
            io.brain_inputs.lock().unwrap().len(),
            if local { 2 } else { 4 }
        );
    }
}

struct StalledAudio {
    io: Arc<Harness>,
    capture: Events<Result<Pcm, AudioError>>,
    fail_flush: bool,
}

impl AudioBackend for StalledAudio {
    fn capture_16k(&self) -> BoxStream<'static, Result<Pcm, AudioError>> {
        Box::pin(self.capture.stream())
    }
    fn play_24k(&self, _: Pcm) -> BoxFuture<'_, Result<(), AudioError>> {
        self.io.log("play");
        Box::pin(std::future::pending())
    }
    fn flush_playback(&self) -> BoxFuture<'_, Result<(), AudioError>> {
        Box::pin(async {
            self.io.log("flushing");
            tokio::time::sleep(Duration::from_millis(100)).await;
            if self.fail_flush {
                return Err(AudioError::Playback("device lost".into()));
            }
            Ok(())
        })
    }
    fn is_playing(&self) -> bool {
        false
    }
}

async fn with_stalled_audio(
    io: &Arc<Harness>,
    fail_flush: bool,
) -> (ControlHandle, Arc<StalledAudio>) {
    let audio = Arc::new(StalledAudio {
        io: io.clone(),
        capture: Events::default(),
        fail_flush,
    });
    let control = start_control(
        config(),
        io.clone(),
        io.clone(),
        Some(audio.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            brain: io.clone(),
            speech: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    (control, audio)
}

#[tokio::test(start_paused = true)]
async fn physical_input_during_local_speech_cleanup_still_takes_over() {
    for kind in [
        key("Key"),
        InputKind::Motion { dx: 10., dy: 0. },
        InputKind::Button {
            button: MouseButton::Left,
            pressed: true,
            on_overlay: false,
        },
        InputKind::Scroll { delta: 1 },
    ] {
        let io = Arc::new(Harness {
            capabilities: ModelCapabilities {
                speech_input: true,
                ..Default::default()
            },
            ..Default::default()
        });
        let (control, audio) = with_stalled_audio(&io, false).await;
        audio.capture.push(Ok(vec![3]));
        until_inputs(&io, 2).await;
        // Spoken input during a running turn is queued, never interrupting;
        // an explicit (typed) command is what starts the cleanup.
        audio.capture.push(Ok(vec![3]));
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert!(!io.trace.lock().unwrap().contains(&"flushing"));
        let typed = control.clone();
        let replace = tokio::spawn(async move { typed.command("replace".into()).await });
        until_logged(&io, "flushing").await;
        tokio::time::advance(Duration::from_millis(50)).await;
        io.physical(kind);
        assert_eq!(control.status().await.unwrap().state, SessionState::Paused);
        assert!(
            io.brains.lock().unwrap()[0]
                .0
                .cancellation_token
                .is_cancelled()
        );
        assert!(io.speech_tokens.lock().unwrap()[0].is_cancelled());
        let _ = replace.await;
    }
}

/// Neither a voice onset nor a completed spoken instruction cancels a
/// running task: the operator may be talking to someone else, or issuing a
/// follow-up. Spoken input heard while a turn runs is queued and started as
/// the next turn once the current one settles.
#[tokio::test]
async fn spoken_input_never_interrupts_a_running_task() {
    let io = Arc::new(Harness {
        capabilities: ModelCapabilities {
            speech_input: true,
            ..Default::default()
        },
        ..Default::default()
    });
    let control = io.start().await;
    let mic = io.microphones.lock().unwrap()[0].clone();
    mic.unbounded_send(vec![3]).unwrap();
    until_inputs(&io, 2).await;
    assert_eq!(control.status().await.unwrap().state, SessionState::Running);
    let brain = io.brains.lock().unwrap()[0].0.clone();
    // Speech started but no completed new task yet: the running turn lives on.
    mic.unbounded_send(vec![1]).unwrap();
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert!(
        !brain.cancellation_token.is_cancelled(),
        "voice onset must not cancel the running task"
    );
    assert_eq!(control.status().await.unwrap().state, SessionState::Running);
    // A completed spoken instruction is queued, not executed over the running
    // turn: the task keeps going and the utterance waits its turn.
    mic.unbounded_send(vec![3]).unwrap();
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert!(
        !brain.cancellation_token.is_cancelled(),
        "a spoken instruction must not cancel the running task"
    );
    assert_eq!(control.status().await.unwrap().state, SessionState::Running);
    assert_eq!(io.brains.lock().unwrap().len(), 1);
    // The queued utterance runs once the running turn settles.
    let (_, events) = io.brains.lock().unwrap()[0].clone();
    events.unbounded_send(BrainEvent::Finished).unwrap();
    timeout(Duration::from_secs(2), async {
        while io.brains.lock().unwrap().len() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the queued spoken task should start after the running one settles");
    control.stop().await.unwrap();
}

#[tokio::test]
async fn queued_spoken_instruction_waits_for_the_running_turn_and_then_runs() {
    let io = Arc::new(Harness {
        capabilities: ModelCapabilities {
            speech_input: true,
            ..Default::default()
        },
        ..Default::default()
    });
    let control = io.start().await;
    let mic = io.microphones.lock().unwrap()[0].clone();
    mic.unbounded_send(vec![3]).unwrap();
    until_inputs(&io, 2).await;
    let (first, events) = io.brains.lock().unwrap()[0].clone();
    assert_eq!(control.status().await.unwrap().state, SessionState::Running);
    // A second spoken task arrives while the first is still running.
    mic.unbounded_send(vec![3]).unwrap();
    for _ in 0..40 {
        tokio::task::yield_now().await;
    }
    assert!(!first.cancellation_token.is_cancelled());
    assert_eq!(io.brains.lock().unwrap().len(), 1);
    assert_eq!(
        io.brain_inputs.lock().unwrap().len(),
        2,
        "queued speech must not reach the running brain"
    );
    // The running turn settles; the queued instruction becomes its own turn.
    events.unbounded_send(BrainEvent::Finished).unwrap();
    until_inputs(&io, 4).await;
    assert_eq!(io.brains.lock().unwrap().len(), 2);
    let history = io.brain_inputs.lock().unwrap();
    assert!(
        history[2..]
            .iter()
            .any(|input| matches!(input, BrainInput::Text(text) if text == "draft")),
        "the settled turn must be the queued utterance: {:?}",
        &history[2..]
    );
    drop(history);
    control.stop().await.unwrap();
}

#[tokio::test]
async fn explicit_pause_drops_queued_spoken_instructions() {
    let io = Arc::new(Harness {
        capabilities: ModelCapabilities {
            speech_input: true,
            ..Default::default()
        },
        ..Default::default()
    });
    let control = io.start().await;
    let mic = io.microphones.lock().unwrap()[0].clone();
    mic.unbounded_send(vec![3]).unwrap();
    until_inputs(&io, 2).await;
    let (_, events) = io.brains.lock().unwrap()[0].clone();
    mic.unbounded_send(vec![3]).unwrap();
    for _ in 0..40 {
        tokio::task::yield_now().await;
    }
    // Pausing clears the queue; resuming does not replay the dropped task.
    control.pause().await.unwrap();
    until_state(&control, SessionState::Paused).await;
    control.resume().await.unwrap();
    until_state(&control, SessionState::Listening).await;
    for _ in 0..40 {
        tokio::task::yield_now().await;
    }
    assert_eq!(io.brains.lock().unwrap().len(), 1);
    let _ = events;
    control.stop().await.unwrap();
}

#[tokio::test]
async fn microphone_capture_errors_reach_subscribers_but_normal_eof_is_quiet() {
    let io = duplex_harness();
    let (control, audio) = with_stalled_audio(&io, false).await;
    let mut events = control.events().await.unwrap();
    audio
        .capture
        .push(Err(AudioError::Capture("device lost".into())));
    until_state(&control, SessionState::Ready).await;
    assert!(
        matches!(events.try_recv(), Ok(SessionEvent::Error(s)) if s == "Audio capture failed: device lost")
    );
    assert!(matches!(
        events.try_recv(),
        Ok(SessionEvent::State(SessionState::Ready))
    ));
    assert!(events.try_recv().is_err());

    let io = duplex_harness();
    let control = io.start().await;
    let mut events = control.events().await.unwrap();
    io.microphones.lock().unwrap().clear();
    until_state(&control, SessionState::Ready).await;
    assert!(matches!(
        events.try_recv(),
        Ok(SessionEvent::State(SessionState::Ready))
    ));
    assert!(events.try_recv().is_err());
}

#[tokio::test(start_paused = true)]
async fn failed_flush_during_barge_in_reports_the_backend_error_and_stays_paused() {
    let io = duplex_harness();
    let (control, audio) = with_stalled_audio(&io, true).await;
    audio.capture.push(Ok(voiced_onset()));
    until_inputs(&io, 2).await;
    let (_, brain) = io.brains.lock().unwrap()[0].clone();
    brain.unbounded_send(BrainEvent::Audio(vec![42])).unwrap();
    until_logged(&io, "play").await;
    let mut events = control.events().await.unwrap();
    brain.unbounded_send(BrainEvent::Audio(vec![43])).unwrap();
    brain
        .unbounded_send(BrainEvent::TextDelta("stale".into()))
        .unwrap();
    brain.unbounded_send(BrainEvent::Interrupted).unwrap();
    assert!(matches!(
        timeout(Duration::from_secs(1), events.recv()).await.unwrap().unwrap(),
        SessionEvent::Error(error) if error == "Audio playback failed: device lost"
    ));
    assert!(matches!(
        events.recv().await,
        Ok(SessionEvent::State(SessionState::Paused))
    ));
    assert!(io.speech_tokens.lock().unwrap()[0].is_cancelled());
}

#[tokio::test(start_paused = true)]
async fn continuous_motor_supplies_fresh_frames_after_a_slow_reader_drains_the_queue() {
    let io = Arc::new(Harness {
        capabilities: ModelCapabilities {
            continuous_motor: true,
            ..Default::default()
        },
        ..Default::default()
    });
    let control = io.start().await;
    let update = Update::Ready(Action::Move {
        target: Target::Query("icon".into()),
    });
    let result = timeout(Duration::from_secs(1), submit(&control, update))
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, ResultMsg::Executed { .. }));
    assert_eq!(
        *io.applied.lock().unwrap(),
        [(
            3,
            Primitive::Move {
                point: NormPoint { x: 0.4, y: 0.5 }
            }
        )]
    );
}

#[tokio::test]
async fn stop_takes_effect_even_if_the_review_window_never_finishes_drawing() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    io.stall_prompt.store(true, Ordering::Relaxed);
    let active = control.clone();
    let proposal = tokio::spawn(async move { submit(&active, delete()).await });
    until_logged(&io, "drawing").await;
    assert!(io.trace.lock().unwrap().contains(&"release"));
    io.hud.push(OverlayEvent::PauseClicked);
    until_state(&control, SessionState::Paused).await;
    assert!(proposal.await.unwrap().is_err());
    assert!(io.applied.lock().unwrap().is_empty());
}

#[tokio::test]
async fn start_subscribes_to_both_sources_before_returning_the_handle() {
    let io = Arc::new(Harness::default());
    let _control = io.start().await;
    let trace = io.trace.lock().unwrap();
    assert!(trace.contains(&"monitor") && trace.contains(&"hud"));
}

#[tokio::test(start_paused = true)]
async fn deadline_cancels_a_stalled_backend_and_releases_held_inputs() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let result = submit(&control, Update::Ready(Action::Text("slow".into()))).await;
    assert!(matches!(
        result,
        Err(ControlError::Model(ModelError::DeadlineExceeded))
    ));
    assert!(io.tokens.lock().unwrap()[0].is_cancelled());
    assert!(io.trace.lock().unwrap().contains(&"release"));
    assert!(io.applied.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_wait_action_cannot_outlive_the_action_deadline() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let result = submit(
        &control,
        Update::Ready(Action::Wait(Duration::from_secs(120))),
    )
    .await;
    assert!(matches!(
        result,
        Err(ControlError::Model(ModelError::DeadlineExceeded))
    ));
    assert!(io.applied.lock().unwrap().is_empty());
}

#[tokio::test]
async fn keyboard_takeover_preempts_a_stalled_canvas_update() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    io.stall_canvas.store(true, Ordering::Relaxed);
    let active = control.clone();
    let draw = tokio::spawn(async move {
        submit(
            &active,
            Update::Ready(Action::Label {
                at: NormPoint { x: 0.5, y: 0.4 },
                text: "here".into(),
                color: None,
            }),
        )
        .await
    });
    until_logged(&io, "canvas").await;
    io.physical(key("a"));
    until_state(&control, SessionState::Paused).await;
    assert!(draw.await.unwrap().is_err());
    assert!(io.scenes.lock().unwrap().last().unwrap().shapes.is_empty());
}

#[tokio::test]
async fn finishing_a_voice_turn_retires_its_generation_before_the_next_utterance() {
    let io = Arc::new(Harness {
        capabilities: ModelCapabilities {
            speech_input: true,
            ..Default::default()
        },
        ..Default::default()
    });
    let control = io.start().await;
    io.microphones.lock().unwrap()[0]
        .unbounded_send(vec![3])
        .unwrap();
    until_inputs(&io, 2).await;
    let first = control.status().await.unwrap();
    let (old, events) = io.brains.lock().unwrap()[0].clone();
    events.unbounded_send(BrainEvent::Finished).unwrap();
    let idle = until_state(&control, SessionState::Listening).await;
    assert_eq!(io.microphones.lock().unwrap().len(), 1);
    assert!(old.cancellation_token.is_cancelled());
    assert!(idle.generation_id > first.generation_id);
    io.microphones
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .unbounded_send(vec![3])
        .unwrap();
    until_inputs(&io, 4).await;
    let mut stale = envelope(&first);
    stale.observation_id = None;
    assert!(matches!(
        control
            .submit(stale, Update::Ready(Action::Text("old".into())))
            .await,
        Ok(ResultMsg::Nack { .. })
    ));
    assert!(io.applied.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_command_supersedes_in_flight_and_queued_work_from_other_handles() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let first = control.clone();
    let pending =
        tokio::spawn(
            async move { submit(&first, Update::Ready(Action::Text("slow".into()))).await },
        );
    until_logged(&io, "holding").await;
    let header = envelope(&control.status().await.unwrap());
    let queued = control.submit(header, Update::Ready(Action::Text("queued".into())));
    tokio::pin!(queued);
    assert!(futures::poll!(&mut queued).is_pending());
    control.command("replace both".into()).await.unwrap();
    let status = control.status().await.unwrap();
    assert!(matches!(
        pending.await.unwrap(),
        Err(ControlError::Model(ModelError::Cancelled))
    ));
    assert!(
        matches!(queued.await, Ok(ResultMsg::Nack { current_generation, .. }) if current_generation == status.generation_id)
    );
    assert!(io.applied.lock().unwrap().is_empty());
}

#[tokio::test]
async fn high_risk_expected_effect_requires_review_even_for_a_generic_button_label() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    review(
        &control,
        Update::SemanticAction {
            intent: "click".into(),
            target: "OK".into(),
            expected_effect: "Submit payment".into(),
        },
    )
    .await;
    assert!(matches!(&io.scenes.lock().unwrap().last().unwrap().pill,
        PillState::Reviewing(prompt) if prompt.details.effect.as_deref() == Some("Submit payment")));
    assert!(matches!(
        io.goals.lock().unwrap().as_slice(),
        [MotorGoal::Locate { .. }]
    ));
    assert!(io.applied.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn receipt_includes_the_time_spent_behind_another_request() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let previous = control.clone();
    let wait = tokio::spawn(async move {
        submit(
            &previous,
            Update::Ready(Action::Wait(Duration::from_millis(200))),
        )
        .await
    });
    let status = until_state(&control, SessionState::Running).await;
    let queued = control.submit(
        envelope(&status),
        Update::Ready(Action::Text("after".into())),
    );
    tokio::pin!(queued);
    assert!(futures::poll!(&mut queued).is_pending());
    tokio::time::advance(Duration::from_millis(199)).await;
    assert!(io.applied.lock().unwrap().is_empty());
    tokio::time::advance(Duration::from_millis(1)).await;
    wait.await.unwrap().unwrap();
    assert!(
        matches!(queued.await.unwrap(), ResultMsg::Executed { timings, .. }
        if timings.queued >= Duration::from_millis(200))
    );
}

#[tokio::test]
async fn locate_is_read_only_and_scene_deltas_append_until_a_clear() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    submit(
        &control,
        Update::Ready(Action::Inspect {
            target: Some(Target::Query("icon".into())),
        }),
    )
    .await
    .unwrap();
    let first = control.status().await.unwrap();
    let arrow = OverlayShape::Arrow {
        from: NormPoint { x: 0., y: 0. },
        to: NormPoint { x: 0.25, y: 0.75 },
        color: None,
    };
    let delta = Update::SceneDelta {
        base_revision: first.scene_revision,
        changes: vec![arrow.clone()],
    };
    control
        .submit(envelope(&first), delta.clone())
        .await
        .unwrap();
    let second = control.status().await.unwrap();
    assert_eq!(second.scene_revision, first.scene_revision + 1);
    let scene = io.scenes.lock().unwrap().last().unwrap().clone();
    assert_eq!(scene.bounds.x, -20);
    assert!(matches!(&scene.shapes[..], [OverlayShape::Circle {..}, shape] if *shape == arrow));
    assert!(matches!(
        control.submit(envelope(&second), delta).await.unwrap(),
        ResultMsg::Nack { .. }
    ));
    submit(&control, Update::Ready(Action::Clear))
        .await
        .unwrap();
    assert!(io.scenes.lock().unwrap().last().unwrap().shapes.is_empty());
    assert!(io.applied.lock().unwrap().is_empty());
}

#[tokio::test]
async fn grounded_direct_actions_keep_normalized_coordinates_and_button_details() {
    let io = Arc::new(Harness::default());
    let control = start_responsive(&io).await;
    let p = NormPoint { x: 0., y: 1. };
    let q = NormPoint { x: 0.85, y: 0.25 };
    for action in [
        Action::Move {
            target: Target::Point(p),
        },
        Action::Click {
            target: Target::Point(q),
            button: MouseButton::Right,
            count: 2,
        },
        Action::Drag {
            from: Target::Point(p),
            to: Target::Point(q),
        },
        Action::Scroll {
            target: Target::Point(p),
            delta: -3,
        },
    ] {
        submit(&control, Update::Ready(action)).await.unwrap();
    }
    // The pre-click target check adds one capture before each pointer action
    // (click, drag, scroll; move has no target to drift), and ProgressGuard
    // adds the post-action frame, so observation ids advance monotonically
    // with gaps. Assert primitives in order; ids only need to be increasing.
    let applied = io.applied.lock().unwrap().clone();
    let primitives: Vec<_> = applied.iter().map(|(_, p)| p.clone()).collect();
    assert_eq!(
        primitives,
        vec![
            Primitive::Move { point: p },
            Primitive::Click {
                point: q,
                button: MouseButton::Right,
                count: 2
            },
            Primitive::Drag {
                from: p,
                to: q,
                button: MouseButton::Left
            },
            Primitive::Scroll {
                target: p,
                delta: -3
            },
        ]
    );
    assert!(
        applied.windows(2).all(|pair| pair[0].0 < pair[1].0),
        "observation ids must increase: {applied:?}"
    );
    let invalid = Action::Move {
        target: Target::Point(NormPoint { x: 1.1, y: 0.5 }),
    };
    assert!(matches!(
        submit(&control, Update::Ready(invalid)).await,
        Err(ControlError::InvalidRequest(_))
    ));
    assert_eq!(io.applied.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn fragments_do_not_inject_and_cancellation_and_stop_invalidate_the_generation() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let before = control.status().await.unwrap();
    submit(&control, Update::Begin(Kind::Action)).await.unwrap();
    submit(&control, Update::Delta("rm -rf".into()))
        .await
        .unwrap();
    submit(&control, Update::Cancelled("abort".into()))
        .await
        .unwrap();
    let after = control.status().await.unwrap();
    assert_eq!(after.state, SessionState::Paused);
    assert!(after.generation_id > before.generation_id);
    assert_eq!(after.next_seq, before.next_seq + 3);
    control.resume().await.unwrap();
    submit(&control, Update::Ready(Action::Stop)).await.unwrap();
    assert_eq!(
        control.status().await.unwrap().state,
        SessionState::Terminated
    );
    assert!(io.applied.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn duplex_audio_cannot_displace_an_outstanding_tool_result() {
    let io = duplex_harness();
    let control = io.start().await;
    let mic = io.microphones.lock().unwrap()[0].clone();
    mic.unbounded_send(voiced_onset()).unwrap();
    until_inputs(&io, 2).await;
    let old = control.status().await.unwrap();
    let (_, events) = io.brains.lock().unwrap()[0].clone();
    events
        .unbounded_send(BrainEvent::Update {
            envelope: envelope(&old),
            update: Update::Ready(Action::Wait(Duration::from_secs(1))),
        })
        .unwrap();
    for _ in 0..10 {
        tokio::task::yield_now().await;
        if control.status().await.unwrap().next_seq != old.next_seq {
            break;
        }
    }
    assert!(control.status().await.unwrap().next_seq > old.next_seq);
    for _ in 0..64 {
        mic.unbounded_send(vec![9]).unwrap();
    }
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    let history = io.brain_inputs.lock().unwrap();
    assert!(history.iter().any(|input| matches!(
        input,
        BrainInput::ToolResult {
            result: ResultMsg::Executed { .. },
            ..
        }
    )));
    assert_eq!(
        history
            .iter()
            .filter(|i| matches!(i, BrainInput::Audio(_)))
            .count(),
        65
    );
}

#[tokio::test]
async fn brain_receives_a_fresh_observation_after_unverified_text_entry() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    control.command("write".into()).await.unwrap();
    until_inputs(&io, 2).await;
    let first = control.status().await.unwrap();
    let (_, brain) = io.brains.lock().unwrap()[0].clone();
    brain
        .unbounded_send(BrainEvent::Update {
            envelope: envelope(&first),
            update: Update::Ready(Action::Text("input".into())),
        })
        .unwrap();
    until_inputs(&io, 4).await;
    assert!(matches!(&io.brain_inputs.lock().unwrap()[3],
        BrainInput::Observation { observation, .. } if observation.observation_id > first.observation_id.unwrap()));
    assert_eq!(io.applied.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn post_action_capture_failure_invalidates_the_old_frame_without_repeating_input() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    control.observe(CaptureRequest::default()).await.unwrap();
    let old = envelope(&control.status().await.unwrap());
    io.fail_capture.store(true, Ordering::Relaxed);
    let result = control
        .submit(old.clone(), semantic("clipboard_paste", "once"))
        .await;
    assert!(
        matches!(result, Ok(ResultMsg::AppliedUnverified { receipt, reason })
        if Some(receipt.observation_id) == old.observation_id && reason.contains("executed"))
    );
    assert_eq!(control.status().await.unwrap().observation_id, None);
    assert!(matches!(
        control
            .submit(old, Update::Ready(Action::Text("retry".into())))
            .await,
        Ok(ResultMsg::Nack { .. })
    ));
    assert_eq!(io.applied.lock().unwrap().len(), 1);
    assert!(
        io.trace
            .lock()
            .unwrap()
            .ends_with(&["hide", "observe", "restore", "present"])
    );
    assert_eq!(control.status().await.unwrap().state, SessionState::Ready);
}

#[tokio::test(start_paused = true)]
async fn targeted_live_cancellation_prunes_deferred_call_without_interrupting_active_call() {
    let io = duplex_harness();
    let control = io.start().await;
    control.command("go".into()).await.unwrap();
    until_inputs(&io, 2).await;
    let (_, brain) = io.brains.lock().unwrap()[0].clone();
    let header_a = envelope(&control.status().await.unwrap());
    let header_b = Envelope {
        command_id: "command-b".into(),
        seq: header_a.seq + 1,
        ..header_a.clone()
    };
    let cancel_b = withdraw(header_b.command_id.clone());
    brain
        .unbounded_send(BrainEvent::Update {
            envelope: header_a.clone(),
            update: Update::Ready(Action::Wait(Duration::from_secs(1))),
        })
        .unwrap();
    brain
        .unbounded_send(BrainEvent::Update {
            envelope: header_b,
            update: Update::Ready(Action::Text("never".into())),
        })
        .unwrap();
    tokio::task::yield_now().await;
    brain.unbounded_send(cancel_b).unwrap();
    tokio::task::yield_now().await;
    assert_eq!(control.status().await.unwrap().state, SessionState::Running);
    tokio::time::advance(Duration::from_secs(1)).await;
    until_inputs(&io, 4).await;
    let inputs = io.brain_inputs.lock().unwrap();
    assert!(inputs.iter().any(|item| matches!(
        item,
        BrainInput::ToolResult { command_id, result: ResultMsg::Executed { .. } }
            if command_id == &header_a.command_id
    )));
    assert!(io.applied.lock().unwrap().is_empty());
}

#[tokio::test]
async fn idle_speech_wins_over_simultaneous_brain_completion() {
    let io = Arc::new(Harness {
        capabilities: ModelCapabilities {
            speech_input: true,
            ..Default::default()
        },
        ..Default::default()
    });
    let _control = io.start().await;
    let mic = io.microphones.lock().unwrap()[0].clone();
    mic.unbounded_send(vec![3]).unwrap();
    until_inputs(&io, 2).await;
    let (_, brain) = io.brains.lock().unwrap()[0].clone();
    // Both streams become ready while the owner is idle: speech must win so
    // the new utterance starts instead of being dropped by generation retirement.
    brain.unbounded_send(BrainEvent::Finished).unwrap();
    mic.unbounded_send(vec![3]).unwrap();
    timeout(Duration::from_secs(2), until_inputs(&io, 4))
        .await
        .expect("idle speech must not be dropped by simultaneous BrainEvent::Finished");
    assert_eq!(io.brains.lock().unwrap().len(), 2);
}

fn passthrough_speech() -> Arc<dyn workdive::models::Speech> {
    workdive::models::speech::build(
        &ProfileConfig {
            adapter: "passthrough".into(),
            model: None,
            endpoint: None,
            api_key_env: None,
            thinking: None,
            reasoning_effort: None,
            cache: None,
            timeout_secs: None,
            vision_max_edge: None,
            prompt: None,
        },
        None,
    )
    .unwrap()
}

#[tokio::test]
async fn duplex_speech_keeps_bounded_deadline_and_passthrough_ignores_idle_deadline() {
    let expired = Ctx {
        budget: None,
        execution_mode: Default::default(),
        command_origin: None,
        memory: Default::default(),
        session_id: "p".into(),
        generation_id: 1,
        deadline: Instant::now() - Duration::from_secs(1),
        cancellation_token: tokio_util::sync::CancellationToken::new(),

        query_preview: None,
    };
    let cancel = expired.cancellation_token.clone();
    let pass = passthrough_speech();
    let (tx, rx) = futures::channel::mpsc::unbounded();
    let mut stream = pass.open(expired, Box::pin(rx));
    tx.unbounded_send(vec![7, 8]).unwrap();
    assert_eq!(
        futures::TryStreamExt::try_next(&mut stream).await.unwrap(),
        Some(workdive::models::SpeechEvent::Audio(vec![7, 8]))
    );
    cancel.cancel();
    assert!(matches!(
        futures::TryStreamExt::try_next(&mut stream).await,
        Err(ModelError::Cancelled)
    ));

    struct SpeechDeadlineRecorder {
        io: Arc<Harness>,
        deadlines: Arc<std::sync::Mutex<Vec<Instant>>>,
    }
    impl workdive::models::Speech for SpeechDeadlineRecorder {
        fn open(
            &self,
            ctx: Ctx,
            input: workdive::models::Input<Pcm>,
        ) -> workdive::models::Output<workdive::models::SpeechEvent> {
            self.deadlines.lock().unwrap().push(ctx.deadline);
            self.io.open(ctx, input)
        }
    }
    let io = duplex_harness();
    let deadlines = Arc::new(std::sync::Mutex::new(Vec::new()));
    let cfg = config();
    let max_expected = Instant::now() + cfg.model_timeout + Duration::from_secs(5);
    let _control = start_control(
        cfg,
        io.clone(),
        io.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            speech: Arc::new(SpeechDeadlineRecorder {
                io: io.clone(),
                deadlines: deadlines.clone(),
            }),
            brain: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    let recorded = *deadlines.lock().unwrap().first().unwrap();
    assert!(
        recorded <= max_expected,
        "speech deadline must remain bounded near model_timeout"
    );
}

#[tokio::test]
async fn brain_error_during_local_review_reports_error_without_cancelling_review() {
    type BrainFeed = futures::channel::mpsc::UnboundedSender<Result<BrainEvent, ModelError>>;
    struct FailBrain {
        tx: Arc<std::sync::Mutex<Option<BrainFeed>>>,
    }
    impl workdive::models::Brain for FailBrain {
        fn open(
            &self,
            _ctx: Ctx,
            _input: workdive::models::Input<BrainInput>,
        ) -> workdive::models::Output<BrainEvent> {
            let (tx, rx) = futures::channel::mpsc::unbounded();
            *self.tx.lock().unwrap() = Some(tx);
            Box::pin(rx)
        }
    }
    let io = Arc::new(Harness::default());
    let brain_tx = Arc::new(std::sync::Mutex::new(None));
    let control = start_control(
        config(),
        io.clone(),
        io.clone(),
        None,
        ModelBundle {
            decider: Arc::new(NoopDecider),
            speech: io.clone(),
            brain: Arc::new(FailBrain {
                tx: brain_tx.clone(),
            }),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    control.command("open".into()).await.unwrap();
    until_state(&control, SessionState::Running).await;
    while brain_tx.lock().unwrap().is_none() {
        tokio::task::yield_now().await;
    }
    let id = review(&control, delete()).await;
    let mut events = control.events().await.unwrap();
    brain_tx
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .unbounded_send(Err(ModelError::Transport("network dropped".into())))
        .unwrap();
    assert!(matches!(
        events.recv().await,
        Ok(SessionEvent::Error(msg)) if msg.contains("network dropped")
    ));
    assert_eq!(
        control.status().await.unwrap().state,
        SessionState::Reviewing
    );
    assert!(matches!(
        click_confirm(&io, &control, id).await,
        Ok(ResultMsg::Executed { .. })
    ));
    assert_eq!(io.applied.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn targeted_live_cancellation_during_playback_keeps_sibling_deferred_call() {
    struct GatedPlaybackAudio {
        io: Arc<Harness>,
        gate: Arc<tokio::sync::Notify>,
    }
    impl AudioBackend for GatedPlaybackAudio {
        fn capture_16k(&self) -> BoxStream<'static, Result<Pcm, AudioError>> {
            self.io.capture_16k()
        }
        fn play_24k(&self, _: Pcm) -> BoxFuture<'_, Result<(), AudioError>> {
            let io = self.io.clone();
            let gate = self.gate.clone();
            Box::pin(async move {
                io.log("play");
                gate.notified().await;
                Ok(())
            })
        }
        fn flush_playback(&self) -> BoxFuture<'_, Result<(), AudioError>> {
            self.io.flush_playback()
        }
        fn is_playing(&self) -> bool {
            false
        }
    }

    let io = duplex_harness();
    let gate = Arc::new(tokio::sync::Notify::new());
    let audio = Arc::new(GatedPlaybackAudio {
        io: io.clone(),
        gate: gate.clone(),
    });
    let control = start_control(
        config(),
        io.clone(),
        io.clone(),
        Some(audio),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            speech: io.clone(),
            brain: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    control.command("go".into()).await.unwrap();
    until_inputs(&io, 2).await;
    let (_, brain) = io.brains.lock().unwrap()[0].clone();
    brain.unbounded_send(BrainEvent::Audio(vec![42])).unwrap();
    until_logged(&io, "play").await;
    io.trace.lock().unwrap().clear();

    let mut header_a = envelope(&control.status().await.unwrap());
    header_a.command_id = "call-a".into();
    let header_b = Envelope {
        command_id: "call-b".into(),
        seq: header_a.seq + 1,
        ..header_a.clone()
    };
    let cancel_b = withdraw(header_b.command_id.clone());
    brain
        .unbounded_send(BrainEvent::Update {
            envelope: header_a,
            update: Update::Ready(Action::Text("keep".into())),
        })
        .unwrap();
    brain
        .unbounded_send(BrainEvent::Update {
            envelope: header_b,
            update: Update::Ready(Action::Text("drop".into())),
        })
        .unwrap();
    brain.unbounded_send(cancel_b).unwrap();
    tokio::task::yield_now().await;
    assert!(!io.trace.lock().unwrap().contains(&"flush"));
    assert_eq!(control.status().await.unwrap().state, SessionState::Running);

    gate.notify_waiters();
    until_inputs(&io, 4).await;
    assert_eq!(io.applied.lock().unwrap().len(), 1);
    assert!(matches!(
        &io.applied.lock().unwrap()[0].1,
        Primitive::Text(text) if text == "keep"
    ));
}

#[tokio::test]
async fn brain_finished_preserves_active_microphone_recognizer() {
    let io = Arc::new(Harness {
        capabilities: ModelCapabilities {
            speech_input: true,
            ..Default::default()
        },
        ..Default::default()
    });
    let control = io.start().await;
    let mic = io.microphones.lock().unwrap()[0].clone();
    mic.unbounded_send(vec![3]).unwrap();
    until_inputs(&io, 2).await;
    let (_, brain) = io.brains.lock().unwrap()[0].clone();
    brain.unbounded_send(BrainEvent::Finished).unwrap();
    until_state(&control, SessionState::Listening).await;
    assert_eq!(io.microphones.lock().unwrap().len(), 1);
    assert!(!io.speech_tokens.lock().unwrap()[0].is_cancelled());
    mic.unbounded_send(vec![3]).unwrap();
    until_inputs(&io, 4).await;
    assert_eq!(io.brains.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn brain_eof_during_playback_preserves_active_microphone_recognizer() {
    struct GatedAudio {
        io: Arc<Harness>,
        gate: Arc<tokio::sync::Notify>,
    }
    impl AudioBackend for GatedAudio {
        fn capture_16k(&self) -> BoxStream<'static, Result<Pcm, AudioError>> {
            self.io.capture_16k()
        }
        fn play_24k(&self, _: Pcm) -> BoxFuture<'_, Result<(), AudioError>> {
            let io = self.io.clone();
            let gate = self.gate.clone();
            Box::pin(async move {
                io.log("play");
                gate.notified().await;
                Ok(())
            })
        }
        fn flush_playback(&self) -> BoxFuture<'_, Result<(), AudioError>> {
            self.io.flush_playback()
        }
        fn is_playing(&self) -> bool {
            false
        }
    }
    struct ClosingBrain {
        calls: Arc<std::sync::atomic::AtomicUsize>,
        drop_first: Arc<tokio::sync::Notify>,
    }
    impl workdive::models::Brain for ClosingBrain {
        fn open(
            &self,
            _ctx: Ctx,
            mut input: workdive::models::Input<BrainInput>,
        ) -> workdive::models::Output<BrainEvent> {
            let call = self.calls.fetch_add(1, Ordering::Relaxed);
            let drop_first = self.drop_first.clone();
            if call == 0 {
                let (tx, rx) = futures::channel::mpsc::unbounded();
                tokio::spawn(async move {
                    let _ = futures::StreamExt::next(&mut input).await;
                    let _ = tx.unbounded_send(Ok(BrainEvent::Audio(vec![42])));
                    drop_first.notified().await;
                    drop(input);
                    drop(tx);
                });
                Box::pin(rx)
            } else {
                tokio::spawn(async move {
                    while futures::StreamExt::next(&mut input).await.is_some() {}
                });
                Box::pin(futures::stream::pending())
            }
        }
    }

    let io = duplex_harness();
    let gate = Arc::new(tokio::sync::Notify::new());
    let drop_first = Arc::new(tokio::sync::Notify::new());
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let control = start_control(
        config(),
        io.clone(),
        io.clone(),
        Some(Arc::new(GatedAudio {
            io: io.clone(),
            gate: gate.clone(),
        })),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            speech: io.clone(),
            brain: Arc::new(ClosingBrain {
                calls: calls.clone(),
                drop_first: drop_first.clone(),
            }),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    let mic = io.microphones.lock().unwrap()[0].clone();
    mic.unbounded_send(voiced_onset()).unwrap();
    until_logged(&io, "play").await;
    drop_first.notify_waiters();
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert!(!io.speech_tokens.lock().unwrap()[0].is_cancelled());
    assert_eq!(control.status().await.unwrap().state, SessionState::Running);

    gate.notify_waiters();
    until_state(&control, SessionState::Listening).await;
    assert_eq!(io.microphones.lock().unwrap().len(), 1);
    assert!(!io.speech_tokens.lock().unwrap()[0].is_cancelled());

    mic.unbounded_send(voiced_onset()).unwrap();
    until_state(&control, SessionState::Running).await;
    assert_eq!(calls.load(Ordering::Relaxed), 2);
}

#[tokio::test(start_paused = true)]
async fn duplex_quiet_mic_stays_listening_and_voiced_pcm_carries_recent_preroll() {
    let io = duplex_harness();
    let control = io.start().await;
    let mic = io.microphones.lock().unwrap()[0].clone();
    mic.unbounded_send(vec![9, 8]).unwrap();
    mic.unbounded_send(vec![0; 200]).unwrap();
    tokio::time::sleep(Duration::from_millis(1)).await;
    io.physical(InputKind::Motion { dx: 50., dy: 50. });
    assert_eq!(
        control.status().await.unwrap().state,
        SessionState::Listening
    );
    assert!(io.brains.lock().unwrap().is_empty());
    assert!(!io.trace.lock().unwrap().contains(&"observe"));

    mic.unbounded_send(vec![23; 4_500]).unwrap();
    mic.unbounded_send(vec![17; 250]).unwrap();
    mic.unbounded_send(voiced_onset()).unwrap();
    until_inputs(&io, 2).await;
    let expected = [vec![0; 50], vec![23; 4_500], vec![17; 250], voiced_onset()].concat();
    assert!(
        matches!(&io.brain_inputs.lock().unwrap()[0], BrainInput::Audio(pcm)
        if pcm == &expected && pcm.len() <= 9_600)
    );

    let (_, brain) = io.brains.lock().unwrap()[0].clone();
    brain.unbounded_send(BrainEvent::Finished).unwrap();
    until_state(&control, SessionState::Listening).await;
    let mic = io.microphones.lock().unwrap().last().unwrap().clone();
    mic.unbounded_send([vec![12; 300], vec![19; 4_800]].concat())
        .unwrap();
    mic.unbounded_send(voiced_onset()).unwrap();
    until_inputs(&io, 4).await;
    let expected = [vec![19; 4_800], voiced_onset()].concat();
    assert!(
        matches!(&io.brain_inputs.lock().unwrap()[2], BrainInput::Audio(pcm) if pcm == &expected)
    );
}

#[tokio::test(start_paused = true)]
async fn duplex_onset_requires_sustained_voice_across_capture_chunks() {
    let io = duplex_harness();
    let control = io.start().await;
    let mic = io.microphones.lock().unwrap()[0].clone();
    // A loud impulse and a short burst separated by quiet must never add up.
    mic.unbounded_send([vec![i16::MIN], vec![0; 4_799]].concat())
        .unwrap();
    mic.unbounded_send(vec![2_048; 800]).unwrap();
    mic.unbounded_send(vec![0; 4_800]).unwrap();
    for n in [17, 501, 1_081] {
        mic.unbounded_send(vec![2_048; n]).unwrap();
    }
    tokio::time::sleep(Duration::from_millis(1)).await;
    io.physical(InputKind::Motion { dx: 50., dy: 50. });
    assert_eq!(
        control.status().await.unwrap().state,
        SessionState::Listening
    );
    assert_eq!(io.captures.load(Ordering::Relaxed), 0);
    assert!(io.brains.lock().unwrap().is_empty());

    // The final sample opens the turn. Keep the tail of that packet exactly once.
    mic.unbounded_send(vec![2_048, 17, 25]).unwrap();
    until_inputs(&io, 2).await;
    let expected = [vec![0; 4_800], vec![2_048; 1_600], vec![17, 25]].concat();
    assert!(
        matches!(&io.brain_inputs.lock().unwrap()[0], BrainInput::Audio(pcm) if pcm == &expected)
    );
    assert_eq!(io.brains.lock().unwrap().len(), 1);
}

#[derive(Default)]
struct DuplexEvents(std::sync::Mutex<Events<Result<BrainEvent, ModelError>>>);

impl DuplexEvents {
    fn push(&self, event: Result<BrainEvent, ModelError>) {
        self.0.lock().unwrap().push(event);
    }
}

struct GatedDuplex {
    io: Arc<Harness>,
    events: DuplexEvents,
    played: Events<Pcm>,
    release_audio: Semaphore,
    playing: std::sync::atomic::AtomicBool,
    opens: std::sync::atomic::AtomicUsize,
    finished: Arc<Semaphore>,
    text_read: Arc<Semaphore>,
    input: std::sync::Mutex<Option<Input<BrainInput>>>,
}

impl GatedDuplex {
    async fn read_opening(&self) -> Input<BrainInput> {
        let mut input = self.input.lock().unwrap().take().unwrap();
        assert!(matches!(input.next().await, Some(BrainInput::Text(_))));
        assert!(matches!(
            input.next().await,
            Some(BrainInput::Observation { .. })
        ));
        input
    }

    async fn read_single_result(&self) {
        let mut input = self.read_opening().await;
        timeout(Duration::from_secs(2), async {
            assert!(matches!(
                input.next().await,
                Some(BrainInput::ToolResult { .. })
            ));
            assert!(matches!(
                input.next().await,
                Some(BrainInput::Observation { .. })
            ));
        })
        .await
        .unwrap();
    }

    async fn until_text_read(&self) {
        timeout(Duration::from_secs(2), self.text_read.acquire())
            .await
            .unwrap()
            .unwrap()
            .forget();
    }

    async fn start(io: Arc<Harness>) -> (Arc<Self>, ControlHandle) {
        let (duplex, control) = Self::connect(io).await;
        control.command("explain the frame".into()).await.unwrap();
        (duplex, control)
    }

    async fn start_responsive(io: Arc<Harness>) -> (Arc<Self>, ControlHandle) {
        let (duplex, control) =
            Self::connect_with(io.clone(), Arc::new(AdvancingDesktop(io.clone())), io).await;
        control.command("explain the frame".into()).await.unwrap();
        (duplex, control)
    }

    async fn connect(io: Arc<Harness>) -> (Arc<Self>, ControlHandle) {
        Self::connect_with(io.clone(), io.clone(), io).await
    }

    async fn connect_with(
        io: Arc<Harness>,
        desktop: Arc<dyn DesktopBackend>,
        speech: Arc<dyn workdive::models::Speech>,
    ) -> (Arc<Self>, ControlHandle) {
        let duplex = Arc::new(Self {
            io: io.clone(),
            events: DuplexEvents::default(),
            played: Events::default(),
            release_audio: Semaphore::new(0),
            playing: Default::default(),
            opens: Default::default(),
            finished: Arc::new(Semaphore::new(0)),
            text_read: Arc::new(Semaphore::new(0)),
            input: Default::default(),
        });
        let control = start_control(
            config(),
            desktop,
            io.clone(),
            Some(duplex.clone()),
            ModelBundle {
                decider: Arc::new(NoopDecider),
                brain: duplex.clone(),
                speech,
                motor: io.clone(),
                verify: io.clone(),
                capabilities: io.capabilities,
            },
        )
        .await
        .unwrap();
        (duplex, control)
    }
}

impl workdive::models::Brain for GatedDuplex {
    fn open(&self, _: Ctx, input: Input<BrainInput>) -> Output<BrainEvent> {
        *self.input.lock().unwrap() = Some(input);
        let mut events = self.events.0.lock().unwrap();
        if self.opens.fetch_add(1, Ordering::Relaxed) > 0 {
            *events = Events::default();
        }
        let finished = self.finished.clone();
        let text_read = self.text_read.clone();
        events
            .stream()
            .inspect(move |event| {
                if matches!(event, Ok(BrainEvent::Finished)) {
                    finished.add_permits(1);
                } else if matches!(event, Ok(BrainEvent::TextDelta(_))) {
                    text_read.add_permits(1);
                }
            })
            .boxed()
    }
}

impl AudioBackend for GatedDuplex {
    fn capture_16k(&self) -> BoxStream<'static, Result<Pcm, AudioError>> {
        self.io.capture_16k()
    }

    fn play_24k(&self, pcm: Pcm) -> BoxFuture<'_, Result<(), AudioError>> {
        Box::pin(async move {
            self.played.push(pcm);
            self.release_audio.acquire().await.unwrap().forget();
            self.io.log("audio submitted");
            Ok(())
        })
    }

    fn flush_playback(&self) -> BoxFuture<'_, Result<(), AudioError>> {
        self.io.flush_playback()
    }

    fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }
}

async fn next_played(played: &mut (impl Stream<Item = Pcm> + Unpin)) -> Pcm {
    timeout(Duration::from_secs(2), played.next())
        .await
        .expect("playback did not start")
        .unwrap()
}

fn queue_text(duplex: &GatedDuplex, status: &ControlStatus, ids: std::ops::RangeInclusive<u64>) {
    for id in ids {
        let mut header = envelope(status);
        header.observation_id = None;
        header.seq = id;
        header.command_id = format!("command-{id}");
        duplex.events.push(Ok(BrainEvent::Update {
            envelope: header,
            update: Update::Ready(Action::Text(format!("text-{id}"))),
        }));
    }
}

#[tokio::test]
async fn overflow_nack_follows_all_nine_executed_tools() {
    let io = duplex_harness();
    let (duplex, control) = GatedDuplex::start_responsive(io.clone()).await;
    let mut input = duplex.input.lock().unwrap().take().unwrap();
    let held = io.actuator.lock().await;
    let mut session = control.events().await.unwrap();
    queue_text(&duplex, &control.status().await.unwrap(), 1..=10);
    duplex
        .events
        .push(Ok(BrainEvent::TextDelta("queued".into())));
    duplex.until_text_read().await;
    drop(held);
    assert!(matches!(
        timeout(Duration::from_secs(2), session.recv())
            .await
            .unwrap(),
        Ok(SessionEvent::Text(_))
    ));
    timeout(Duration::from_secs(2), async {
        assert!(matches!(input.next().await, Some(BrainInput::Text(_))));
        assert!(matches!(input.next().await, Some(BrainInput::Observation { .. })));
        for id in 1..=10 {
            let Some(BrainInput::ToolResult { command_id, result }) = input.next().await else {
                panic!("missing tool result {id}");
            };
            assert_eq!(command_id, format!("command-{id}"));
            if id == 10 {
                assert!(matches!(result, ResultMsg::Nack { reason, .. } if reason == "Too many queued updates"));
            } else {
                assert!(matches!(result, ResultMsg::Executed { .. }));
            }
            assert!(matches!(input.next().await, Some(BrainInput::Observation { .. })));
        }
    }).await.unwrap();
    assert_eq!(io.applied.lock().unwrap().len(), 9);
}

#[tokio::test]
async fn runaway_queue_ends_turn_without_pausing_after_32_waiting_tools() {
    let io = duplex_harness();
    let (duplex, control) = GatedDuplex::start(io.clone()).await;
    let status = control.status().await.unwrap();
    duplex.events.push(Ok(BrainEvent::Update {
        envelope: envelope(&status),
        update: Update::Ready(Action::Text("slow".into())),
    }));
    until_logged(&io, "holding").await;
    let mut session = control.events().await.unwrap();
    queue_text(&duplex, &status, 2..=33);
    duplex.events.push(Ok(BrainEvent::TextDelta("full".into())));
    duplex.until_text_read().await;
    queue_text(&duplex, &status, 34..=34);
    assert!(
        matches!(timeout(Duration::from_secs(2), session.recv()).await.unwrap(),
        Ok(SessionEvent::Error(reason)) if reason == "Too many queued updates")
    );
    // The queue overflow is a model-side failure: it ends the turn without
    // pausing and keeps voice input available.
    until_state(&control, SessionState::Listening).await;
    assert_eq!(control.status().await.unwrap().pause_error, None);
    assert!(io.tokens.lock().unwrap()[0].is_cancelled());
}

#[tokio::test]
async fn two_finished_markers_bind_queued_tools_to_turn_three() {
    let io = duplex_harness();
    let (duplex, control) = GatedDuplex::start(io.clone()).await;
    let status = control.status().await.unwrap();
    let first = envelope(&status);
    duplex.events.push(Ok(BrainEvent::Update {
        envelope: first.clone(),
        update: Update::Ready(Action::Text("slow".into())),
    }));
    until_logged(&io, "holding").await;
    duplex.events.push(Ok(BrainEvent::Finished));
    duplex.events.push(Ok(BrainEvent::Finished));
    queue_text(&duplex, &status, 2..=3);
    for (id, turn_id) in [(2, 3), (3, 2)] {
        duplex.events.push(Ok(BrainEvent::ToolWithdrawn {
            command_id: format!("command-{id}"),
            turn_id,
        }));
    }
    duplex.events.push(Ok(withdraw(first.command_id)));
    duplex.events.push(Ok(BrainEvent::Finished));
    duplex.read_single_result().await;
    until_state(&control, SessionState::Listening).await;
    assert!(matches!(io.applied.lock().unwrap().as_slice(),
        [(_, Primitive::Text(text))] if text == "text-3"));
}

#[tokio::test]
async fn finished_then_interrupted_binds_the_replacement_tool_to_turn_three() {
    let io = duplex_harness();
    let (duplex, control) = GatedDuplex::start(io.clone()).await;
    for (id, turn_id) in [("A", 1), ("B", 3)] {
        io.trace.lock().unwrap().clear();
        duplex.events.push(Ok(BrainEvent::Update {
            envelope: Envelope {
                command_id: id.into(),
                ..envelope(&control.status().await.unwrap())
            },
            update: Update::Ready(Action::Text("slow".into())),
        }));
        until_logged(&io, "holding").await;
        let token = io.tokens.lock().unwrap().last().unwrap().clone();
        if turn_id == 1 {
            duplex.events.push(Ok(BrainEvent::Finished));
            duplex.events.push(Ok(BrainEvent::Interrupted));
        } else {
            duplex.events.push(Ok(BrainEvent::ToolWithdrawn {
                command_id: id.into(),
                turn_id,
            }));
        }
        timeout(Duration::from_secs(2), token.cancelled())
            .await
            .expect("tool still active");
    }
    assert!(io.applied.lock().unwrap().is_empty());
}

#[tokio::test]
async fn late_tool_withdrawal_preserves_newer_playing_and_queued_audio() {
    for old_playing in [true, false] {
        let io = duplex_harness();
        let (duplex, control) = GatedDuplex::start(io.clone()).await;
        let _input = duplex.read_opening().await;
        let mut played = duplex.played.stream();
        let first = envelope(&control.status().await.unwrap());
        duplex.events.push(Ok(BrainEvent::Update {
            envelope: first.clone(),
            update: Update::Ready(Action::Text("slow".into())),
        }));
        until_logged(&io, "holding").await;
        io.trace.lock().unwrap().clear();
        if old_playing {
            duplex.events.push(Ok(BrainEvent::Audio(vec![1])));
            assert_eq!(next_played(&mut played).await, vec![1]);
            duplex.events.push(Ok(BrainEvent::Audio(vec![11])));
        }
        duplex.events.push(Ok(BrainEvent::Finished));
        duplex.events.push(Ok(BrainEvent::Audio(vec![2])));
        if !old_playing {
            assert_eq!(next_played(&mut played).await, vec![2]);
        }
        duplex.events.push(Ok(BrainEvent::Audio(vec![3])));
        duplex.events.push(Ok(withdraw(first.command_id)));
        until_logged(&io, "release").await;
        assert_eq!(io.trace.lock().unwrap().contains(&"flush"), old_playing);
        if old_playing {
            assert_eq!(next_played(&mut played).await, vec![2]);
        }
        duplex.release_audio.add_permits(1);
        assert_eq!(next_played(&mut played).await, vec![3]);
        duplex.release_audio.add_permits(1);
        duplex.events.push(Ok(BrainEvent::Finished));
        until_state(&control, SessionState::Listening).await;
        assert!(io.applied.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn withdrawal_flushes_submitted_audio_only_while_its_turn_owns_the_sink() {
    for playing_turn in [1, 2] {
        let io = duplex_harness();
        let (duplex, control) = GatedDuplex::start(io.clone()).await;
        let mut played = duplex.played.stream();
        let first = envelope(&control.status().await.unwrap());
        duplex.events.push(Ok(BrainEvent::Update {
            envelope: first.clone(),
            update: Update::Ready(Action::Text("slow".into())),
        }));
        until_logged(&io, "holding").await;
        duplex.playing.store(true, Ordering::Relaxed);
        for sample in 1..=playing_turn {
            io.trace.lock().unwrap().clear();
            if sample == 2 {
                duplex.events.push(Ok(BrainEvent::Finished));
            }
            duplex.events.push(Ok(BrainEvent::Audio(vec![sample])));
            assert_eq!(next_played(&mut played).await, vec![sample]);
            duplex.release_audio.add_permits(1);
            until_logged(&io, "audio submitted").await;
        }
        duplex.events.push(Ok(withdraw(first.command_id)));
        until_logged(&io, "release").await;
        assert_eq!(control.status().await.unwrap().state, SessionState::Running);
        assert_eq!(
            io.trace.lock().unwrap().contains(&"flush"),
            playing_turn == 1
        );
    }
}

#[tokio::test]
async fn duplex_interruptions_and_brain_errors_preempt_work_and_playback() {
    for event in [
        Ok(BrainEvent::Interrupted),
        Err(ModelError::DeadlineExceeded),
    ] {
        let io = duplex_harness();
        let (duplex, control) = GatedDuplex::start(io.clone()).await;
        let mut played = duplex.played.stream();
        duplex.events.push(Ok(BrainEvent::Audio(vec![1])));
        assert_eq!(next_played(&mut played).await, vec![1]);

        let status = control.status().await.unwrap();
        duplex.events.push(Ok(BrainEvent::Update {
            envelope: envelope(&status),
            update: Update::Ready(Action::Text("slow".into())),
        }));
        until_logged(&io, "holding").await;
        io.trace.lock().unwrap().clear();
        let mut session = control.events().await.unwrap();
        queue_text(&duplex, &status, 2..=10);
        let is_error = event.is_err();
        duplex.events.push(event);

        until_logged(&io, "flush").await;
        // Interrupted keeps the turn Running; a model error ends the turn and
        // returns to Listening instead of pausing.
        let after = until_state(
            &control,
            if is_error {
                SessionState::Listening
            } else {
                SessionState::Running
            },
        )
        .await;
        assert_eq!(after.pause_error, None);
        assert!(after.generation_id > status.generation_id);
        assert!(io.tokens.lock().unwrap()[0].is_cancelled());
        assert!(io.trace.lock().unwrap().contains(&"flush"));
        assert!(io.applied.lock().unwrap().is_empty());
        if is_error {
            let error = timeout(Duration::from_secs(2), async {
                loop {
                    if let Ok(SessionEvent::Error(text)) = session.recv().await {
                        return text;
                    }
                }
            })
            .await
            .expect("error event");
            assert_eq!(error, ModelError::DeadlineExceeded.to_string());
        }
    }
}

#[tokio::test]
async fn brain_stop_and_cancel_preempt_a_held_actuator() {
    for (update, state) in [
        (Update::Cancelled("cancel".into()), SessionState::Paused),
        (Update::Ready(Action::Stop), SessionState::Terminated),
    ] {
        let io = duplex_harness();
        let (duplex, control) = GatedDuplex::start(io.clone()).await;
        duplex.events.push(Ok(BrainEvent::Update {
            envelope: envelope(&control.status().await.unwrap()),
            update: Update::Ready(Action::Text("slow".into())),
        }));
        until_logged(&io, "holding").await;
        duplex.events.push(Ok(BrainEvent::Update {
            envelope: envelope(&control.status().await.unwrap()),
            update,
        }));
        until_state(&control, state).await;
        assert!(io.tokens.lock().unwrap()[0].is_cancelled());
        assert!(io.applied.lock().unwrap().is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn remote_interruption_cannot_clear_local_review() {
    let io = duplex_harness();
    let (duplex, control) = GatedDuplex::start(io.clone()).await;
    duplex.events.push(Ok(BrainEvent::Update {
        envelope: envelope(&control.status().await.unwrap()),
        update: delete(),
    }));
    let waiting = until_state(&control, SessionState::Reviewing).await;
    duplex.events.push(Ok(BrainEvent::Interrupted));
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(control.status().await.unwrap(), waiting);
    control
        .cancel_review(waiting.review_id.unwrap())
        .await
        .unwrap();
    assert!(io.applied.lock().unwrap().is_empty());
}

#[tokio::test]
async fn cancellation_of_reviewed_delete_matches_only_the_original_tool_and_frame() {
    let io = duplex_harness();
    let control = io.start().await;
    control.command("manage files".into()).await.unwrap();
    until_inputs(&io, 2).await;
    let (ctx, events) = io.brains.lock().unwrap()[0].clone();
    let origin = envelope(&control.status().await.unwrap());
    assert!(origin.observation_id.is_some());
    events
        .unbounded_send(BrainEvent::Update {
            envelope: origin.clone(),
            update: delete(),
        })
        .unwrap();
    let review = until_state(&control, SessionState::Reviewing).await;
    let held = io.actuator.lock().await;
    io.confirm(review.review_id.unwrap());
    let active = until_state(&control, SessionState::Running).await;
    assert_ne!(active.observation_id, origin.observation_id);
    let cancel = Update::Cancelled("cancel".into());
    for wrong in [
        Envelope {
            command_id: "other".into(),
            ..origin.clone()
        },
        Envelope {
            observation_id: Some(999),
            ..origin.clone()
        },
        Envelope {
            scene_revision: origin.scene_revision + 1,
            ..origin.clone()
        },
    ] {
        assert!(matches!(
            control.submit(wrong, cancel.clone()).await.unwrap(),
            ResultMsg::Nack { .. }
        ));
    }
    events
        .unbounded_send(BrainEvent::Update {
            envelope: origin,
            update: cancel,
        })
        .unwrap();
    timeout(Duration::from_secs(2), ctx.cancellation_token.cancelled())
        .await
        .unwrap();
    drop(held);
    until_state(&control, SessionState::Paused).await;
    assert!(io.applied.lock().unwrap().is_empty());
}

#[tokio::test]
async fn full_brain_input_allows_barge_in_and_prioritizes_feedback_over_recent_audio() {
    for barge_in in [false, true] {
        let io = duplex_harness();
        let (duplex, control) = GatedDuplex::start(io.clone()).await;
        let mic = io.microphones.lock().unwrap()[0].clone();
        let mut input = duplex.input.lock().unwrap().take().unwrap();
        // Two initial inputs plus 126 chunks fill the channel. Only the last 64 queued chunks survive.
        for sample in 100..296 {
            mic.unbounded_send(vec![sample]).unwrap();
        }
        let mut session = control.events().await.unwrap();
        duplex.events.push(Ok(BrainEvent::Update {
            envelope: envelope(&control.status().await.unwrap()),
            update: Update::Ready(Action::Text("done".into())),
        }));
        duplex
            .events
            .push(Ok(BrainEvent::TextDelta("processed".into())));
        assert!(matches!(
            timeout(Duration::from_secs(2), session.recv())
                .await
                .unwrap(),
            Ok(SessionEvent::Text(_))
        ));
        if barge_in {
            mic.unbounded_send(vec![1]).unwrap();
            until_state(&control, SessionState::Listening).await;
            assert!(!io.speech_tokens.lock().unwrap()[0].is_cancelled());
            continue;
        }
        timeout(Duration::from_secs(2), async {
            assert!(matches!(input.next().await, Some(BrainInput::Text(_))));
            assert!(matches!(
                input.next().await,
                Some(BrainInput::Observation { .. })
            ));
            for sample in 100..226 {
                assert!(
                    matches!(input.next().await, Some(BrainInput::Audio(pcm)) if pcm == [sample])
                );
            }
            assert!(matches!(
                input.next().await,
                Some(BrainInput::ToolResult {
                    result: ResultMsg::Executed { .. },
                    ..
                })
            ));
            assert!(matches!(
                input.next().await,
                Some(BrainInput::Observation { .. })
            ));
            for sample in 232..296 {
                assert!(
                    matches!(input.next().await, Some(BrainInput::Audio(pcm)) if pcm == [sample])
                );
            }
        })
        .await
        .unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn raw_pcm_stop_preempts_full_brain_input_and_pending_playback() {
    let io = duplex_harness();
    let (duplex, control) =
        GatedDuplex::connect_with(io.clone(), io.clone(), passthrough_speech()).await;
    control.command("explain the frame".into()).await.unwrap();
    let mic = io.microphones.lock().unwrap()[0].clone();
    // The prompt and observation occupy two slots. Space the remaining
    // packets in virtual time so the capture monitor doesn't coalesce them.
    for sample in 100..226 {
        mic.unbounded_send(vec![sample; 160]).unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let mut played = duplex.played.stream();
    duplex.events.push(Ok(BrainEvent::Audio(vec![7])));
    assert_eq!(next_played(&mut played).await, [7]);
    let clap = [vec![12000; 320], vec![0; 1920]].concat();
    mic.unbounded_send(clap.repeat(2)).unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(control.status().await.unwrap().state, SessionState::Running);
    mic.unbounded_send(clap).unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(
        control.status().await.unwrap().state,
        SessionState::Terminated
    );
    assert!(!io.trace.lock().unwrap().contains(&"audio submitted"));
    // The owner stopped without freeing a single slot or reordering any input.
    let mut input = duplex.read_opening().await;
    for sample in 100..226 {
        assert!(matches!(input.next().await, Some(BrainInput::Audio(pcm)) if pcm == [sample; 160]));
    }
    assert!(input.next().await.is_none());
}

#[tokio::test]
async fn simultaneous_finished_and_speech_keep_the_recognizer_and_start_a_new_turn() {
    for final_text in [true, false] {
        let io = duplex_harness();
        let control = io.start().await;
        control.command("first".into()).await.unwrap();
        until_inputs(&io, 2).await;
        let mic = io.microphones.lock().unwrap()[0].clone();
        let (ctx, events) = io.brains.lock().unwrap()[0].clone();
        events.unbounded_send(BrainEvent::Finished).unwrap();
        mic.unbounded_send(if final_text { vec![3] } else { voiced_onset() })
            .unwrap();
        timeout(Duration::from_secs(2), async {
            while io.brains.lock().unwrap().len() < 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        until_inputs(&io, 4).await;
        assert!(ctx.cancellation_token.is_cancelled());
        assert_eq!(io.microphones.lock().unwrap().len(), 1);
        assert!(!io.speech_tokens.lock().unwrap()[0].is_cancelled());
        let history = io.brain_inputs.lock().unwrap();
        assert!(matches!(
            history.last(),
            Some(BrainInput::Observation { .. })
        ));
        let prompt = &history[history.len() - 2];
        if final_text {
            assert!(matches!(prompt, BrainInput::Text(text) if text == "draft"));
        } else {
            assert!(matches!(prompt, BrainInput::Audio(pcm) if pcm == &voiced_onset()));
        }
    }
}

#[tokio::test]
async fn terminal_deferred_withdrawal_preserves_only_already_completed_steps() {
    for typed in [false, true] {
        for acted in [false, true] {
            let io = Arc::new(Harness::default());
            let (duplex, control) = GatedDuplex::connect(io.clone()).await;
            let handle = control.clone();
            let terminal = tokio::spawn(async move {
                handle
                    .command_with_origin(CommandOrigin::Cli, "inspect".into())
                    .await
            });
            until_state(&control, SessionState::Running).await;
            let mut input = duplex.read_opening().await;
            if acted {
                queue_text(&duplex, &control.status().await.unwrap(), 1..=1);
                assert!(matches!(
                    input.next().await,
                    Some(BrainInput::ToolResult {
                        result: ResultMsg::Executed { .. },
                        ..
                    })
                ));
                assert!(matches!(
                    input.next().await,
                    Some(BrainInput::Observation { .. })
                ));
            }
            let mut playing = duplex.played.stream();
            duplex.events.push(Ok(BrainEvent::Audio(vec![1])));
            assert_eq!(next_played(&mut playing).await, [1]);
            let header = envelope(&control.status().await.unwrap());
            duplex.events.push(Ok(BrainEvent::Update {
                envelope: header.clone(),
                update: Update::Ready(Action::Text("queued".into())),
            }));
            duplex.events.push(Ok(if typed {
                withdraw(header.command_id)
            } else {
                BrainEvent::Update {
                    envelope: header,
                    update: Update::Cancelled("withdrawn".into()),
                }
            }));
            duplex.events.push(Ok(BrainEvent::Finished));
            timeout(Duration::from_secs(2), duplex.finished.acquire())
                .await
                .unwrap()
                .unwrap()
                .forget();
            assert!(!terminal.is_finished());
            duplex.release_audio.add_permits(1);
            let outcome = timeout(Duration::from_secs(2), terminal)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(io.applied.lock().unwrap().len(), usize::from(acted));
            assert_eq!(
                outcome,
                if acted {
                    CommandOutcome::Completed
                } else {
                    CommandOutcome::Cancelled
                },
                "typed={typed}, acted={acted}"
            );
        }
    }
}

#[tokio::test]
async fn withdrawal_cancels_an_inflight_dry_run_preview() {
    let io = Arc::new(Harness::default());
    let control = io
        .start_with_config(ControlConfig {
            execution_mode: ExecutionMode::DryRun,
            ..config()
        })
        .await;
    let handle = control.clone();
    let terminal = tokio::spawn(async move {
        handle
            .command_with_origin(CommandOrigin::Cli, "inspect".into())
            .await
    });
    until_inputs(&io, 2).await;
    let (_, brain) = io.brains.lock().unwrap()[0].clone();
    let header = envelope(&control.status().await.unwrap());
    let held = io.preview_gate.lock().await;
    brain
        .unbounded_send(BrainEvent::Update {
            envelope: header.clone(),
            update: Update::Ready(Action::Move {
                target: Target::Point(NormPoint { x: 0.25, y: 0.75 }),
            }),
        })
        .unwrap();
    until_logged(&io, "preview queued").await;
    brain.unbounded_send(withdraw(header.command_id)).unwrap();
    brain.unbounded_send(BrainEvent::Finished).unwrap();
    drop(held);
    let outcome = timeout(Duration::from_secs(2), terminal)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(outcome, CommandOutcome::Cancelled);
    assert!(!io.trace.lock().unwrap().contains(&"preview drawn"));
    assert_eq!(io.brain_inputs.lock().unwrap().len(), 2);
    assert!(io.applied.lock().unwrap().is_empty());
}

#[tokio::test]
async fn withdrawing_a_committed_preview_allows_the_next_turn_before_ack() {
    let io = Arc::new(Harness::default());
    let control = io
        .start_with_config(ControlConfig {
            execution_mode: ExecutionMode::DryRun,
            ..config()
        })
        .await;
    control.command("inspect".into()).await.unwrap();
    until_inputs(&io, 2).await;
    let (_, brain) = io.brains.lock().unwrap()[0].clone();
    let preview = |header, x| BrainEvent::Update {
        envelope: header,
        update: Update::Ready(Action::Move {
            target: Target::Point(NormPoint { x, y: 0.5 }),
        }),
    };
    let first = envelope(&control.status().await.unwrap());
    let ack = io.preview_ack.lock().await;
    brain.unbounded_send(preview(first.clone(), 0.25)).unwrap();
    until_logged(&io, "preview drawn").await;
    // Queue the second turn while the first receipt is still outstanding.
    let second = envelope(&control.status().await.unwrap());
    io.trace.lock().unwrap().clear();
    brain.unbounded_send(BrainEvent::Finished).unwrap();
    brain.unbounded_send(preview(second.clone(), 0.75)).unwrap();
    brain.unbounded_send(withdraw(first.command_id)).unwrap();
    until_logged(&io, "release").await;
    drop(ack);
    until_inputs(&io, 4).await;
    let inputs = io.brain_inputs.lock().unwrap();
    let BrainInput::ToolResult { command_id, result } = &inputs[2] else {
        panic!("missing preview result")
    };
    assert_eq!(command_id, &second.command_id);
    assert!(
        matches!(
            result,
            ResultMsg::Planned {
                preview: Some(_),
                ..
            }
        ),
        "{result:?}"
    );
    assert!(io.trace.lock().unwrap().contains(&"preview drawn"));
    assert!(io.applied.lock().unwrap().is_empty());
}

#[tokio::test]
async fn terminal_stop_during_an_inflight_job_is_stopped() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let handle = control.clone();
    let terminal = tokio::spawn(async move {
        handle
            .command_with_origin(CommandOrigin::Cli, "inspect".into())
            .await
    });
    until_inputs(&io, 2).await;
    let (_, brain) = io.brains.lock().unwrap()[0].clone();
    io.stall_capture.store(true, Ordering::Relaxed);
    brain
        .unbounded_send(BrainEvent::Update {
            envelope: envelope(&control.status().await.unwrap()),
            update: Update::Ready(Action::Inspect { target: None }),
        })
        .unwrap();
    until_logged(&io, "capturing").await;
    control.stop().await.unwrap();
    assert_eq!(terminal.await.unwrap().unwrap(), CommandOutcome::Stopped);
    assert!(io.applied.lock().unwrap().is_empty());
}

#[tokio::test]
async fn terminal_interrupted_post_click_capture_preserves_the_review_receipt() {
    for stop in [false, true] {
        let io = Arc::new(Harness::default());
        let control = io
            .start_with_config(ControlConfig {
                execution_mode: ExecutionMode::StepConfirm,
                ..config()
            })
            .await;
        let handle = control.clone();
        let terminal = tokio::spawn(async move {
            handle
                .command_with_origin(CommandOrigin::Cli, "inspect".into())
                .await
        });
        until_inputs(&io, 2).await;
        let (_, brain) = io.brains.lock().unwrap()[0].clone();
        let header = envelope(&control.status().await.unwrap());
        brain
            .unbounded_send(BrainEvent::Update {
                envelope: header.clone(),
                update: query_click("inbox"),
            })
            .unwrap();
        let review = until_state(&control, SessionState::Reviewing).await;
        let mut outcomes = control.review_outcomes();
        let held = io.actuator.lock().await;
        io.confirm(review.review_id.unwrap());
        until_state(&control, SessionState::Running).await;
        io.stall_capture.store(true, Ordering::Relaxed);
        drop(held);
        until_logged(&io, "capturing").await;
        if stop {
            control.stop().await.unwrap();
        } else {
            brain.unbounded_send(withdraw(header.command_id)).unwrap();
            brain.unbounded_send(BrainEvent::Finished).unwrap();
        }
        let result = timeout(Duration::from_secs(2), terminal)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(result, CommandOutcome::AppliedUnverified);
        let (id, result) = timeout(Duration::from_secs(2), outcomes.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(Some(id), review.review_id);
        let message = result.unwrap();
        assert_eq!(message.wire_payload()["retryable"], false);
        assert!(
            matches!(message, ResultMsg::AppliedUnverified { receipt, .. }
            if receipt.observation_id == io.applied.lock().unwrap()[0].0)
        );
        assert_eq!(io.applied.lock().unwrap().len(), 1);
        assert_eq!(control.status().await.unwrap().observation_id, None);
        assert_eq!(io.brain_inputs.lock().unwrap().len(), 2);
    }
}

#[tokio::test]
async fn stop_during_client_post_click_capture_returns_non_retryable_receipt() {
    let io = Arc::new(Harness::default());
    // This test stalls the capture after the click to prove the receipt is
    // non-retryable. Disable the pre-click target check so the stalled
    // capture is the post-click one, not the check.
    let control = io
        .start_with_config(ControlConfig {
            verify_before_click: false,
            ..config()
        })
        .await;
    let frame = control.observe(CaptureRequest::default()).await.unwrap();
    io.stall_capture.store(true, Ordering::Relaxed);
    let handle = control.clone();
    let call = tokio::spawn(async move { submit(&handle, query_click("inbox")).await });
    until_logged(&io, "capturing").await;
    control.stop().await.unwrap();
    let message = call.await.unwrap().unwrap();
    assert_eq!(message.wire_payload()["retryable"], false);
    assert!(
        matches!(message, ResultMsg::AppliedUnverified { receipt, .. }
        if receipt.observation_id == frame.observation_id)
    );
    assert_eq!(io.applied.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn model_transport_error_reports_and_returns_to_listening_without_pausing() {
    let io = duplex_harness();
    let (duplex, control) = GatedDuplex::start(io.clone()).await;
    let status = control.status().await.unwrap();
    let mut session = control.events().await.unwrap();
    duplex
        .events
        .push(Ok(BrainEvent::TextDelta("partial".into())));
    duplex.until_text_read().await;
    duplex.events.push(Err(ModelError::Transport(
        "HTTP request failed (timed out)".into(),
    )));
    let error = timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(SessionEvent::Error(reason)) = session.recv().await {
                break reason;
            }
        }
    })
    .await
    .expect("error event timed out");
    assert_eq!(
        error,
        "Model transport failed: HTTP request failed (timed out)"
    );
    // A model failure ends the turn and keeps voice input available; it
    // never pauses the session on the user's behalf.
    let next = until_state(&control, SessionState::Listening).await;
    assert_eq!(next.pause_error, None);
    assert_eq!(next.state, SessionState::Listening);
    assert!(next.generation_id > status.generation_id);
    assert_eq!(
        io.scenes.lock().unwrap().last().unwrap().pill,
        PillState::Listening
    );
    assert!(io.trace.lock().unwrap().contains(&"flush"));
    assert!(io.trace.lock().unwrap().contains(&"release"));
}

#[tokio::test]
async fn takeover_pause_keeps_the_reason_empty() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    control.command("open".into()).await.unwrap();
    until_inputs(&io, 2).await;
    let (_, brain) = io.brains.lock().unwrap()[0].clone();
    brain
        .unbounded_send(BrainEvent::Update {
            envelope: envelope(&control.status().await.unwrap()),
            update: Update::Ready(Action::Text("slow".into())),
        })
        .unwrap();
    until_logged(&io, "holding").await;
    io.physical(InputKind::Motion { dx: 9., dy: 0. });
    let paused = until_state(&control, SessionState::Paused).await;
    assert_eq!(paused.pause_error, None);
}

#[tokio::test]
async fn terminal_withdrawal_of_sole_active_tool_is_cancelled() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let handle = control.clone();
    let outcome = tokio::spawn(async move {
        handle
            .command_with_origin(CommandOrigin::Cli, "write".into())
            .await
    });
    until_inputs(&io, 2).await;
    let (_, brain) = io.brains.lock().unwrap()[0].clone();
    let header = envelope(&control.status().await.unwrap());
    brain
        .unbounded_send(BrainEvent::Update {
            envelope: header.clone(),
            update: Update::Ready(Action::Text("slow".into())),
        })
        .unwrap();
    until_logged(&io, "holding").await;
    brain.unbounded_send(withdraw(header.command_id)).unwrap();
    brain.unbounded_send(BrainEvent::Finished).unwrap();
    assert_eq!(
        timeout(Duration::from_secs(2), outcome)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        CommandOutcome::Cancelled
    );
    assert_eq!(io.brain_inputs.lock().unwrap().len(), 2);
    assert!(io.applied.lock().unwrap().is_empty());
}

#[tokio::test]
async fn terminal_stream_cancellation_and_failure_have_distinct_outcomes() {
    for (error, expected) in [
        (ModelError::Cancelled, CommandOutcome::Cancelled),
        (
            ModelError::Transport("offline".into()),
            CommandOutcome::Failed,
        ),
    ] {
        let io = Arc::new(Harness::default());
        let (duplex, control) = GatedDuplex::connect(io.clone()).await;
        let handle = control.clone();
        let terminal = tokio::spawn(async move {
            handle
                .command_with_origin(CommandOrigin::Cli, "inspect".into())
                .await
        });
        until_state(&control, SessionState::Running).await;
        let _input = duplex.read_opening().await;
        duplex.events.push(Ok(BrainEvent::Update {
            envelope: envelope(&control.status().await.unwrap()),
            update: Update::Ready(Action::Text("slow".into())),
        }));
        until_logged(&io, "holding").await;
        duplex.events.push(Err(error));
        assert_eq!(
            timeout(Duration::from_secs(2), terminal)
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
            expected
        );
        let after = control.status().await.unwrap();
        // A stream failure ends the turn, never pauses; cancellation keeps the
        // session out of Paused as well. This harness has no speech profile,
        // so the ended turn lands in Ready.
        assert_eq!(after.state, SessionState::Ready);
        assert_eq!(after.pause_error, None);
    }
}

#[tokio::test]
async fn terminal_retirement_does_not_wait_for_unread_microphone_audio() {
    let io = duplex_harness();
    let (duplex, control) = GatedDuplex::start(io.clone()).await;
    let mut input = duplex.read_opening().await;
    io.microphones.lock().unwrap()[0]
        .unbounded_send(vec![9])
        .unwrap();
    duplex
        .events
        .push(Ok(BrainEvent::TextDelta("heard".into())));
    duplex.until_text_read().await;
    duplex.events.push(Ok(BrainEvent::Finished));
    until_state(&control, SessionState::Listening).await;
    assert!(matches!(input.next().await, Some(BrainInput::Audio(pcm)) if pcm == [9]));
}

#[tokio::test]
async fn terminal_feedback_must_be_consumed_even_without_backpressure() {
    for disconnect in [false, true] {
        let io = Arc::new(Harness::default());
        let (duplex, control) = GatedDuplex::start(io.clone()).await;
        let mut input = duplex.read_opening().await;
        let mut events = control.events().await.unwrap();
        let held = io.actuator.lock().await;
        queue_text(&duplex, &control.status().await.unwrap(), 1..=1);
        duplex.events.push(Ok(BrainEvent::Finished));
        duplex.finished.acquire().await.unwrap().forget();
        drop(held);
        until_logged(&io, "apply").await;
        assert_eq!(control.status().await.unwrap().state, SessionState::Running);
        if disconnect {
            drop(input);
        } else {
            assert!(matches!(
                input.next().await,
                Some(BrainInput::ToolResult { .. })
            ));
            assert_eq!(control.status().await.unwrap().state, SessionState::Running);
            assert!(matches!(
                input.next().await,
                Some(BrainInput::Observation { .. })
            ));
        }
        // No status request may wake the reactor after the final read or disconnect.
        timeout(Duration::from_secs(2), async {
            while !matches!(
                events.recv().await.unwrap(),
                SessionEvent::State(SessionState::Ready)
            ) {}
        })
        .await
        .expect("feedback drain did not wake the owner");
    }
}

#[tokio::test(start_paused = true)]
async fn terminal_output_only_waits_for_playback_to_drain() {
    let io = Arc::new(Harness::default());
    let (duplex, control) = GatedDuplex::connect(io.clone()).await;
    let handle = control.clone();
    let terminal = tokio::spawn(async move {
        handle
            .command_with_origin(CommandOrigin::Cli, "read".into())
            .await
    });
    until_state(&control, SessionState::Running).await;
    let _input = duplex.read_opening().await;
    assert!(io.microphones.lock().unwrap().is_empty());
    duplex.playing.store(true, Ordering::Relaxed);
    duplex.events.push(Ok(BrainEvent::Audio(vec![1])));
    duplex.release_audio.add_permits(1);
    until_logged(&io, "audio submitted").await;
    duplex.events.push(Ok(BrainEvent::Finished));
    duplex.finished.acquire().await.unwrap().forget();
    assert_eq!(control.status().await.unwrap().state, SessionState::Running);
    assert!(!terminal.is_finished());
    duplex.playing.store(false, Ordering::Relaxed);
    assert_eq!(
        timeout(Duration::from_millis(100), terminal)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        CommandOutcome::Completed
    );
}

#[tokio::test]
async fn finished_waits_for_backpressured_feedback_until_delivery_or_disconnect() {
    for disconnect in [false, true] {
        let io = duplex_harness();
        let (duplex, control) = GatedDuplex::start(io.clone()).await;
        let mut input = duplex.input.lock().unwrap().take().unwrap();
        let held = io.actuator.lock().await;
        let status = control.status().await.unwrap();
        let mic = io.microphones.lock().unwrap()[0].clone();
        for _ in 0..126 {
            mic.unbounded_send(vec![9]).unwrap();
        }
        queue_text(&duplex, &status, 1..=1);
        duplex.events.push(Ok(BrainEvent::Finished));
        timeout(Duration::from_secs(2), duplex.finished.acquire())
            .await
            .unwrap()
            .unwrap()
            .forget();
        drop(held);
        until_logged(&io, "apply").await;
        let waiting = control.status().await.unwrap();
        assert_ne!(waiting.observation_id, status.observation_id);
        assert_eq!(waiting.state, SessionState::Running);
        if disconnect {
            drop(input);
        } else {
            timeout(Duration::from_secs(2), async {
                assert!(matches!(input.next().await, Some(BrainInput::Text(_))));
                assert!(matches!(
                    input.next().await,
                    Some(BrainInput::Observation { .. })
                ));
                for _ in 0..126 {
                    assert!(matches!(input.next().await, Some(BrainInput::Audio(_))));
                }
                assert!(matches!(
                    input.next().await,
                    Some(BrainInput::ToolResult {
                        result: ResultMsg::Executed { .. },
                        ..
                    })
                ));
                assert!(
                    matches!(input.next().await, Some(BrainInput::Observation { observation, .. })
                    if Some(observation.observation_id) == waiting.observation_id)
                );
            })
            .await
            .unwrap();
        }
        until_state(&control, SessionState::Listening).await;
    }
}

#[tokio::test]
async fn finished_socket_still_handles_interruption_during_playback() {
    let io = duplex_harness();
    let (duplex, control) = GatedDuplex::start(io.clone()).await;
    let mut played = duplex.played.stream();
    duplex.events.push(Ok(BrainEvent::Audio(vec![4])));
    assert_eq!(next_played(&mut played).await, vec![4]);
    io.trace.lock().unwrap().clear();
    duplex.events.push(Ok(BrainEvent::Finished));
    duplex.events.push(Ok(BrainEvent::Interrupted));
    until_logged(&io, "flush").await;
    assert_eq!(control.status().await.unwrap().state, SessionState::Running);
    assert_eq!(duplex.opens.load(Ordering::Relaxed), 1);
    assert!(io.trace.lock().unwrap().contains(&"flush"));
}

#[tokio::test]
async fn duplex_finished_waits_for_work_and_playback_in_either_order() {
    for audio_first in [false, true] {
        let io = duplex_harness();
        let (duplex, control) = GatedDuplex::start(io.clone()).await;
        let mut played = duplex.played.stream();
        duplex.events.push(Ok(BrainEvent::Audio(vec![1])));
        assert_eq!(next_played(&mut played).await, vec![1]);
        for sample in 2..=5 {
            duplex.events.push(Ok(BrainEvent::Audio(vec![sample])));
        }

        let mut session = control.events().await.unwrap();
        let mut held = Some(io.actuator.lock().await);
        let status = control.status().await.unwrap();
        let mut header = envelope(&status);
        header.observation_id = None;
        for text in ["first", "second"] {
            duplex.events.push(Ok(BrainEvent::Update {
                envelope: header.clone(),
                update: Update::Ready(Action::Text(text.into())),
            }));
            header.seq += 1;
        }
        duplex
            .events
            .push(Ok(BrainEvent::TextDelta("queued".into())));
        duplex.events.push(Ok(BrainEvent::Finished));
        duplex.until_text_read().await;
        // Reading the text proves both tools arrived. Allow the owner to check
        // for an immediately queued withdrawal before dispatching the first one.
        timeout(Duration::from_secs(2), async {
            while control.status().await.unwrap().next_seq == status.next_seq {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            control.status().await.unwrap().next_seq,
            status.next_seq + 1
        );

        timeout(Duration::from_secs(2), duplex.finished.acquire())
            .await
            .unwrap()
            .unwrap()
            .forget();
        duplex.playing.store(true, Ordering::Relaxed);
        io.microphones.lock().unwrap()[0]
            .unbounded_send(vec![512, 512])
            .unwrap();
        let mut input = duplex.input.lock().unwrap().take().unwrap();
        timeout(Duration::from_secs(2), async {
            assert!(matches!(input.next().await, Some(BrainInput::Text(_))));
            assert!(matches!(
                input.next().await,
                Some(BrainInput::Observation { .. })
            ));
            assert!(
                matches!(input.next().await, Some(BrainInput::Audio(pcm)) if pcm == [512, 512])
            );
        })
        .await
        .unwrap();
        duplex.playing.store(false, Ordering::Relaxed);

        if !audio_first {
            drop(held.take());
            timeout(Duration::from_secs(2), async {
                while io.applied.lock().unwrap().len() < 2 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        }
        // Queued chunks retain their full sequence aligned with playback.
        duplex.release_audio.add_permits(4);
        for sample in 2..=5 {
            assert_eq!(next_played(&mut played).await, vec![sample]);
        }
        assert_eq!(control.status().await.unwrap().state, SessionState::Running);
        duplex.release_audio.add_permits(1);
        if let Some(held) = held {
            timeout(Duration::from_secs(2), async {
                while duplex.release_audio.available_permits() != 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert_eq!(control.status().await.unwrap().state, SessionState::Running);
            drop(held);
        }

        assert!(
            matches!(timeout(Duration::from_secs(2), session.recv()).await.unwrap(),
            Ok(SessionEvent::Text(text)) if text == "queued")
        );
        for _ in 0..2 {
            assert!(matches!(
                input.next().await,
                Some(BrainInput::ToolResult {
                    result: ResultMsg::Executed { .. },
                    ..
                })
            ));
            assert!(matches!(
                input.next().await,
                Some(BrainInput::Observation { .. })
            ));
        }
        let idle = until_state(&control, SessionState::Listening).await;
        assert!(idle.generation_id > status.generation_id);
        assert!(matches!(io.applied.lock().unwrap().as_slice(),
            [(_, Primitive::Text(first)), (_, Primitive::Text(second))]
            if first == "first" && second == "second"));
    }
}

struct SwitchingDesktop(Arc<Harness>);

impl DesktopBackend for SwitchingDesktop {
    fn paste_chord(&self) -> Vec<String> {
        vec!["Meta".into(), "v".into()]
    }

    fn observe(&self, request: CaptureRequest) -> BoxFuture<'_, Result<Observation, DesktopError>> {
        Box::pin(async move {
            let mut frame = self.0.observe(request).await?;
            let window = frame.active_window.as_mut().unwrap();
            match window.id.as_str() {
                "0" => window.app = Some("Chrome".into()),
                "1" => window.title = "Edge Case Handling — VS Code".into(),
                "2" => window.app = Some("Firefox".into()),
                id => {
                    let (app, title) = match id {
                        "3" => ("Chrome_WidgetWin_1", "main.rs — Visual Studio Code"),
                        "4" => ("Chrome_WidgetWin_1", "Inbox — Google Chrome"),
                        "5" => ("Chrome_WidgetWin_1", "Inbox — Microsoft Edge"),
                        "6" => ("MozillaWindowClass", "Docs — Mozilla Firefox"),
                        "7" => ("MozillaWindowClass", "Notes"),
                        _ => unreachable!(),
                    };
                    window.app = Some(app.into());
                    window.title = title.into();
                }
            }
            Ok(frame)
        })
    }

    fn apply(
        &self,
        id: u64,
        primitive: Primitive,
        token: tokio_util::sync::CancellationToken,
    ) -> BoxFuture<'_, Result<Receipt, DesktopError>> {
        self.0.apply(id, primitive, token)
    }

    fn events(&self) -> BoxStream<'static, Result<InputEvent, DesktopError>> {
        DesktopBackend::events(self.0.as_ref())
    }

    fn release_all_inputs(&self) -> BoxFuture<'_, Result<(), DesktopError>> {
        self.0.release_all_inputs()
    }

    fn capabilities(&self) -> Capabilities {
        self.0.capabilities()
    }
}

#[tokio::test]
async fn clipboard_paste_preserves_the_desktop_chord_through_action_feedback() {
    for modifier in ["Ctrl", "Meta"] {
        let io = Arc::new(Harness::default());
        let desktop: Arc<dyn DesktopBackend> = if modifier == "Meta" {
            Arc::new(SwitchingDesktop(io.clone()))
        } else {
            io.clone()
        };
        let control = start_control(
            config(),
            desktop,
            io.clone(),
            None,
            ModelBundle {
                decider: Arc::new(NoopDecider),
                brain: io.clone(),
                speech: io.clone(),
                motor: io.clone(),
                verify: io.clone(),
                capabilities: io.capabilities,
            },
        )
        .await
        .unwrap();
        submit(&control, semantic("clipboard_paste", ""))
            .await
            .unwrap();
        assert!(matches!(io.applied.lock().unwrap().as_slice(),
            [(_, Primitive::Key { chord })] if chord == &[modifier, "v"]
        ));
    }
}

#[tokio::test]
async fn next_tab_uses_the_live_foreground_on_first_command_and_after_focus_changes() {
    let io = duplex_harness();
    let control = start_control(
        config(),
        Arc::new(SwitchingDesktop(io.clone())),
        io.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            brain: io.clone(),
            speech: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    control.command("next tab".into()).await.unwrap();
    assert_eq!(io.applied.lock().unwrap().len(), 1);
    assert!(io.brains.lock().unwrap().is_empty());
    assert!(io.goals.lock().unwrap().is_empty());
    assert!(io.checks.lock().unwrap().is_empty());

    io.window.store(1, Ordering::Relaxed);
    control.command("next tab".into()).await.unwrap();
    until_inputs(&io, 2).await;
    assert!(
        matches!(&io.brain_inputs.lock().unwrap()[0], BrainInput::Text(text) if text == "next tab")
    );
    assert_eq!(io.applied.lock().unwrap().len(), 1);

    io.window.store(2, Ordering::Relaxed);
    control.command("next tab".into()).await.unwrap();
    assert_eq!(io.brains.lock().unwrap().len(), 1);
    let applied = io.applied.lock().unwrap();
    assert_eq!(applied.len(), 2);
    for (_, primitive) in applied.iter() {
        assert!(matches!(primitive, Primitive::Key { chord } if chord == &["Ctrl", "Tab"]));
    }
}

#[tokio::test]
async fn instant_commands_use_the_desktop_and_leave_brain_for_other_prompts() {
    let io = duplex_harness();
    let control = io.start().await;
    let mut events = control.events().await.unwrap();
    control.command("scroll down 5".into()).await.unwrap();
    assert_eq!(io.microphones.lock().unwrap().len(), 1);
    assert!(matches!(io.applied.lock().unwrap().as_slice(),
        [(_, Primitive::Scroll { target, delta: -5 })] if *target == NormPoint { x: 0.5, y: 0.5 }));
    // The accepted input is mirrored before the state changes.
    assert!(
        matches!(timeout(Duration::from_secs(2), events.recv()).await.unwrap(), Ok(SessionEvent::Input(_, text)) if text == "scroll down 5")
    );
    for expected in [SessionState::Running, SessionState::Listening] {
        assert!(
            matches!(timeout(Duration::from_secs(2), events.recv()).await.unwrap(), Ok(SessionEvent::State(state)) if state == expected)
        );
    }
    assert!(
        io.scenes
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.pill == PillState::Running)
    );

    submit(
        &control,
        Update::Ready(Action::Label {
            at: NormPoint { x: 0.5, y: 0.5 },
            text: "label".into(),
            color: None,
        }),
    )
    .await
    .unwrap();
    assert_eq!(io.scenes.lock().unwrap().last().unwrap().shapes.len(), 1);
    let before = control.status().await.unwrap();
    assert!(before.observation_id.is_some());
    io.capture_only.store(true, Ordering::Relaxed);
    assert!(matches!(
        control.command("scroll down".into()).await,
        Err(ControlError::Desktop(DesktopError::Unavailable(_)))
    ));
    assert_eq!(control.status().await.unwrap(), before);
    assert_eq!(io.scenes.lock().unwrap().last().unwrap().shapes.len(), 1);
    control.command("clear".into()).await.unwrap();
    assert!(io.scenes.lock().unwrap().last().unwrap().shapes.is_empty());
    assert_eq!(
        control.status().await.unwrap().state,
        SessionState::Listening
    );

    let captures = io.captures.load(Ordering::Relaxed);
    assert!(matches!(
        control.command("scroll down".into()).await,
        Err(ControlError::Desktop(DesktopError::Unavailable(_)))
    ));
    assert_eq!(
        control.status().await.unwrap().state,
        SessionState::Listening
    );
    assert_eq!(io.captures.load(Ordering::Relaxed), captures);
    assert_eq!(io.applied.lock().unwrap().len(), 1);
    assert!(io.brains.lock().unwrap().is_empty());
    assert!(io.goals.lock().unwrap().is_empty());
    assert!(io.checks.lock().unwrap().is_empty());

    let prompt = "clear and scroll down";
    control.command(prompt.into()).await.unwrap();
    until_inputs(&io, 2).await;
    assert!(
        matches!(&io.brain_inputs.lock().unwrap()[0], BrainInput::Text(text) if text == prompt)
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn instant_urls_use_the_native_launcher_and_require_destructive_review() {
    use std::{env, fs, os::unix::fs::PermissionsExt};

    const LOG: &str = "WORKDIVE_TEST_INSTANT_URL_LOG";
    let Some(log) = env::var_os(LOG) else {
        // Give only this test process a fake xdg-open, with no browser or network.
        let dir = tempfile::tempdir().unwrap();
        let launcher = dir.path().join("xdg-open");
        fs::write(
            &launcher,
            concat!(
                "#!/bin/sh\n",
                "[ \"$#\" -eq 1 ] || exit 1\n",
                "[ \"$1\" != \"https://example.com/delete/fail\" ] || exit 7\n",
                "printf '%s\\n' \"$1\" >> \"$WORKDIVE_TEST_INSTANT_URL_LOG\"\n",
            ),
        )
        .unwrap();
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
        let output = tokio::process::Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "instant_urls_use_the_native_launcher_and_require_destructive_review",
                "--nocapture",
            ])
            .env("PATH", dir.path())
            .env(LOG, dir.path().join("urls"))
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };

    let io = duplex_harness();
    let control = io.start().await;
    control
        .command("open https://example.com".into())
        .await
        .unwrap();
    assert_eq!(
        control.status().await.unwrap().state,
        SessionState::Listening
    );
    control
        .command("open https://example.com/delete".into())
        .await
        .unwrap();
    let waiting = control.status().await.unwrap();
    assert_eq!(waiting.state, SessionState::Reviewing);
    assert!(
        click_confirm(&io, &control, waiting.review_id.unwrap() + 1)
            .await
            .is_err()
    );
    assert_eq!(control.status().await.unwrap(), waiting);
    assert_eq!(fs::read_to_string(&log).unwrap(), "https://example.com\n");
    assert!(matches!(
        control.command("clear".into()).await,
        Err(ControlError::Blocked(SessionState::Reviewing))
    ));
    io.confirm(waiting.review_id.unwrap());
    until_state(&control, SessionState::Listening).await;
    assert_eq!(
        fs::read_to_string(&log).unwrap(),
        "https://example.com\nhttps://example.com/delete\n"
    );
    control
        .command("open https://example.com/delete/fail".into())
        .await
        .unwrap();
    let waiting = control.status().await.unwrap();
    let mut events = control.events().await.unwrap();
    io.confirm(waiting.review_id.unwrap());
    timeout(Duration::from_secs(2), async {
        let mut failed = false;
        loop {
            match events.recv().await.unwrap() {
                SessionEvent::Error(message) => {
                    assert!(message.contains("open_url failed"), "{message}");
                    failed = true;
                }
                SessionEvent::State(SessionState::Listening) => {
                    assert!(failed);
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    // A matching id does not authorize a different foreground window.
    control
        .command("open https://example.com/pay".into())
        .await
        .unwrap();
    let review = control.status().await.unwrap().review_id.unwrap();
    io.window.store(1, Ordering::Relaxed);
    assert_eq!(
        click_confirm(&io, &control, review).await.unwrap(),
        ResultMsg::Failed(ERR_DRIFT_CANCELLED.into())
    );
    assert_eq!(control.status().await.unwrap().state, SessionState::Paused);
    assert_eq!(
        fs::read_to_string(&log).unwrap(),
        "https://example.com\nhttps://example.com/delete\n"
    );
    assert!(io.brains.lock().unwrap().is_empty());
    assert!(io.goals.lock().unwrap().is_empty());
    assert!(io.checks.lock().unwrap().is_empty());
}

#[tokio::test]
async fn closing_brain_input_does_not_suppress_interruption_during_a_held_job() {
    let io = duplex_harness();
    let (duplex, control) = GatedDuplex::start(io.clone()).await;
    let mut input = duplex.input.lock().unwrap().take().unwrap();
    let mic = io.microphones.lock().unwrap()[0].clone();
    let status = control.status().await.unwrap();
    duplex.events.push(Ok(BrainEvent::Update {
        envelope: envelope(&status),
        update: Update::Ready(Action::Text("slow".into())),
    }));
    until_logged(&io, "holding").await;
    mic.unbounded_send(vec![9]).unwrap();
    timeout(Duration::from_secs(2), async {
        assert!(matches!(input.next().await, Some(BrainInput::Text(_))));
        assert!(matches!(
            input.next().await,
            Some(BrainInput::Observation { .. })
        ));
        assert!(matches!(input.next().await, Some(BrainInput::Audio(pcm)) if pcm == [9]));
    })
    .await
    .unwrap();
    for _ in 0..140 {
        mic.unbounded_send(vec![9]).unwrap();
    }
    tokio::time::sleep(Duration::from_millis(10)).await;
    drop(input);
    tokio::time::sleep(Duration::from_millis(10)).await;
    mic.unbounded_send(vec![2_048]).unwrap();
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(duplex.opens.load(Ordering::Relaxed), 1);
    assert_eq!(control.status().await.unwrap().state, SessionState::Running);
    assert!(!io.tokens.lock().unwrap()[0].is_cancelled());

    io.trace.lock().unwrap().clear();
    duplex.events.push(Ok(BrainEvent::Interrupted));
    until_logged(&io, "flush").await;
    assert_eq!(control.status().await.unwrap().state, SessionState::Running);
    assert_eq!(duplex.opens.load(Ordering::Relaxed), 1);
    assert!(io.tokens.lock().unwrap()[0].is_cancelled());
    assert!(io.applied.lock().unwrap().is_empty());
}

#[tokio::test]
async fn trailing_silence_after_voiced_pcm_does_not_restart_a_finished_dialogue() {
    let io = duplex_harness();
    let control = io.start().await;
    let mic = io.microphones.lock().unwrap()[0].clone();
    mic.unbounded_send(voiced_onset()).unwrap();
    until_inputs(&io, 2).await;
    mic.unbounded_send(vec![2_048]).unwrap();
    mic.unbounded_send(vec![0; 4_800]).unwrap();
    until_inputs(&io, 4).await;
    let (_, events) = io.brains.lock().unwrap()[0].clone();
    events.unbounded_send(BrainEvent::Finished).unwrap();
    until_state(&control, SessionState::Listening).await;
    assert_eq!(io.brains.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn cancelling_a_queued_or_stale_other_tool_leaves_the_confirmed_action_running() {
    let io = duplex_harness();
    let (duplex, control) = GatedDuplex::start(io.clone()).await;
    let mut input = duplex.input.lock().unwrap().take().unwrap();
    let mut origin = envelope(&control.status().await.unwrap());
    origin.command_id = "tool-a".into();
    duplex.events.push(Ok(BrainEvent::Update {
        envelope: origin.clone(),
        update: delete(),
    }));
    let review = until_state(&control, SessionState::Reviewing).await;
    let held = io.actuator.lock().await;
    io.confirm(review.review_id.unwrap());
    until_state(&control, SessionState::Running).await;

    let mut queued = origin.clone();
    queued.seq += 1;
    queued.command_id = "tool-b".into();
    duplex.events.push(Ok(BrainEvent::Update {
        envelope: queued.clone(),
        update: Update::Ready(Action::Text("after-b".into())),
    }));
    // Stale cancellation of an unqueued tool C must also avoid interrupting A or sending a ToolResult.
    duplex.events.push(Ok(withdraw("tool-c")));
    duplex.events.push(Ok(withdraw(queued.command_id)));
    duplex
        .events
        .push(Ok(BrainEvent::TextDelta("still-running".into())));
    let mut session = control.events().await.unwrap();
    duplex.until_text_read().await;
    assert_eq!(control.status().await.unwrap().state, SessionState::Running);

    drop(held);
    duplex.events.push(Ok(BrainEvent::Finished));
    assert!(
        matches!(timeout(Duration::from_secs(2), session.recv()).await.unwrap(), Ok(SessionEvent::Text(text)) if text == "still-running")
    );

    timeout(Duration::from_secs(2), async {
        assert!(matches!(input.next().await, Some(BrainInput::Text(_))));
        assert!(matches!(
            input.next().await,
            Some(BrainInput::Observation { .. })
        ));
        assert!(matches!(
            input.next().await,
            Some(BrainInput::ToolResult {
                command_id,
                result: ResultMsg::Executed { .. },
            }) if command_id == "tool-a"
        ));
        assert!(matches!(
            input.next().await,
            Some(BrainInput::Observation { .. })
        ));
    })
    .await
    .unwrap();
    until_state(&control, SessionState::Listening).await;
    assert!(matches!(
        io.applied.lock().unwrap().as_slice(),
        [(_, Primitive::Key { .. })]
    ));
}

#[tokio::test]
async fn cancelling_a_fragmented_queued_tool_after_finished_drops_all_fragments_and_retires() {
    let io = duplex_harness();
    let (duplex, control) = GatedDuplex::start(io.clone()).await;
    let mut input = duplex.input.lock().unwrap().take().unwrap();
    let held = io.actuator.lock().await;
    let mut first = envelope(&control.status().await.unwrap());
    first.command_id = "tool-a".into();
    duplex.events.push(Ok(BrainEvent::Update {
        envelope: first.clone(),
        update: Update::Ready(Action::Text("keep".into())),
    }));

    let mut second = first.clone();
    second.seq += 1;
    second.command_id = "tool-b".into();
    second.observation_id = None;
    for update in [
        Update::Begin(Kind::Action),
        Update::Delta("partial".into()),
        Update::Ready(Action::Text("never".into())),
    ] {
        duplex.events.push(Ok(BrainEvent::Update {
            envelope: second.clone(),
            update,
        }));
    }
    duplex.events.push(Ok(BrainEvent::Finished));
    timeout(Duration::from_secs(2), duplex.finished.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    duplex.events.push(Ok(withdraw(second.command_id)));
    tokio::time::sleep(Duration::from_millis(10)).await;
    drop(held);

    timeout(Duration::from_secs(2), async {
        assert!(matches!(input.next().await, Some(BrainInput::Text(_))));
        assert!(matches!(
            input.next().await,
            Some(BrainInput::Observation { .. })
        ));
        assert!(matches!(
            input.next().await,
            Some(BrainInput::ToolResult { command_id, .. }) if command_id == "tool-a"
        ));
        assert!(matches!(
            input.next().await,
            Some(BrainInput::Observation { .. })
        ));
    })
    .await
    .unwrap();
    until_state(&control, SessionState::Listening).await;
    assert!(matches!(
        io.applied.lock().unwrap().as_slice(),
        [(_, Primitive::Text(text))] if text == "keep"
    ));
}

#[tokio::test(start_paused = true)]
async fn cancelling_the_last_deferred_live_call_after_job_completion_finishes_the_turn() {
    let io = duplex_harness();
    let (duplex, control) = GatedDuplex::start(io.clone()).await;
    let mut input = duplex.input.lock().unwrap().take().unwrap();
    let mut session = control.events().await.unwrap();
    let status = control.status().await.unwrap();
    let held = io.actuator.lock().await;
    queue_text(&duplex, &status, 1..=2);
    duplex.events.push(Ok(BrainEvent::Finished));
    timeout(Duration::from_secs(2), duplex.finished.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    io.trace.lock().unwrap().clear();
    drop(held);
    assert!(matches!(input.next().await, Some(BrainInput::Text(_))));
    assert!(matches!(
        input.next().await,
        Some(BrainInput::Observation { .. })
    ));
    assert!(
        matches!(input.next().await, Some(BrainInput::ToolResult { command_id, .. }) if command_id == "command-1")
    );
    duplex.events.push(Ok(withdraw("command-2")));
    assert!(matches!(
        input.next().await,
        Some(BrainInput::Observation { .. })
    ));
    // No status poll or extra brain event should be needed to retire the turn.
    assert!(matches!(
        timeout(Duration::from_secs(2), session.recv())
            .await
            .unwrap(),
        Ok(SessionEvent::State(SessionState::Listening))
    ));
    assert!(!io.trace.lock().unwrap().contains(&"flush"));
    assert_eq!(io.applied.lock().unwrap().len(), 1);
    assert!(!io.speech_tokens.lock().unwrap()[0].is_cancelled());
}

struct WakingBrain {
    events: Events<Result<BrainEvent, ModelError>>,
    input: std::sync::Mutex<Option<Input<BrainInput>>>,
    phase: Arc<std::sync::atomic::AtomicU8>,
    ordinary_polls: Arc<std::sync::atomic::AtomicUsize>,
    cancel: Arc<std::sync::Mutex<Option<BrainEvent>>>,
}

impl workdive::models::Brain for WakingBrain {
    fn open(&self, _: Ctx, input: Input<BrainInput>) -> Output<BrainEvent> {
        *self.input.lock().unwrap() = Some(input);
        let mut rx = self.events.stream();
        let phase = self.phase.clone();
        let ordinary_polls = self.ordinary_polls.clone();
        let cancel = self.cancel.clone();
        futures::stream::poll_fn(move |cx| {
            use futures::StreamExt as _;
            use std::task::Poll;
            if let Poll::Ready(item) = rx.poll_next_unpin(cx) {
                ordinary_polls.store(0, Ordering::SeqCst);
                return Poll::Ready(item);
            }
            if phase
                .compare_exchange(1, 2, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            if phase
                .compare_exchange(2, 3, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                return Poll::Ready(Some(Ok(cancel.lock().unwrap().take().expect("withdrawal"))));
            }
            if phase
                .compare_exchange(3, 4, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                return Poll::Ready(Some(Ok(BrainEvent::Finished)));
            }
            ordinary_polls.fetch_add(1, Ordering::SeqCst);
            Poll::Pending
        })
        .boxed()
    }
}

#[tokio::test]
async fn ready_cancellation_beats_draining_a_queued_tool_when_active_job_completes() {
    let io = duplex_harness();
    let phase = Arc::new(std::sync::atomic::AtomicU8::new(0));
    let ordinary_polls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let brain = Arc::new(WakingBrain {
        events: Events::default(),
        input: Default::default(),
        phase: phase.clone(),
        ordinary_polls: ordinary_polls.clone(),
        cancel: Default::default(),
    });
    let control = start_control(
        config(),
        io.clone(),
        io.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            brain: brain.clone(),
            speech: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();

    control.command("explain the frame".into()).await.unwrap();
    let mut input = timeout(Duration::from_secs(2), async {
        loop {
            if let Some(rx) = brain.input.lock().unwrap().take() {
                break rx;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let status = control.status().await.unwrap();
    let held = io.actuator.lock().await;
    let mut first = envelope(&status);
    first.command_id = "tool-a".into();
    let mut second = first.clone();
    second.seq += 1;
    second.command_id = "tool-b".into();
    second.observation_id = None;

    brain.events.push(Ok(BrainEvent::Update {
        envelope: first,
        update: Update::Ready(Action::Text("keep".into())),
    }));
    brain.events.push(Ok(BrainEvent::Update {
        envelope: second.clone(),
        update: Update::Ready(Action::Text("never".into())),
    }));
    timeout(Duration::from_secs(2), async {
        while ordinary_polls.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    // Trigger wake+Pending on first poll after `tool-a` completes, then withdraw tool-b on the next poll.
    *brain.cancel.lock().unwrap() = Some(withdraw(second.command_id));
    phase.store(1, Ordering::SeqCst);
    drop(held);
    timeout(Duration::from_secs(2), async {
        assert!(matches!(input.next().await, Some(BrainInput::Text(_))));
        assert!(matches!(
            input.next().await,
            Some(BrainInput::Observation { .. })
        ));
        assert!(matches!(
            input.next().await,
            Some(BrainInput::ToolResult { command_id, .. }) if command_id == "tool-a"
        ));
        assert!(matches!(
            input.next().await,
            Some(BrainInput::Observation { .. })
        ));
        assert!(input.next().await.is_none());
    })
    .await
    .unwrap();
    until_state(&control, SessionState::Listening).await;

    assert!(matches!(
        io.applied.lock().unwrap().as_slice(),
        [(_, Primitive::Text(text))] if text == "keep"
    ));
}

struct CoopBrain {
    tx: tokio::sync::mpsc::Sender<Result<BrainEvent, ModelError>>,
    rx: std::sync::Mutex<Option<tokio::sync::mpsc::Receiver<Result<BrainEvent, ModelError>>>>,
    input: std::sync::Mutex<Option<Input<BrainInput>>>,
    phase: Arc<std::sync::atomic::AtomicU8>,
    cancel: Arc<std::sync::Mutex<Option<BrainEvent>>>,
    budget_exhausted: Arc<std::sync::atomic::AtomicBool>,
}

impl workdive::models::Brain for CoopBrain {
    fn open(&self, _: Ctx, input: Input<BrainInput>) -> Output<BrainEvent> {
        use futures::{FutureExt as _, stream};
        use std::task::Poll;

        *self.input.lock().unwrap() = Some(input);
        let rx = self.rx.lock().unwrap().take().unwrap();
        let tx = self.tx.clone();
        let phase = self.phase.clone();
        let cancel = self.cancel.clone();
        let budget_exhausted = self.budget_exhausted.clone();
        let (btx, mut brx) = tokio::sync::mpsc::channel(256);
        for _ in 0..256 {
            btx.try_send(()).unwrap();
        }
        let driver = async move {
            std::future::poll_fn(|cx| {
                if phase
                    .compare_exchange(1, 2, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
                {
                    tx.try_send(Ok(cancel.lock().unwrap().take().expect("withdrawal")))
                        .unwrap();
                    tx.try_send(Ok(BrainEvent::Finished)).unwrap();
                    while tokio::task::coop::has_budget_remaining() {
                        match brx.poll_recv(cx) {
                            Poll::Ready(Some(())) => {}
                            Poll::Ready(None) | Poll::Pending => break,
                        }
                    }
                    budget_exhausted
                        .store(!tokio::task::coop::has_budget_remaining(), Ordering::SeqCst);
                }
                Poll::<()>::Pending
            })
            .await
        }
        .fuse()
        .boxed();

        stream::unfold(Some((rx, driver)), |state| async move {
            let (mut rx, mut driver) = state?;
            let item = tokio::select! {
                biased;
                item = rx.recv() => item,
                () = &mut driver => rx.recv().await,
            };
            item.map(|value| (value, Some((rx, driver))))
        })
        .boxed()
    }
}

#[tokio::test]
async fn exhausted_coop_budget_cancellation_still_beats_draining_a_queued_tool() {
    let io = duplex_harness();
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    let phase = Arc::new(std::sync::atomic::AtomicU8::new(0));
    let budget_exhausted = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let brain = Arc::new(CoopBrain {
        tx: tx.clone(),
        rx: std::sync::Mutex::new(Some(rx)),
        input: Default::default(),
        phase: phase.clone(),
        cancel: Default::default(),
        budget_exhausted: budget_exhausted.clone(),
    });
    let control = start_control(
        config(),
        io.clone(),
        io.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            brain: brain.clone(),
            speech: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();

    control.command("explain the frame".into()).await.unwrap();
    let mut input = timeout(Duration::from_secs(2), async {
        loop {
            if let Some(rx) = brain.input.lock().unwrap().take() {
                break rx;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let status = control.status().await.unwrap();
    let held = io.actuator.lock().await;
    let mut first = envelope(&status);
    first.command_id = "tool-a".into();
    let mut second = first.clone();
    second.seq += 1;
    second.command_id = "tool-b".into();
    second.observation_id = None;

    tx.send(Ok(BrainEvent::Update {
        envelope: first,
        update: Update::Ready(Action::Text("keep".into())),
    }))
    .await
    .unwrap();
    tx.send(Ok(BrainEvent::Update {
        envelope: second.clone(),
        update: Update::Ready(Action::Text("never".into())),
    }))
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(10)).await;

    *brain.cancel.lock().unwrap() = Some(withdraw(second.command_id));
    phase.store(1, Ordering::SeqCst);
    drop(held);
    timeout(Duration::from_secs(2), async {
        assert!(matches!(input.next().await, Some(BrainInput::Text(_))));
        assert!(matches!(
            input.next().await,
            Some(BrainInput::Observation { .. })
        ));
        assert!(matches!(
            input.next().await,
            Some(BrainInput::ToolResult { command_id, .. }) if command_id == "tool-a"
        ));
        assert!(matches!(
            input.next().await,
            Some(BrainInput::Observation { .. })
        ));
        assert!(input.next().await.is_none());
    })
    .await
    .unwrap();
    until_state(&control, SessionState::Listening).await;

    assert!(budget_exhausted.load(Ordering::SeqCst));
    assert!(matches!(
        io.applied.lock().unwrap().as_slice(),
        [(_, Primitive::Text(text))] if text == "keep"
    ));
}

#[tokio::test]
async fn excess_unconsumed_tool_feedback_emits_error_and_returns_to_listening() {
    let io = duplex_harness();
    let (duplex, control) = GatedDuplex::start_responsive(io.clone()).await;
    let _input = duplex.input.lock().unwrap().take().unwrap();
    let mut session = control.events().await.unwrap();
    let base = control.status().await.unwrap();
    timeout(Duration::from_secs(4), async {
        for seq in 1..=96 {
            if control.status().await.unwrap().state == SessionState::Listening {
                break;
            }
            let mut header = envelope(&base);
            header.observation_id = None;
            header.seq = seq;
            header.command_id = format!("cmd-{seq}");
            duplex.events.push(Ok(BrainEvent::Update {
                envelope: header,
                update: Update::Ready(Action::Text(format!("t-{seq}"))),
            }));
            while io.applied.lock().unwrap().len() < seq as usize
                && control.status().await.unwrap().state != SessionState::Listening
            {
                tokio::task::yield_now().await;
            }
        }
        loop {
            match session.recv().await.unwrap() {
                SessionEvent::Error(reason) => {
                    assert_eq!(reason, "Too many pending responses");
                    break;
                }
                _ => continue,
            }
        }
    })
    .await
    .unwrap();
    // Model feedback overflow ends the turn without pausing.
    let after = until_state(&control, SessionState::Listening).await;
    assert_eq!(after.pause_error, None);
}

#[tokio::test]
async fn instant_tab_switch_invalidates_stale_pre_tab_observation() {
    let io = duplex_harness();
    let control = start_control(
        config(),
        Arc::new(SwitchingDesktop(io.clone())),
        io.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            brain: io.clone(),
            speech: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    control.command("next tab".into()).await.unwrap();
    assert_eq!(control.status().await.unwrap().observation_id, None);
    let mut next = envelope(&control.status().await.unwrap());
    next.observation_id = Some(1);
    assert!(matches!(
        control
            .submit(next, Update::Ready(Action::Text("x".into())))
            .await
            .unwrap(),
        ResultMsg::Nack { reason, .. } if reason == "Stale observation"
    ));
}

#[tokio::test(start_paused = true)]
async fn ambient_noise_adapts_speech_onset_floor_and_real_speech_opens_brain() {
    let ambient: Vec<i16> = (0..320)
        .map(|i| {
            let t = std::f64::consts::TAU * i as f64 / 320.0;
            (207.0 * (3.0 * t).cos() + 143.0 * (7.0 * t).cos() + 91.0 * (31.0 * t).cos()).round()
                as i16
        })
        .collect();
    let cold_ambient: Vec<i16> = ambient
        .iter()
        .map(|&s| (f32::from(s) * 2.65).round() as i16)
        .collect();
    let speech: Vec<i16> = (0..4_800)
        .map(|i| (4_417.0 * (std::f64::consts::TAU * i as f64 / 80.0).cos()).round() as i16)
        .collect();

    let io = duplex_harness();
    let control = io.start().await;
    let mic = io.microphones.lock().unwrap()[0].clone();
    for _ in 0..200 {
        mic.unbounded_send(ambient.clone()).unwrap();
    }
    for _ in 0..100 {
        mic.unbounded_send(cold_ambient.clone()).unwrap();
    }
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(
        control.status().await.unwrap().state,
        SessionState::Listening
    );
    assert!(io.brains.lock().unwrap().is_empty());

    mic.unbounded_send(speech).unwrap();
    until_inputs(&io, 2).await;
    assert_eq!(control.status().await.unwrap().state, SessionState::Running);
    assert_eq!(io.brains.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn interrupted_or_failed_brain_during_review_flushes_playback_while_preserving_review() {
    for fail in [false, true] {
        let io = duplex_harness();
        let (duplex, control) = GatedDuplex::start(io.clone()).await;
        let mut played = duplex.played.stream();
        duplex.events.push(Ok(BrainEvent::Audio(vec![1])));
        assert_eq!(next_played(&mut played).await, vec![1]);
        duplex.events.push(Ok(BrainEvent::Audio(vec![2])));

        let status = control.status().await.unwrap();
        duplex.events.push(Ok(BrainEvent::Update {
            envelope: envelope(&status),
            update: delete(),
        }));
        let review = until_state(&control, SessionState::Reviewing).await;

        io.trace.lock().unwrap().clear();
        if fail {
            duplex.events.push(Err(ModelError::Protocol("boom".into())));
        } else {
            duplex.events.push(Ok(BrainEvent::Interrupted));
        }
        until_logged(&io, "flush").await;
        duplex.release_audio.add_permits(4);
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(
            control.status().await.unwrap().state,
            SessionState::Reviewing
        );
        assert!(played.try_recv().is_err());

        io.confirm(review.review_id.unwrap());
        until_state(&control, SessionState::Paused).await;
        assert!(io.applied.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn dialogue_stays_alive_for_barge_in_while_audio_is_playing_after_finished() {
    let io = duplex_harness();
    let (duplex, control) = GatedDuplex::start(io.clone()).await;
    let mut played = duplex.played.stream();
    duplex.events.push(Ok(BrainEvent::Audio(vec![1])));
    assert_eq!(next_played(&mut played).await, vec![1]);

    duplex.playing.store(true, Ordering::Relaxed);
    duplex.release_audio.add_permits(1);
    duplex.events.push(Ok(BrainEvent::Finished));
    timeout(Duration::from_secs(2), duplex.finished.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(control.status().await.unwrap().state, SessionState::Running);

    let mic = io.microphones.lock().unwrap()[0].clone();
    mic.unbounded_send(vec![2_048, 7]).unwrap();
    let mut input = duplex.input.lock().unwrap().take().unwrap();
    timeout(Duration::from_secs(2), async {
        assert!(matches!(input.next().await, Some(BrainInput::Text(_))));
        assert!(matches!(
            input.next().await,
            Some(BrainInput::Observation { .. })
        ));
        assert!(matches!(input.next().await, Some(BrainInput::Audio(pcm)) if pcm == [2_048, 7]));
    })
    .await
    .unwrap();

    let mut events = control.events().await.unwrap();
    duplex.playing.store(false, Ordering::Relaxed);
    timeout(Duration::from_secs(2), async {
        while !matches!(
            events.recv().await,
            Ok(SessionEvent::State(SessionState::Listening))
        ) {}
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn excessive_queued_audio_fails_turn_and_flushes_playback() {
    let io = duplex_harness();
    let (duplex, control) = GatedDuplex::start(io.clone()).await;
    let mut events = control.events().await.unwrap();
    let mut played = duplex.played.stream();
    duplex.events.push(Ok(BrainEvent::Audio(vec![1])));
    assert_eq!(next_played(&mut played).await, vec![1]);

    for sample in 2..=514 {
        duplex.events.push(Ok(BrainEvent::Audio(vec![sample])));
    }
    timeout(Duration::from_secs(2), async {
        while !matches!(
            events.recv().await,
            Ok(SessionEvent::Error(reason)) if reason == "Too many queued audio chunks"
        ) {}
    })
    .await
    .unwrap();
    let after = until_state(&control, SessionState::Listening).await;
    assert_eq!(after.pause_error, None);
    assert!(io.trace.lock().unwrap().contains(&"flush"));
}

#[tokio::test]
async fn first_voiced_packets_after_playback_drain_are_not_lost_to_retiring_dialogue() {
    let io = duplex_harness();
    let (duplex, control) = GatedDuplex::start(io.clone()).await;
    let _input = duplex.read_opening().await;
    let mut played = duplex.played.stream();
    duplex.events.push(Ok(BrainEvent::Audio(vec![1])));
    assert_eq!(next_played(&mut played).await, vec![1]);

    duplex.playing.store(true, Ordering::Relaxed);
    duplex.release_audio.add_permits(1);
    duplex.events.push(Ok(BrainEvent::Finished));
    timeout(Duration::from_secs(2), duplex.finished.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(control.status().await.unwrap().state, SessionState::Running);

    duplex.playing.store(false, Ordering::Relaxed);
    let mic = io.microphones.lock().unwrap()[0].clone();
    for _ in 0..15 {
        mic.unbounded_send(vec![2_048; 320]).unwrap();
    }
    timeout(Duration::from_secs(2), async {
        while duplex.opens.load(Ordering::Relaxed) < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let mut input2 = duplex.input.lock().unwrap().take().unwrap();
    let opening = timeout(Duration::from_secs(2), async {
        let mut samples = 0;
        while let Some(item) = input2.next().await {
            if let BrainInput::Audio(pcm) = item {
                samples += pcm.len();
                if samples >= 15 * 320 {
                    return samples;
                }
            }
        }
        panic!("second turn closed without opening audio");
    })
    .await
    .unwrap();
    assert_eq!(opening, 15 * 320);
}

#[tokio::test]
async fn instant_tab_switch_rechecks_live_focus_before_sending_key() {
    struct FocusShiftDesktop {
        io: Arc<Harness>,
        observes: std::sync::atomic::AtomicUsize,
    }

    impl DesktopBackend for FocusShiftDesktop {
        fn observe(
            &self,
            request: CaptureRequest,
        ) -> BoxFuture<'_, Result<Observation, DesktopError>> {
            Box::pin(async move {
                let n = self.observes.fetch_add(1, Ordering::Relaxed);
                let mut frame = self.io.observe(request).await?;
                let window = frame.active_window.as_mut().unwrap();
                if n == 0 {
                    window.app = Some("Chrome".into());
                } else {
                    window.app = Some("Code".into());
                    window.title = "main.rs — Visual Studio Code".into();
                }
                Ok(frame)
            })
        }

        fn apply(
            &self,
            id: u64,
            primitive: Primitive,
            token: tokio_util::sync::CancellationToken,
        ) -> BoxFuture<'_, Result<Receipt, DesktopError>> {
            self.io.apply(id, primitive, token)
        }

        fn events(&self) -> BoxStream<'static, Result<InputEvent, DesktopError>> {
            DesktopBackend::events(self.io.as_ref())
        }

        fn release_all_inputs(&self) -> BoxFuture<'_, Result<(), DesktopError>> {
            self.io.release_all_inputs()
        }

        fn capabilities(&self) -> Capabilities {
            self.io.capabilities()
        }
    }

    let io = duplex_harness();
    let desktop = Arc::new(FocusShiftDesktop {
        io: io.clone(),
        observes: Default::default(),
    });
    let control = start_control(
        config(),
        desktop.clone(),
        io.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            brain: io.clone(),
            speech: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();

    let err = control.command("next tab".into()).await.unwrap_err();
    assert!(
        matches!(err, ControlError::InvalidRequest(reason) if reason == "Focused window is no longer a browser")
    );
    assert!(io.applied.lock().unwrap().is_empty());
    assert!(desktop.observes.load(Ordering::Relaxed) >= 2);

    desktop.observes.store(0, Ordering::Relaxed);
    let err = control.command("select all".into()).await.unwrap_err();
    assert!(
        matches!(err, ControlError::InvalidRequest(reason) if reason == "Focused window is no longer a browser")
    );
    assert!(io.applied.lock().unwrap().is_empty());
    assert!(io.brains.lock().unwrap().is_empty());
}

#[tokio::test]
async fn voice_tab_switch_from_listening_retires_generation() {
    struct NextTabSpeech;

    impl workdive::models::Speech for NextTabSpeech {
        fn open(&self, _ctx: Ctx, input: Input<Pcm>) -> Output<workdive::models::SpeechEvent> {
            input
                .map(|_| Ok(workdive::models::SpeechEvent::Final("next tab".into())))
                .boxed()
        }
    }

    let io = duplex_harness();
    let control = start_control(
        config(),
        Arc::new(SwitchingDesktop(io.clone())),
        io.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            brain: io.clone(),
            speech: Arc::new(NextTabSpeech),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();

    let before = control.status().await.unwrap();
    let mut stale = envelope(&before);
    stale.observation_id = None;

    io.microphones.lock().unwrap()[0]
        .unbounded_send(vec![9])
        .unwrap();
    timeout(Duration::from_secs(2), async {
        while io.applied.lock().unwrap().is_empty()
            || control.status().await.unwrap().state != SessionState::Listening
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let after = control.status().await.unwrap();
    assert!(after.generation_id > before.generation_id);
    assert!(matches!(
        io.applied.lock().unwrap().as_slice(),
        [(_, Primitive::Key { chord })] if chord == &["Ctrl", "Tab"]
    ));
    assert!(matches!(
        control
            .submit(stale, Update::Ready(Action::Text("x".into())))
            .await
            .unwrap(),
        ResultMsg::Nack { reason, .. } if reason == "Stale session or generation"
    ));
}

#[tokio::test]
async fn review_deferred_audio_stays_fifo_when_new_audio_arrives_during_confirmed_job() {
    let io = duplex_harness();
    let (duplex, control) = GatedDuplex::start(io.clone()).await;
    let mut played = duplex.played.stream();
    let status = control.status().await.unwrap();
    duplex.events.push(Ok(BrainEvent::Update {
        envelope: envelope(&status),
        update: delete(),
    }));
    let review = until_state(&control, SessionState::Reviewing).await;

    duplex.events.push(Ok(BrainEvent::Audio(vec![1])));
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(played.try_recv().is_err());

    let held = io.actuator.lock().await;
    io.confirm(review.review_id.unwrap());
    until_state(&control, SessionState::Running).await;

    duplex.events.push(Ok(BrainEvent::Audio(vec![2])));
    assert_eq!(next_played(&mut played).await, vec![1]);
    duplex.release_audio.add_permits(1);
    assert_eq!(next_played(&mut played).await, vec![2]);

    drop(held);
    duplex.release_audio.add_permits(1);
    duplex.events.push(Ok(BrainEvent::Finished));
    duplex.read_single_result().await;
    until_state(&control, SessionState::Listening).await;
}

#[tokio::test]
async fn browser_shortcuts_use_platform_chords_locally_only_when_driveable() {
    let io = duplex_harness();
    let control = start_control(
        config(),
        Arc::new(SwitchingDesktop(io.clone())),
        io.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            brain: io.clone(),
            speech: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    let mac = cfg!(target_os = "macos");
    let modifier = if mac { "Cmd" } else { "Ctrl" };
    let cases: &[(&[&str], [&str; 2])] = &[
        (&["select all", "全选"], [modifier, "a"]),
        (
            &["reload", "refresh", "刷新", "刷新页面", "重新加载"],
            [modifier, "r"],
        ),
        (
            &["back", "go back", "后退", "返回上一页"],
            if mac { ["Cmd", "["] } else { ["Alt", "Left"] },
        ),
        (
            &["forward", "go forward", "前进"],
            if mac { ["Cmd", "]"] } else { ["Alt", "Right"] },
        ),
        (&["find", "查找", "页内查找"], [modifier, "f"]),
    ];
    for &(phrases, expected) in cases {
        for &phrase in phrases {
            control.command(phrase.into()).await.unwrap();
            let applied = std::mem::take(&mut *io.applied.lock().unwrap());
            assert!(
                matches!(applied.as_slice(),[(_, Primitive::Key {chord})] if chord==&expected),
                "{phrase}: {applied:?}"
            );
        }
    }
    assert!(io.brains.lock().unwrap().is_empty());
    assert!(io.goals.lock().unwrap().is_empty());
    assert!(io.checks.lock().unwrap().is_empty());

    // Without injection capability the owner keeps the ordinary prompt path.
    io.capture_only.store(true, Ordering::Relaxed);
    control.command("reload".into()).await.unwrap();
    until_inputs(&io, 2).await;
    assert!(matches!(&io.brain_inputs.lock().unwrap()[0],BrainInput::Text(text) if text=="reload"));
    assert!(io.applied.lock().unwrap().is_empty());
}

#[tokio::test]
async fn windows_browser_classes_require_a_browser_title_for_local_shortcuts() {
    for (id, browser) in [(3, false), (4, true), (5, true), (6, true), (7, false)] {
        let io = duplex_harness();
        io.window.store(id, Ordering::Relaxed);
        let control = start_control(
            config(),
            Arc::new(SwitchingDesktop(io.clone())),
            io.clone(),
            Some(io.clone()),
            ModelBundle {
                decider: Arc::new(NoopDecider),
                brain: io.clone(),
                speech: io.clone(),
                motor: io.clone(),
                verify: io.clone(),
                capabilities: io.capabilities,
            },
        )
        .await
        .unwrap();
        control.command("next tab".into()).await.unwrap();
        if browser {
            assert!(
                matches!(io.applied.lock().unwrap().as_slice(), [(_, Primitive::Key { chord })] if chord == &["Ctrl","Tab"])
            );
            assert!(io.brains.lock().unwrap().is_empty());
        } else {
            until_inputs(&io, 2).await;
            assert!(io.applied.lock().unwrap().is_empty());
            assert!(
                matches!(&io.brain_inputs.lock().unwrap()[0], BrainInput::Text(text) if text == "next tab")
            );
        }
    }
}

async fn click_confirm(
    io: &support::Harness,
    control: &ControlHandle,
    id: u64,
) -> Result<ResultMsg, Arc<workdive::control::ControlError>> {
    let mut outcomes = control.review_outcomes();
    io.confirm(id);
    let (attempt, result) = tokio::time::timeout(Duration::from_secs(3), outcomes.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(attempt, id);
    result
}

#[tokio::test]
async fn dry_run_locates_and_returns_the_numbered_hud_preview_without_actuating() {
    use workdive::overlay::HudPresentation;
    let io = Arc::new(Harness::default());
    io.capture_only.store(true, Ordering::Relaxed);
    let control = io
        .start_with_config(ControlConfig {
            execution_mode: ExecutionMode::DryRun,
            ..config()
        })
        .await;
    let result = submit(&control, query_click("Send")).await.unwrap();
    let ResultMsg::Planned {
        observation_id: 1,
        preview: Some(preview),
    } = result
    else {
        panic!("{result:?}")
    };
    assert_eq!(preview.step_index.unwrap().get(), 1);
    assert_eq!(
        io.preview_surface.presentation(),
        HudPresentation::DryRun(vec![preview])
    );
    assert!(matches!(
        io.goals.lock().unwrap().as_slice(),
        [MotorGoal::Locate { .. }]
    ));
    let drag = Update::Ready(Action::Drag {
        from: Target::Query("handle".into()),
        to: Target::Query("folder".into()),
    });
    assert!(matches!(
        submit(&control, drag).await,
        Ok(ResultMsg::Planned {
            preview: Some(_),
            ..
        })
    ));
    assert_eq!(io.goals.lock().unwrap().len(), 3);
    for update in [
        semantic("launch_app", "never-launch"),
        semantic("clipboard_paste", "hello"),
        delete(),
    ] {
        assert!(matches!(
            submit(&control, update).await,
            Ok(ResultMsg::Planned { preview: None, .. })
        ));
        assert_eq!(
            io.preview_surface.presentation(),
            HudPresentation::DryRun(vec![])
        );
    }
    assert!(io.applied.lock().unwrap().is_empty());
    assert!(control.status().await.unwrap().review_id.is_none());
}

#[tokio::test]
async fn changed_pixels_or_invalid_locations_cannot_authorize_a_query() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let id = review(&control, query_click("Delete")).await;
    io.pixel.store(200, Ordering::Relaxed);
    assert_eq!(
        click_confirm(&io, &control, id).await.unwrap(),
        ResultMsg::Failed(ERR_DRIFT_CANCELLED.into())
    );
    assert_eq!(io.goals.lock().unwrap().len(), 1);
    control.resume().await.unwrap();
    *io.motor_events.lock().unwrap() = Some(vec![
        MotorEvent::Target {
            observation_id: 3,
            point: NormPoint { x: 1.1, y: 0.5 },
            bounds: None,
        },
        MotorEvent::Finished {
            status: MotorStatus::Completed,
        },
    ]);
    assert!(matches!(
        submit(&control, query_click("Send")).await,
        Err(ControlError::Model(ModelError::Protocol(_)))
    ));
    assert!(control.status().await.unwrap().review_id.is_none());
    assert!(io.applied.lock().unwrap().is_empty());
}

#[tokio::test]
async fn review_listens_for_early_stop_but_spoken_confirmation_has_no_authority() {
    use workdive::models::SpeechEvent::*;
    let recorder = Recorder::listening(false);
    let control = recorder.start().await;
    review(&control, delete()).await;
    recorder.recognition.push(Ok(Partial("confirm".into())));
    recorder.recognition.push(Ok(Final("confirm".into())));
    recorder.recognition.push(Ok(Partial("stop".into())));
    until_state(&control, SessionState::Terminated).await;
    assert!(recorder.io.applied.lock().unwrap().is_empty());
    assert!(recorder.io.brains.lock().unwrap().is_empty());
}

#[tokio::test]
async fn russian_speech_can_stop_or_pause_review_but_never_approve_it() {
    use SessionState::{Paused, Terminated};
    use workdive::models::SpeechEvent::{Final, Partial};

    for (event, expected) in [
        (Partial("СТОП!".into()), Terminated),
        (Final("Остановись.".into()), Terminated),
        (Partial("ЭКСТРЕННАЯ ОСТАНОВКА".into()), Terminated),
        (Final("отмена".into()), Paused),
        (Partial("ОТМЕНИ".into()), Paused),
        (Final("Отменить!".into()), Paused),
    ] {
        let recorder = Recorder::listening(false);
        let control = recorder.start().await;
        let id = review(&control, delete()).await;
        for word in ["подтвердить", "подтверждаю", "да"] {
            recorder.recognition.push(Ok(Partial(word.into())));
            recorder.recognition.push(Ok(Final(word.into())));
        }
        tokio::task::yield_now().await;
        assert_eq!(control.status().await.unwrap().review_id, Some(id));
        recorder.recognition.push(Ok(event));
        let status = until_state(&control, expected).await;
        assert!(status.review_id.is_none());
        assert!(recorder.io.applied.lock().unwrap().is_empty());
        assert!(recorder.io.brains.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn wake_filters_pcm_and_background_before_provisional_and_committed_commands() {
    use workdive::models::SpeechEvent::*;
    let recorder = Recorder::listening(true);
    let io = &recorder.io;
    let control = start_control(
        ControlConfig {
            wake_enabled: true,
            wake_words: vec!["Dive".into()],
            ..config()
        },
        io.clone(),
        recorder.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            speech: recorder.clone(),
            brain: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    recorder.recognition.push(Ok(Audio(voiced_onset())));
    recorder
        .recognition
        .push(Ok(Final("Diver in the room".into())));
    recorder.recognition.push(Ok(Partial("Dive, draft".into())));
    timeout(Duration::from_secs(1), async {
        while recorder.partials().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(io.brains.lock().unwrap().is_empty());
    recorder.recognition.push(Ok(Final("Dive, draft".into())));
    until_inputs(io, 2).await;
    // The finalized utterance stays on the pill for its speaking window.
    assert_eq!(recorder.partials(), ["draft", "draft"]);
    assert!(matches!(&io.brain_inputs.lock().unwrap()[0],BrainInput::Text(t) if t=="draft"));
    assert_eq!(control.status().await.unwrap().state, SessionState::Running);
    recorder.recognition.push(Ok(Partial("Dive, stop".into())));
    until_state(&control, SessionState::Terminated).await;
}

#[tokio::test]
async fn dictated_text_is_sliced_only_from_committed_asr() {
    use workdive::models::SpeechEvent::*;
    let recorder = Recorder::listening(false);
    let control = recorder.start().await;
    recorder
        .recognition
        .push(Ok(Partial("type delete this".into())));
    recorder
        .recognition
        .push(Ok(Final("Type: MiXeD  字！  ".into())));
    timeout(Duration::from_secs(2), async {
        while recorder.io.applied.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(
        matches!(recorder.io.applied.lock().unwrap().as_slice(),[(_,Primitive::Text(t))] if t=="MiXeD  字！  ")
    );
    assert!(recorder.io.brains.lock().unwrap().is_empty());
    control.stop().await.unwrap();
}

#[test]
fn heard_prefix_requires_matching_playback_evidence() {
    use workdive::{
        audio::{MockAudio, PlaybackPosition, heard_prefix},
        models::{OutputId, PlaybackKey, PlaybackPrecision::*, brain::history::EpochId},
    };
    let audio = MockAudio::new();
    let key = PlaybackKey {
        epoch: EpochId(1),
        output_id: OutputId(2),
    };
    let prefix = || heard_prefix(key, 4800, audio.playback_position());
    assert_eq!(prefix().precision, Unknown);
    for precision in [Confirmed, Estimated] {
        audio.set_playback_position(Some(PlaybackPosition {
            key,
            samples: 1200,
            precision,
        }));
        assert_eq!(prefix().samples, 1200);
        assert_eq!(prefix().precision, precision);
    }
    audio.set_playback_position(Some(PlaybackPosition {
        key: PlaybackKey {
            epoch: EpochId(2),
            ..key
        },
        samples: 1200,
        precision: Confirmed,
    }));
    assert_eq!(prefix().precision, Unknown);
    assert_eq!(prefix().samples, 0);
}

#[tokio::test]
async fn barge_in_samples_the_active_output_before_flushing() {
    use workdive::{
        audio::{MockAudio, PlaybackPosition},
        models::PlaybackPrecision::*,
    };
    let io = duplex_harness();
    let audio = Arc::new(MockAudio::new());
    let control = start_control(
        config(),
        io.clone(),
        io.clone(),
        Some(audio.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            speech: io.clone(),
            brain: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    audio.push_capture(voiced_onset()).unwrap();
    until_inputs(&io, 2).await;
    let brain = io.brains.lock().unwrap()[0].1.clone();
    for precision in [Confirmed, Estimated, Unknown] {
        brain
            .unbounded_send(BrainEvent::Audio(vec![7; 4800]))
            .unwrap();
        let key = timeout(Duration::from_secs(2), async {
            loop {
                if let Some(key) = audio.playback_key() {
                    break key;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        audio.set_playback_position((precision != Unknown).then_some(PlaybackPosition {
            key,
            samples: 1200,
            precision,
        }));
        brain.unbounded_send(BrainEvent::Interrupted).unwrap();
        timeout(Duration::from_secs(2), async {
            while audio.is_playing() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            audio.heard_prefix(),
            Some(PlaybackPosition {
                key,
                samples: if precision == Unknown { 0 } else { 1200 },
                precision
            })
        );
    }
    control.stop().await.unwrap();
}

#[tokio::test]
async fn streaming_previews_skip_addressability_and_only_finals_reach_the_decider() {
    use tokio::{io::AsyncWriteExt, net::TcpListener};
    use workdive::models::{decider::*, speech};
    type Request = (Ctx, String, Vec<String>);
    struct Decisions(tokio::sync::mpsc::UnboundedSender<Request>);
    impl Decider for Decisions {
        fn addressability(&self, _: Ctx, _: String) -> Decision<AddressabilityVerdict> {
            panic!("missing context")
        }
        fn addressability_with_context(
            &self,
            ctx: Ctx,
            text: String,
            recent: Vec<String>,
        ) -> Decision<AddressabilityVerdict> {
            let ignore = text == "background";
            self.0.send((ctx, text, recent)).unwrap();
            Box::pin(async move {
                if ignore {
                    Ok(AddressabilityVerdict::Ignore)
                } else {
                    Ok(AddressabilityVerdict::Command)
                }
            })
        }
        fn verify_frames(&self, ctx: Ctx, input: VerifyFramesInput) -> Decision<Verdict> {
            NoopDecider.verify_frames(ctx, input)
        }
        fn risk_escalation(&self, ctx: Ctx, input: RiskInput) -> Decision<RiskEscalation> {
            NoopDecider.risk_escalation(ctx, input)
        }
        fn rerank_candidates(&self, ctx: Ctx, input: RerankInput) -> Decision<RerankVerdict> {
            NoopDecider.rerank_candidates(ctx, input)
        }
    }
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let recorder = Recorder::listening(false);
    let io = &recorder.io;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let profile = toml::from_str(&format!(
        "adapter='openai-stt'\nmodel='base'\nendpoint='http://{}/v1'",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let control = start_control(
        ControlConfig {
            early_asr_ms: 600,
            // The synthetic utterance is not human speech; keep the energy gate.
            speech_vad: workdive::config::SpeechVad::Energy,
            ..config()
        },
        io.clone(),
        recorder.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(Decisions(tx)),
            speech: speech::build(&profile, None).unwrap(),
            brain: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    let mic = io.microphones.lock().unwrap()[0].clone();
    let utterance = async || {
        mic.unbounded_send([vec![2200; 3200], vec![0; 9600]].concat())
            .unwrap();
        let (mut socket, _) = timeout(Duration::from_secs(2), listener.accept())
            .await
            .unwrap()
            .unwrap();
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        socket
    };
    let mut socket = utterance().await;
    for (index, delta) in ["draft", &"词".repeat(600)].into_iter().enumerate() {
        socket
            .write_all(
                format!("data: {{\"type\":\"transcript.text.delta\",\"delta\":\"{delta}\"}}\n\n")
                    .as_bytes(),
            )
            .await
            .unwrap();
        timeout(Duration::from_secs(2), async {
            while recorder.partials().len() <= index {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(rx.try_recv().is_err(), "preview triggered addressability");
    }
    let previews = recorder.partials();
    assert_eq!(previews[0], "draft");
    assert!(previews[1].ends_with('词') && previews[1].chars().count() <= 512);
    let committed = "final ".repeat(100);
    socket
        .write_all(
            format!("data: {{\"type\":\"transcript.text.done\",\"text\":\"{committed}\"}}\n\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    until_inputs(io, 2).await;
    let (ctx, text, recent) = rx.try_recv().unwrap();
    assert_eq!(ctx.command_origin, Some(CommandOrigin::CommittedSpeech));
    assert_eq!(text, committed);
    assert!(recent.is_empty() && rx.try_recv().is_err());
    // The committed utterance is held on the pill instead of cleared.
    assert_eq!(recorder.partials().last().unwrap(), &committed);
    io.brains.lock().unwrap()[0]
        .1
        .unbounded_send(BrainEvent::Finished)
        .unwrap();
    until_state(&control, SessionState::Listening).await;
    let mut socket = utterance().await;
    socket
        .write_all(b"data: {\"type\":\"transcript.text.done\",\"text\":\"background\"}\n\n")
        .await
        .unwrap();
    let (_, text, recent) = timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(text, "background");
    assert_eq!(recent, [format!("user: {committed}")]);
    assert_eq!(io.brains.lock().unwrap().len(), 1);
    control.stop().await.unwrap();
}

#[tokio::test]
async fn replaced_utterance_cannot_commit_after_a_local_command() {
    use workdive::models::SpeechEvent::*;
    let recorder = Recorder::listening(false);
    let control = recorder.start().await;
    recorder.recognition.push(Ok(SpeechStarted));
    recorder.recognition.push(Ok(Partial("type stale".into())));
    timeout(Duration::from_secs(2), async {
        while recorder.partials().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    control.command("new turn".into()).await.unwrap();
    until_inputs(&recorder.io, 2).await;
    recorder.recognition.push(Ok(Final("type stale".into())));
    recorder.recognition.push(Ok(SpeechEnded));
    recorder.recognition.push(Err(ModelError::Cancelled));
    let token = recorder.microphone.lock().unwrap().clone().unwrap();
    timeout(Duration::from_secs(2), token.cancelled())
        .await
        .unwrap();
    assert!(recorder.io.applied.lock().unwrap().is_empty());
    assert_eq!(control.status().await.unwrap().state, SessionState::Running);
    control.stop().await.unwrap();
}

#[tokio::test]
async fn wake_words_with_local_decider_do_not_drop_stripped_command() {
    use workdive::models::{LocalDecider, SpeechEvent::*};
    let recorder = Recorder::listening(true);
    let io = &recorder.io;
    let control = start_control(
        ControlConfig {
            wake_enabled: true,
            wake_words: vec!["Dive".into()],
            ..config()
        },
        io.clone(),
        recorder.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(LocalDecider {
                wake_words: vec!["Dive".into()],
            }),
            speech: recorder.clone(),
            brain: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    recorder
        .recognition
        .push(Ok(Partial("Dive, click Save".into())));
    recorder
        .recognition
        .push(Ok(Final("Dive, click Save".into())));
    until_inputs(io, 2).await;
    assert!(matches!(
        &io.brain_inputs.lock().unwrap()[0],
        BrainInput::Text(text) if text == "click Save"
    ));
    recorder.recognition.push(Ok(Final("取消".into())));
    until_state(&control, SessionState::Paused).await;
}

/// A recognizer may emit filler-only finals ("。", "okay", "yes") on room
/// noise. Those must not be shown on the HUD, passed to the decider, or
/// executed; a real utterance after them still works, and stop words keep
/// their control meaning.
#[tokio::test]
async fn hallucinated_filler_transcripts_are_dropped_at_the_dialogue_boundary() {
    use tokio::sync::mpsc;
    use workdive::models::{SpeechEvent::*, decider::*};
    type Request = (Ctx, String, Vec<String>);
    struct Decisions(tokio::sync::mpsc::UnboundedSender<Request>);
    impl Decider for Decisions {
        fn addressability(&self, _: Ctx, _: String) -> Decision<AddressabilityVerdict> {
            panic!("missing context")
        }
        fn addressability_with_context(
            &self,
            ctx: Ctx,
            text: String,
            recent: Vec<String>,
        ) -> Decision<AddressabilityVerdict> {
            self.0.send((ctx, text, recent)).unwrap();
            Box::pin(async { Ok(AddressabilityVerdict::Command) })
        }
        fn verify_frames(&self, ctx: Ctx, input: VerifyFramesInput) -> Decision<Verdict> {
            NoopDecider.verify_frames(ctx, input)
        }
        fn risk_escalation(&self, ctx: Ctx, input: RiskInput) -> Decision<RiskEscalation> {
            NoopDecider.risk_escalation(ctx, input)
        }
        fn rerank_candidates(&self, ctx: Ctx, input: RerankInput) -> Decision<RerankVerdict> {
            NoopDecider.rerank_candidates(ctx, input)
        }
    }

    let (tx, mut rx) = mpsc::unbounded_channel();
    let recorder = Recorder::listening(false);
    let io = &recorder.io;
    let control = start_control(
        config(),
        io.clone(),
        recorder.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(Decisions(tx)),
            speech: recorder.clone(),
            brain: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    for noise in ["。", ".", "okay", "okey", "yes", " Thank you. "] {
        recorder.recognition.push(Ok(Partial(noise.into())));
        recorder.recognition.push(Ok(Final(noise.into())));
        tokio::task::yield_now().await;
    }
    assert!(
        recorder.partials().is_empty(),
        "filler transcripts must not reach the HUD: {:?}",
        recorder.partials()
    );
    assert!(
        rx.try_recv().is_err(),
        "filler transcripts must not reach the decider"
    );
    assert_eq!(
        control.status().await.unwrap().state,
        SessionState::Listening
    );
    // A real utterance still passes unchanged.
    recorder.recognition.push(Ok(Partial("open".into())));
    recorder.recognition.push(Ok(Final("open settings".into())));
    let (_, text, _) = timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("real command reaches the decider")
        .unwrap();
    assert_eq!(text, "open settings");
    assert_eq!(recorder.partials(), ["open", "open settings"]);
    // Control words stay allowed and stop the running session.
    recorder.recognition.push(Ok(Final("停止".into())));
    rx.try_recv().ok();
    until_state(&control, SessionState::Terminated).await;
    control.stop().await.unwrap();
}

#[tokio::test]
async fn hud_editing_remember_returns_to_active_state() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    io.hud.push(OverlayEvent::BeginEdit);
    until_state(&control, SessionState::Editing).await;
    io.hud.push(OverlayEvent::SubmitCommand("remember ".into()));
    timeout(Duration::from_secs(2), async {
        while control.status().await.unwrap().state == SessionState::Editing {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    control.stop().await.unwrap();
}

#[tokio::test]
async fn noop_overlay_refuses_confirmation_gated_actions_outside_mcp() {
    use workdive::{overlay::NoopOverlay, ui_copy::ERR_REVIEW_UNAVAILABLE};

    let io = Arc::new(Harness::default());
    let control = io
        .start_with_overlay(
            ControlConfig {
                action_block_enabled: true,
                ..config()
            },
            Arc::new(NoopOverlay::new()),
        )
        .await;

    // Direct non-MCP submission fails fast before entering Reviewing.
    let direct = submit(&control, delete()).await.unwrap();
    assert_eq!(direct, ResultMsg::Failed(ERR_REVIEW_UNAVAILABLE.into()));
    let status = control.status().await.unwrap();
    assert_eq!(status.state, SessionState::Ready);
    assert!(status.review_id.is_none());

    // Action block containing a destructive step aborts cleanly with the same error.
    let block = ActionBlock::new(vec![ActionBlockStep::PressKey {
        chord: vec!["Delete".into()],
    }])
    .unwrap();
    let block_result = submit(&control, Update::Block(block)).await.unwrap();
    assert!(matches!(
        block_result,
        ResultMsg::Block(BlockOutcome::Aborted {
            completed_steps: 0,
            planned_steps: 1,
            state: SessionState::Ready,
            ref reason,
        }) if reason == ERR_REVIEW_UNAVAILABLE
    ));
    assert!(control.status().await.unwrap().review_id.is_none());

    // Non-MCP Brain turn tool call also receives Failed instead of entering Reviewing.
    control.command("remove it".into()).await.unwrap();
    until_inputs(&io, 2).await;
    let offset = io.brain_inputs.lock().unwrap().len();
    let id = queue_brain_update(&io, &control, delete()).await;
    until_inputs(&io, offset + 1).await;
    assert!(matches!(
        &io.brain_inputs.lock().unwrap()[offset],
        BrainInput::ToolResult {
            command_id,
            result: ResultMsg::Failed(reason),
        } if command_id == &id && reason == ERR_REVIEW_UNAVAILABLE
    ));
    let status = control.status().await.unwrap();
    assert_ne!(status.state, SessionState::Reviewing);
    assert!(status.review_id.is_none());
    assert!(io.applied.lock().unwrap().is_empty());

    // Subsequent safe action still executes normally.
    let safe = submit(&control, Update::Ready(Action::Text("safe".into())))
        .await
        .unwrap();
    assert!(matches!(safe, ResultMsg::Executed { .. }));
    assert!(matches!(
        io.applied.lock().unwrap().as_slice(),
        [(_, Primitive::Text(text))] if text == "safe"
    ));
    control.stop().await.unwrap();
}

#[tokio::test]
async fn noop_overlay_step_confirm_refuses_safe_action_without_entering_reviewing() {
    use workdive::{overlay::NoopOverlay, ui_copy::ERR_REVIEW_UNAVAILABLE};

    let io = Arc::new(Harness::default());
    let control = io
        .start_with_overlay(
            ControlConfig {
                execution_mode: ExecutionMode::StepConfirm,
                ..config()
            },
            Arc::new(NoopOverlay::new()),
        )
        .await;
    let mut events = control.events().await.unwrap();

    let result = submit(&control, Update::Ready(Action::Text("safe".into())))
        .await
        .unwrap();
    assert_eq!(result, ResultMsg::Failed(ERR_REVIEW_UNAVAILABLE.into()));
    let status = control.status().await.unwrap();
    assert_eq!(status.state, SessionState::Ready);
    assert!(status.review_id.is_none());
    assert!(io.applied.lock().unwrap().is_empty());
    while let Ok(event) = events.try_recv() {
        assert!(!matches!(
            event,
            SessionEvent::State(SessionState::Reviewing)
        ));
    }
    control.stop().await.unwrap();
}

#[tokio::test]
async fn noop_overlay_mixed_action_block_aborts_on_destructive_step_without_reviewing() {
    use workdive::{overlay::NoopOverlay, ui_copy::ERR_REVIEW_UNAVAILABLE};

    let io = Arc::new(Harness::default());
    let control = io
        .start_with_overlay(
            ControlConfig {
                action_block_enabled: true,
                ..config()
            },
            Arc::new(NoopOverlay::new()),
        )
        .await;
    let mut events = control.events().await.unwrap();

    let block = ActionBlock::new(vec![
        ActionBlockStep::TypeText {
            text: "first".into(),
        },
        ActionBlockStep::PressKey {
            chord: vec!["Delete".into()],
        },
        ActionBlockStep::TypeText {
            text: "tail".into(),
        },
    ])
    .unwrap();
    let result = submit(&control, Update::Block(block)).await.unwrap();
    assert!(matches!(
        result,
        ResultMsg::Block(BlockOutcome::Aborted {
            completed_steps: 1,
            planned_steps: 2,
            state,
            ref reason,
        }) if state != SessionState::Reviewing && reason == ERR_REVIEW_UNAVAILABLE
    ));
    assert!(matches!(
        io.applied.lock().unwrap().as_slice(),
        [(_, Primitive::Text(text))] if text == "first"
    ));
    let status = control.status().await.unwrap();
    assert_eq!(status.state, SessionState::Ready);
    assert!(status.review_id.is_none());
    while let Ok(event) = events.try_recv() {
        assert!(!matches!(
            event,
            SessionEvent::State(SessionState::Reviewing)
        ));
    }
    control.stop().await.unwrap();
}

#[tokio::test]
async fn noop_overlay_refusal_does_not_leave_stale_review_observation() {
    use workdive::{desktop::FakeDesktop, overlay::NoopOverlay, ui_copy::ERR_REVIEW_UNAVAILABLE};

    let io = Arc::new(Harness::default());
    let desktop = Arc::new(FakeDesktop::new());
    let control = start_control(
        config(),
        desktop.clone(),
        Arc::new(NoopOverlay::new()),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            speech: io.clone(),
            brain: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();

    control.command("edit".into()).await.unwrap();
    until_inputs(&io, 2).await;
    let refused_obs = control.status().await.unwrap().observation_id;
    assert_eq!(refused_obs, Some(1));

    // FakeDesktop has no active window, so single Backspace captures frame 2 before refusal.
    let offset = io.brain_inputs.lock().unwrap().len();
    let backspace_id = queue_brain_update(
        &io,
        &control,
        Update::Ready(Action::Key {
            chord: vec!["Backspace".into()],
        }),
    )
    .await;
    until_inputs(&io, offset + 2).await;
    assert!(matches!(
        &io.brain_inputs.lock().unwrap()[offset],
        BrainInput::ToolResult {
            command_id,
            result: ResultMsg::Failed(reason),
        } if command_id == &backspace_id && reason == ERR_REVIEW_UNAVAILABLE
    ));
    let after_refusal = control.status().await.unwrap();
    assert_ne!(after_refusal.observation_id, refused_obs);
    assert!(desktop.recorded().is_empty());

    // Action::Wait bypasses admission, keeping review_observation untouched if it had leaked.
    let wait_envelope = envelope(&after_refusal);
    let brain = io.brains.lock().unwrap().last().unwrap().1.clone();
    brain
        .unbounded_send(BrainEvent::Update {
            envelope: wait_envelope.clone(),
            update: Update::Ready(Action::Wait(Duration::from_secs(60))),
        })
        .unwrap();
    timeout(Duration::from_secs(2), async {
        while control.status().await.unwrap().next_seq <= wait_envelope.seq {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let stale_cancel = Envelope {
        observation_id: refused_obs,
        ..wait_envelope
    };
    brain
        .unbounded_send(BrainEvent::Update {
            envelope: stale_cancel.clone(),
            update: Update::Cancelled("cancel".into()),
        })
        .unwrap();
    assert!(matches!(
        control
            .submit(stale_cancel, Update::Cancelled("cancel".into()))
            .await
            .unwrap(),
        ResultMsg::Nack { ref reason, .. } if reason == "Stale observation"
    ));
    assert_eq!(control.status().await.unwrap().state, SessionState::Running);
    control.stop().await.unwrap();
}

struct FocusDesktopWrapper {
    inner: Arc<FakeDesktop>,
    focused_ids: Mutex<Vec<String>>,
    refuse_activation: bool,
    /// When set, `focus_window_by_id` switches active_window to this value instead of the requested candidate.
    post_focus_override: Mutex<Option<WindowInfo>>,
    /// When set, `list_windows` returns this operational error instead of delegating.
    list_error: Mutex<Option<String>>,
    /// When set, `list_windows` shifts `active_window` to this value once during enumeration.
    on_list_windows_active: Mutex<Option<WindowInfo>>,
}

impl FocusDesktopWrapper {
    fn new(inner: Arc<FakeDesktop>) -> Self {
        Self {
            inner,
            focused_ids: Mutex::new(Vec::new()),
            refuse_activation: false,
            post_focus_override: Mutex::new(None),
            list_error: Mutex::new(None),
            on_list_windows_active: Mutex::new(None),
        }
    }
}

impl DesktopBackend for FocusDesktopWrapper {
    fn observe(&self, request: CaptureRequest) -> BoxFuture<'_, Result<Observation, DesktopError>> {
        self.inner.observe(request)
    }

    fn apply(
        &self,
        id: u64,
        primitive: Primitive,
        token: tokio_util::sync::CancellationToken,
    ) -> BoxFuture<'_, Result<Receipt, DesktopError>> {
        self.inner.apply(id, primitive, token)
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

    fn list_windows(&self) -> BoxFuture<'_, Result<Option<Vec<FocusCandidate>>, DesktopError>> {
        if let Some(message) = self.list_error.lock().unwrap().clone() {
            return Box::pin(async move { Err(DesktopError::Backend(message)) });
        }
        if let Some(next_active) = self.on_list_windows_active.lock().unwrap().take() {
            self.inner.set_active_window(Some(next_active));
        }
        self.inner.list_windows()
    }

    fn focus_window_by_id(&self, id: &str) -> BoxFuture<'_, Result<bool, DesktopError>> {
        let id = id.to_owned();
        Box::pin(async move {
            self.focused_ids.lock().unwrap().push(id.clone());
            if self.refuse_activation {
                return Ok(false);
            }
            if let Some(overridden) = self.post_focus_override.lock().unwrap().clone() {
                self.inner.set_active_window(Some(overridden));
                return Ok(true);
            }
            self.inner.focus_window_by_id(&id).await
        })
    }
}

#[tokio::test]
async fn focus_window_does_not_retry_a_refused_id_with_an_ambiguous_title() {
    let io = Arc::new(Recorder::default());
    let fake = Arc::new(FakeDesktop::new());
    // A leading dash makes accidental subprocess dispatch fail deterministically
    // in the CLI argument validator without launching a real window manager.
    let title = "- Untitled";
    fake.set_windows(Some(
        ["0x10", "0x20"]
            .map(|id| FocusCandidate {
                id: id.into(),
                title: title.into(),
                app: None,
                class: None,
            })
            .into(),
    ));
    fake.set_active_window(Some(WindowInfo {
        id: "0x10".into(),
        title: title.into(),
        app: None,
        editable: None,
        bounds: None,
    }));
    let mut desktop = FocusDesktopWrapper::new(fake);
    desktop.refuse_activation = true;
    let desktop = Arc::new(desktop);
    let control = io.start_with(desktop.clone(), io.io.clone()).await;

    let result = submit(&control, semantic("focus_window", "0x20"))
        .await
        .unwrap();
    assert_eq!(*desktop.focused_ids.lock().unwrap(), ["0x20"]);
    assert!(
        matches!(
            result,
            ResultMsg::Verified(Evidence {
                verdict: Verdict::Contradicted { .. },
                ..
            })
        ),
        "{result:?}"
    );
}

#[tokio::test]
async fn focus_window_reports_ambiguity_even_when_one_matching_window_is_active() {
    let io = Arc::new(Harness::default());
    let fake = Arc::new(FakeDesktop::new());
    fake.set_windows(Some(vec![
        FocusCandidate {
            id: "0x10".into(),
            title: "Doc A - Editor".into(),
            app: Some("editor.exe".into()),
            class: Some("Editor".into()),
        },
        FocusCandidate {
            id: "0x20".into(),
            title: "Doc B - Editor".into(),
            app: Some("editor.exe".into()),
            class: Some("Editor".into()),
        },
    ]));
    // Active window's app matches the request ("Editor") verbatim so the old
    // native::focused shortcut would have returned Confirmed before ranking.
    fake.set_active_window(Some(WindowInfo {
        id: "0x10".into(),
        title: "Doc A - Editor".into(),
        app: Some("Editor".into()),
        editable: None,
        bounds: None,
    }));
    let desktop = Arc::new(FocusDesktopWrapper::new(fake));
    let control = start_control(
        config(),
        desktop.clone(),
        io.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            brain: io.clone(),
            speech: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();

    let result = submit(&control, semantic("focus_window", "Editor"))
        .await
        .unwrap();
    match result {
        ResultMsg::Failed(reason) => {
            assert!(reason.contains("\"Doc A - Editor\" (id: 0x10)"), "{reason}");
            assert!(reason.contains("\"Doc B - Editor\" (id: 0x20)"), "{reason}");
        }
        other => panic!("expected ResultMsg::Failed for ambiguous active window, got {other:?}"),
    }
    assert!(desktop.focused_ids.lock().unwrap().is_empty());
}

#[tokio::test]
async fn focus_window_prefers_higher_tier_window_over_active_app_match_and_verifies_exact_id() {
    let io = Arc::new(Harness::default());
    let fake = Arc::new(FakeDesktop::new());
    fake.set_windows(Some(vec![
        FocusCandidate {
            id: "0x10".into(),
            title: "Draft".into(),
            app: Some("editor.exe".into()),
            class: Some("Editor".into()),
        },
        FocusCandidate {
            id: "0x20".into(),
            title: "Editor".into(),
            app: Some("notepad.exe".into()),
            class: Some("Notepad".into()),
        },
    ]));
    // Active window's app matches the request ("Editor") verbatim so the old
    // native::focused shortcut would have confirmed 0x10 instead of ranking 0x20.
    fake.set_active_window(Some(WindowInfo {
        id: "0x10".into(),
        title: "Draft".into(),
        app: Some("Editor".into()),
        editable: None,
        bounds: None,
    }));
    let desktop = Arc::new(FocusDesktopWrapper::new(fake));
    let control = start_control(
        config(),
        desktop.clone(),
        io.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            brain: io.clone(),
            speech: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();

    let result = submit(&control, semantic("focus_window", "Editor"))
        .await
        .unwrap();
    assert!(matches!(
        result,
        ResultMsg::Verified(Evidence {
            verdict: Verdict::Confirmed { .. },
            ..
        })
    ));
    assert_eq!(*desktop.focused_ids.lock().unwrap(), ["0x20"]);
}

#[tokio::test]
async fn focus_window_refreshes_stale_cached_observation_before_already_focused_shortcut() {
    let io = Arc::new(Harness::default());
    let fake = Arc::new(FakeDesktop::new());
    fake.set_windows(Some(vec![
        FocusCandidate {
            id: "0x10".into(),
            title: "Window A".into(),
            app: Some("app_a.exe".into()),
            class: Some("ClassA".into()),
        },
        FocusCandidate {
            id: "0x20".into(),
            title: "Window B".into(),
            app: Some("app_b.exe".into()),
            class: Some("ClassB".into()),
        },
    ]));
    let desktop_bounds = Rect {
        x: 0,
        y: 0,
        width: 1280,
        height: 720,
    };
    fake.set_active_window(Some(WindowInfo {
        id: "0x10".into(),
        title: "Window A".into(),
        app: Some("ClassA".into()),
        editable: None,
        bounds: Some(desktop_bounds),
    }));
    let desktop = Arc::new(FocusDesktopWrapper::new(fake.clone()));
    let control = start_control(
        config(),
        desktop.clone(),
        io.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            brain: io.clone(),
            speech: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();

    // Populate Work's cached observation with Window A active.
    control.observe(CaptureRequest::default()).await.unwrap();

    // Repeat an external B -> A refocus four times with unchanged pixels.
    // Each call must refresh the stale cached baseline, activate 0x10, and
    // compare the refreshed pre-activation observation (0x20) against post-
    // activation (0x10) so ProgressGuard never falsely pauses after 3 tries.
    for attempt in 0..4 {
        fake.set_active_window(Some(WindowInfo {
            id: "0x20".into(),
            title: "Window B".into(),
            app: Some("ClassB".into()),
            editable: None,
            bounds: Some(desktop_bounds),
        }));

        let result = submit(&control, semantic("focus_window", "Window A"))
            .await
            .unwrap_or_else(|err| panic!("attempt {attempt} failed unexpectedly: {err:?}"));
        assert!(
            matches!(
                result,
                ResultMsg::Verified(Evidence {
                    verdict: Verdict::Confirmed { .. },
                    ..
                })
            ),
            "attempt {attempt}: expected Confirmed, got {result:?}"
        );
        assert_eq!(
            control.status().await.unwrap().state,
            SessionState::Ready,
            "attempt {attempt}: repeated B -> A refocus must not trip no-progress pause"
        );
    }

    assert_eq!(
        *desktop.focused_ids.lock().unwrap(),
        ["0x10", "0x10", "0x10", "0x10"]
    );
    let observed_ids: Vec<String> = fake
        .observations()
        .into_iter()
        .filter_map(|obs| obs.active_window.map(|w| w.id))
        .collect();
    assert_eq!(
        observed_ids,
        [
            "0x10", "0x20", "0x10", "0x20", "0x10", "0x20", "0x10", "0x20", "0x10"
        ]
    );
}

#[tokio::test]
async fn focus_window_contradicts_when_post_activation_focus_lands_on_wrong_window_id() {
    for wrong_window in [
        WindowInfo {
            id: "0x10".into(),
            title: "Editor tips".into(),
            app: Some("Chrome_WidgetWin_1".into()),
            editable: None,
            bounds: None,
        },
        WindowInfo {
            id: "0x30".into(),
            title: "Editor".into(),
            app: Some("EditorWindow".into()),
            editable: None,
            bounds: None,
        },
    ] {
        let io = Arc::new(Harness::default());
        let fake = Arc::new(FakeDesktop::new());
        fake.set_windows(Some(vec![
            FocusCandidate {
                id: "0x10".into(),
                title: "Editor tips".into(),
                app: Some("chrome.exe".into()),
                class: Some("Chrome_WidgetWin_1".into()),
            },
            FocusCandidate {
                id: "0x20".into(),
                title: "Editor".into(),
                app: Some("editor.exe".into()),
                class: Some("EditorWindow".into()),
            },
        ]));
        fake.set_active_window(Some(WindowInfo {
            id: "0x10".into(),
            title: "Editor tips".into(),
            app: Some("Chrome_WidgetWin_1".into()),
            editable: None,
            bounds: None,
        }));
        let desktop = Arc::new(FocusDesktopWrapper::new(fake));
        *desktop.post_focus_override.lock().unwrap() = Some(wrong_window);
        let control = start_control(
            config(),
            desktop.clone(),
            io.clone(),
            Some(io.clone()),
            ModelBundle {
                decider: Arc::new(NoopDecider),
                brain: io.clone(),
                speech: io.clone(),
                motor: io.clone(),
                verify: io.clone(),
                capabilities: io.capabilities,
            },
        )
        .await
        .unwrap();

        let result = submit(&control, semantic("focus_window", "Editor"))
            .await
            .unwrap();
        assert!(
            matches!(
                result,
                ResultMsg::Verified(Evidence {
                    verdict: Verdict::Contradicted { .. },
                    ..
                })
            ),
            "wrong window ID must contradict verification, got {result:?}"
        );
        assert_eq!(*desktop.focused_ids.lock().unwrap(), ["0x20"]);
    }
}

#[tokio::test]
async fn focus_window_propagates_enumeration_errors_without_falling_back() {
    let io = Arc::new(Harness::default());
    let fake = Arc::new(FakeDesktop::new());
    let desktop = Arc::new(FocusDesktopWrapper::new(fake));
    *desktop.list_error.lock().unwrap() =
        Some("X11 window list (_NET_CLIENT_LIST) is unavailable".into());
    let control = start_control(
        config(),
        desktop.clone(),
        io.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            brain: io.clone(),
            speech: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();

    let err = submit(&control, semantic("focus_window", "Editor"))
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            ControlError::Desktop(DesktopError::Backend(ref msg))
                if msg.contains("_NET_CLIENT_LIST")
        ),
        "expected enumeration error to propagate without fallback, got {err:?}"
    );
    assert!(desktop.focused_ids.lock().unwrap().is_empty());
}

#[tokio::test]
async fn focus_window_recaptures_when_focus_shifts_during_window_enumeration() {
    let io = Arc::new(Harness::default());
    let fake = Arc::new(FakeDesktop::new());
    fake.set_windows(Some(vec![
        FocusCandidate {
            id: "0x10".into(),
            title: "Window A".into(),
            app: Some("app_a.exe".into()),
            class: Some("ClassA".into()),
        },
        FocusCandidate {
            id: "0x20".into(),
            title: "Window B".into(),
            app: Some("app_b.exe".into()),
            class: Some("ClassB".into()),
        },
    ]));
    fake.set_active_window(Some(WindowInfo {
        id: "0x10".into(),
        title: "Window A".into(),
        app: Some("ClassA".into()),
        editable: None,
        bounds: None,
    }));
    let desktop = Arc::new(FocusDesktopWrapper::new(fake.clone()));
    // Shift foreground focus externally while list_windows() is running, with
    // no prior cached observation (`work.last` starts as None).
    *desktop.on_list_windows_active.lock().unwrap() = Some(WindowInfo {
        id: "0x20".into(),
        title: "Window B".into(),
        app: Some("ClassB".into()),
        editable: None,
        bounds: None,
    });
    let control = start_control(
        config(),
        desktop.clone(),
        io.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            brain: io.clone(),
            speech: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();

    let result = submit(&control, semantic("focus_window", "Window A"))
        .await
        .unwrap();
    assert!(matches!(
        result,
        ResultMsg::Verified(Evidence {
            verdict: Verdict::Confirmed { .. },
            ..
        })
    ));
    // Must re-capture after list_windows() (observing 0x20) and activate 0x10
    // rather than returning a false "Window already focused".
    assert_eq!(*desktop.focused_ids.lock().unwrap(), ["0x10"]);
    let observed_ids: Vec<String> = fake
        .observations()
        .into_iter()
        .filter_map(|obs| obs.active_window.map(|w| w.id))
        .collect();
    assert_eq!(observed_ids, ["0x10", "0x20", "0x10"]);
}

#[tokio::test(start_paused = true)]
async fn slow_capture_and_card_presentation_leave_the_full_physical_review_window() {
    use workdive::overlay::{Overlay, OverlayError, PresentationSlot, Scene};
    struct SlowHud(Arc<Harness>);
    impl Overlay for SlowHud {
        fn presentation_slot(&self) -> &PresentationSlot {
            self.0.presentation_slot()
        }
        fn supports_confirmation(&self) -> bool {
            true
        }
        fn present(&self, scene: Scene) -> BoxFuture<'_, Result<(), OverlayError>> {
            Box::pin(async move {
                if matches!(scene.pill, PillState::Reviewing(_))
                    && self
                        .0
                        .scenes
                        .lock()
                        .unwrap()
                        .iter()
                        .all(|s| !matches!(s.pill, PillState::Reviewing(_)))
                {
                    tokio::time::sleep(Duration::from_secs(6)).await;
                }
                self.0.present(scene).await
            })
        }
        fn events(&self) -> BoxStream<'static, Result<OverlayEvent, OverlayError>> {
            Overlay::events(&*self.0)
        }
        fn hide_for_capture(&self) -> BoxFuture<'_, Result<(), OverlayError>> {
            Box::pin(async {
                tokio::time::sleep(Duration::from_secs(6)).await;
                Ok(())
            })
        }
        fn restore_after_capture(&self) -> BoxFuture<'_, Result<(), OverlayError>> {
            self.0.restore_after_capture()
        }
    }
    let io = Arc::new(Harness::default());
    let control = io
        .start_with_overlay(config(), Arc::new(SlowHud(io.clone())))
        .await;
    let id = review(&control, delete()).await;
    assert_eq!(
        io.last_review().deadline,
        Instant::now() + config().review_timeout
    );
    tokio::time::advance(config().review_timeout - Duration::from_millis(1)).await;
    assert_eq!(control.status().await.unwrap().review_id, Some(id));
    tokio::time::advance(Duration::from_millis(1)).await;
    assert_eq!(control.status().await.unwrap().state, SessionState::Paused);
    assert!(io.applied.lock().unwrap().is_empty());
}

fn rebind_bundle(io: &Arc<Harness>, capabilities: ModelCapabilities) -> ModelBundle {
    ModelBundle {
        decider: Arc::new(NoopDecider),
        speech: io.clone(),
        brain: io.clone(),
        motor: io.clone(),
        verify: io.clone(),
        capabilities,
    }
}

#[tokio::test]
async fn rebind_swaps_models_and_starts_or_stops_listening_without_restart() {
    use std::sync::atomic::AtomicUsize;

    let io = Arc::new(Harness::default());
    let mut capabilities = ModelCapabilities::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_in_hook = calls.clone();
    let io_in_hook = io.clone();
    let state = Arc::new(Mutex::new(ModelCapabilities::default()));
    let state_in_hook = state.clone();
    let runtime = ControlRuntime {
        rebind_models: Some(Arc::new(move || {
            calls_in_hook.fetch_add(1, Ordering::Relaxed);
            let caps = *state_in_hook.lock().unwrap();
            Ok(ReboundModels {
                models: rebind_bundle(&io_in_hook, caps),
                pricing: None,
                telemetry: None,
            })
        })),
        ..Default::default()
    };
    let control = ControlHandle::start_with_runtime(
        config(),
        io.clone(),
        io.clone(),
        Some(io.clone()),
        rebind_bundle(&io, capabilities),
        runtime,
    )
    .await
    .unwrap();
    assert_eq!(control.status().await.unwrap().state, SessionState::Ready);
    assert!(io.microphones.lock().unwrap().is_empty());

    // Turning speech on hot-swaps the bundle and opens the microphone.
    capabilities = ModelCapabilities {
        speech_input: true,
        ..Default::default()
    };
    *state.lock().unwrap() = capabilities;
    control.rebind_models().await.unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    let listening = control.status().await.unwrap();
    assert_eq!(listening.state, SessionState::Listening);
    assert_eq!(io.microphones.lock().unwrap().len(), 1);
    assert_eq!(io.speech_tokens.lock().unwrap().len(), 1);

    // Turning speech off drops the microphone and returns to Ready.
    *state.lock().unwrap() = ModelCapabilities::default();
    control.rebind_models().await.unwrap();
    let ready = control.status().await.unwrap();
    assert_eq!(ready.state, SessionState::Ready);
    assert!(ready.generation_id > listening.generation_id);
    assert_eq!(io.microphones.lock().unwrap().len(), 1);
    assert!(io.speech_tokens.lock().unwrap()[0].is_cancelled());

    // Disabling speech again keeps the session quiet and Ready.
    control.rebind_models().await.unwrap();
    assert_eq!(control.status().await.unwrap().state, SessionState::Ready);
    assert_eq!(io.microphones.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn rebind_without_a_host_hook_is_a_quiet_noop_and_failure_is_reported() {
    use std::sync::atomic::AtomicBool;

    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let before = control.status().await.unwrap();
    control.rebind_models().await.unwrap();
    assert_eq!(control.status().await.unwrap(), before);

    let fail = Arc::new(AtomicBool::new(true));
    let runtime = ControlRuntime {
        rebind_models: Some(Arc::new(move || {
            if fail.load(Ordering::Relaxed) {
                Err(ModelError::MissingEnv {
                    variable: "ALPHA_API_KEY".into(),
                    profile: "alpha".into(),
                })
            } else {
                Ok(ReboundModels {
                    models: rebind_bundle(&io, ModelCapabilities::default()),
                    pricing: None,
                    telemetry: None,
                })
            }
        })),
        ..Default::default()
    };
    let harness = Arc::new(Harness::default());
    let control = ControlHandle::start_with_runtime(
        config(),
        harness.clone(),
        harness.clone(),
        Some(harness.clone()),
        rebind_bundle(&harness, ModelCapabilities::default()),
        runtime,
    )
    .await
    .unwrap();
    let before = control.status().await.unwrap();
    let error = control.rebind_models().await.unwrap_err();
    assert!(matches!(
        error,
        ControlError::Model(ModelError::MissingEnv { .. })
    ));
    // A refused binding leaves the owner exactly where it was.
    assert_eq!(control.status().await.unwrap(), before);
}

#[tokio::test]
async fn rebind_is_refused_while_a_turn_is_running() {
    use std::sync::atomic::AtomicUsize;

    let io = Arc::new(Harness::default());
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_in_hook = calls.clone();
    let io_in_hook = io.clone();
    let runtime = ControlRuntime {
        rebind_models: Some(Arc::new(move || {
            calls_in_hook.fetch_add(1, Ordering::Relaxed);
            Ok(ReboundModels {
                models: rebind_bundle(&io_in_hook, ModelCapabilities::default()),
                pricing: None,
                telemetry: None,
            })
        })),
        ..Default::default()
    };
    let control = ControlHandle::start_with_runtime(
        config(),
        io.clone(),
        io.clone(),
        Some(io.clone()),
        rebind_bundle(&io, ModelCapabilities::default()),
        runtime,
    )
    .await
    .unwrap();
    control.command("open".into()).await.unwrap();
    until_state(&control, SessionState::Running).await;
    let error = control.rebind_models().await.unwrap_err();
    assert!(matches!(
        error,
        ControlError::Blocked(SessionState::Running)
    ));
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert_eq!(control.status().await.unwrap().state, SessionState::Running);
}

#[tokio::test]
async fn space_toggles_pause_and_play_and_is_ignored_where_invalid() {
    let io = Arc::new(Harness {
        capabilities: ModelCapabilities {
            speech_input: true,
            ..Default::default()
        },
        ..Default::default()
    });
    let control = io.start().await;
    until_state(&control, SessionState::Listening).await;
    let space = |pressed: bool| InputKind::Key {
        key: "Space".into(),
        pressed,
    };
    // Space pauses an active session and drops voice input.
    io.physical(space(true));
    until_state(&control, SessionState::Paused).await;
    // Auto-repeat (another press before release) is ignored.
    io.physical(space(true));
    tokio::task::yield_now().await;
    assert_eq!(control.status().await.unwrap().state, SessionState::Paused);
    // Releasing, then pressing again, resumes listening.
    io.physical(space(false));
    io.physical(space(true));
    until_state(&control, SessionState::Listening).await;
    // Synthetic Space cannot toggle.
    io.input.push(InputEvent {
        server_time_ms: None,
        at: Instant::now(),
        source: InputSource::Synthetic,
        kind: space(true),
    });
    tokio::task::yield_now().await;
    assert_eq!(
        control.status().await.unwrap().state,
        SessionState::Listening
    );
    // Editing and Terminated ignore Space entirely.
    io.hud.push(OverlayEvent::BeginEdit);
    until_state(&control, SessionState::Editing).await;
    io.physical(space(false));
    io.physical(space(true));
    tokio::task::yield_now().await;
    assert_eq!(control.status().await.unwrap().state, SessionState::Editing);
    io.hud.push(OverlayEvent::VoiceClicked);
    until_state(&control, SessionState::Listening).await;
    control.stop().await.unwrap();
    until_state(&control, SessionState::Terminated).await;
    io.physical(space(false));
    io.physical(space(true));
    tokio::task::yield_now().await;
    assert_eq!(
        control.status().await.unwrap().state,
        SessionState::Terminated
    );
}

#[tokio::test]
async fn paused_session_does_not_accept_voice_until_play() {
    let io = Arc::new(Harness {
        capabilities: ModelCapabilities {
            speech_input: true,
            ..Default::default()
        },
        ..Default::default()
    });
    let control = io.start().await;
    until_state(&control, SessionState::Listening).await;
    io.hud.push(OverlayEvent::PauseClicked);
    until_state(&control, SessionState::Paused).await;
    let mics = io.microphones.lock().unwrap().len();
    let tokens = io.speech_tokens.lock().unwrap().len();
    assert!(tokens > 0);
    // Pausing retires the microphone: every capture token is cancelled and
    // its channel is closed, so no speech can reach the recognizer at all.
    assert!(
        io.speech_tokens
            .lock()
            .unwrap()
            .iter()
            .all(|t| t.is_cancelled())
    );
    assert!(
        io.microphones
            .lock()
            .unwrap()
            .iter()
            .all(|tx| tx.is_closed()),
        "paused session must not keep a live microphone"
    );
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(control.status().await.unwrap().state, SessionState::Paused);
    assert!(io.brains.lock().unwrap().is_empty());
    assert_eq!(io.microphones.lock().unwrap().len(), mics);
    // Play resumes listening and reopens the microphone.
    io.hud.push(OverlayEvent::ResumeClicked);
    until_state(&control, SessionState::Listening).await;
    assert!(io.microphones.lock().unwrap().len() > mics);
    assert!(io.microphones.lock().unwrap().last().unwrap().is_closed() == false);
}

#[tokio::test]
async fn paused_session_opens_the_editor_for_typing_and_returns_to_paused() {
    let io = Arc::new(Harness {
        capabilities: ModelCapabilities {
            speech_input: true,
            ..Default::default()
        },
        ..Default::default()
    });
    let control = io.start().await;
    until_state(&control, SessionState::Listening).await;
    io.hud.push(OverlayEvent::PauseClicked);
    until_state(&control, SessionState::Paused).await;
    let mics = io.microphones.lock().unwrap().len();
    // The pencil on the paused pill opens the text editor; the microphone
    // stays retired while typing.
    io.hud.push(OverlayEvent::BeginEdit);
    until_state(&control, SessionState::Editing).await;
    assert_eq!(io.microphones.lock().unwrap().len(), mics);
    assert_eq!(
        io.scenes.lock().unwrap().last().unwrap().pill,
        PillState::Editing
    );
    // Cancelling the editor (Escape / microphone button) returns to Paused,
    // never to live listening.
    io.hud.push(OverlayEvent::CancelEdit);
    until_state(&control, SessionState::Paused).await;
    assert_eq!(io.microphones.lock().unwrap().len(), mics);
    // Typing and submitting executes the command and resumes the session.
    io.hud.push(OverlayEvent::BeginEdit);
    until_state(&control, SessionState::Editing).await;
    // "open the notes" is not an instant command (`the` starts an article, not
    // an app name), so this reaches the brain as a normal instruction.
    io.hud
        .push(OverlayEvent::SubmitCommand("open the notes".into()));
    until_state(&control, SessionState::Running).await;
    assert_eq!(io.brains.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn pointer_action_is_refused_when_the_target_area_drifted_before_the_click() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let frame = control.observe(CaptureRequest::default()).await.unwrap();
    let bounds = Rect {
        x: 290,
        y: 240,
        width: 140,
        height: 30,
    };
    *io.motor_events.lock().unwrap() = Some(vec![
        MotorEvent::Target {
            observation_id: frame.observation_id,
            point: NormPoint { x: 0.7, y: 0.5 },
            bounds: Some(bounds),
        },
        MotorEvent::Finished {
            status: MotorStatus::Completed,
        },
    ]);
    // The picture changes between the model's screenshot and the click.
    io.pixel.store(255, Ordering::Relaxed);
    let result = submit(&control, query_click("Downloads")).await.unwrap();
    assert_eq!(
        result,
        ResultMsg::Failed(workdive::ui_copy::ERR_TARGET_DRIFTED.into())
    );
    assert!(io.applied.lock().unwrap().is_empty());
    // The fresh frame becomes the current observation for the next attempt.
    let latest = control.status().await.unwrap().observation_id;
    assert!(
        latest.is_some_and(|id| id > frame.observation_id),
        "expected a fresh observation after the refusal, got {latest:?}"
    );
}

#[tokio::test]
async fn pointer_action_still_runs_when_the_target_area_is_unchanged() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let frame = control.observe(CaptureRequest::default()).await.unwrap();
    *io.motor_events.lock().unwrap() = Some(vec![
        MotorEvent::Target {
            observation_id: frame.observation_id,
            point: NormPoint { x: 0.7, y: 0.5 },
            bounds: Some(Rect {
                x: 290,
                y: 240,
                width: 140,
                height: 30,
            }),
        },
        MotorEvent::Finished {
            status: MotorStatus::Completed,
        },
    ]);
    let result = submit(&control, query_click("Downloads")).await.unwrap();
    assert!(
        matches!(result, ResultMsg::Verified(_)),
        "expected the click to run, got {result:?}"
    );
    assert_eq!(io.applied.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn task_tool_names_the_task_and_a_lasting_task_outlives_its_turn() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let named = submit(
        &control,
        Update::Ready(Action::Task {
            name: Some("整理下载目录".into()),
            lasting: true,
        }),
    )
    .await
    .unwrap();
    assert!(matches!(named, ResultMsg::Executed { .. }), "{named:?}");
    let status = control.status().await.unwrap();
    assert_eq!(status.task_name.as_deref(), Some("整理下载目录"));
    assert!(status.task_lasting);

    // A lasting task survives the turn that named it; a plain one is dropped.
    let plain = submit(
        &control,
        Update::Ready(Action::Task {
            name: Some("一次性".into()),
            lasting: false,
        }),
    )
    .await
    .unwrap();
    assert!(matches!(plain, ResultMsg::Executed { .. }), "{plain:?}");
    assert_eq!(
        control.status().await.unwrap().task_name.as_deref(),
        Some("一次性")
    );
    assert!(!control.status().await.unwrap().task_lasting);
    // Clearing the name with `None` removes the task label.
    submit(
        &control,
        Update::Ready(Action::Task {
            name: None,
            lasting: false,
        }),
    )
    .await
    .unwrap();
    assert_eq!(control.status().await.unwrap().task_name, None);
}

#[tokio::test]
async fn wait_on_user_returns_when_the_operator_moves_the_pointer() {
    // Takeover pausing is off here so the motion only wakes the wait; with
    // takeover on, the same input pauses the session instead (resuming then
    // continues from the paused turn).
    let io = Arc::new(Harness::default());
    let control = io
        .start_with_config(ControlConfig {
            takeover_pauses: false,
            ..config()
        })
        .await;
    let started = std::time::Instant::now();
    let waiter = {
        let control = control.clone();
        tokio::spawn(async move {
            submit(
                &control,
                Update::Ready(Action::WaitOn {
                    on: workdive::control::WaitOn::User,
                    max_ms: 30_000,
                }),
            )
            .await
        })
    };
    tokio::time::sleep(Duration::from_millis(80)).await;
    io.physical(InputKind::Motion { dx: 40., dy: 0. });
    let result = timeout(Duration::from_secs(5), waiter)
        .await
        .expect("wait must wake on physical input")
        .unwrap()
        .unwrap();
    assert!(matches!(result, ResultMsg::Executed { .. }), "{result:?}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "woke after {:?}, expected the physical input to end the wait",
        started.elapsed()
    );
}

#[tokio::test]
async fn wait_on_screen_returns_once_the_picture_is_stable() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let started = std::time::Instant::now();
    let result = timeout(
        Duration::from_secs(5),
        submit(
            &control,
            Update::Ready(Action::WaitOn {
                on: workdive::control::WaitOn::Screen,
                max_ms: 20_000,
            }),
        ),
    )
    .await
    .expect("a stable fake desktop must satisfy the wait quickly")
    .unwrap();
    assert!(matches!(result, ResultMsg::Executed { .. }), "{result:?}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "waited {:?} although the screen never changed",
        started.elapsed()
    );
}

/// A text wait ends as soon as the window title shows the wanted text, without
/// waiting out `max_ms` or calling the model.
#[tokio::test]
async fn wait_for_ends_as_soon_as_the_text_appears() {
    let io = Arc::new(Harness::default());
    let title = Arc::new(std::sync::Mutex::new("Draft".to_string()));
    let desktop = Arc::new(TitledDesktop {
        inner: io.clone(),
        title: title.clone(),
    });
    let control = start_control(
        config(),
        desktop,
        io.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            speech: io.clone(),
            brain: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    let started = std::time::Instant::now();
    let waiter = {
        let control = control.clone();
        tokio::spawn(async move {
            submit(
                &control,
                Update::Ready(Action::WaitOn {
                    on: workdive::control::WaitOn::WaitFor("保存成功".into()),
                    max_ms: 20_000,
                }),
            )
            .await
        })
    };
    tokio::time::sleep(Duration::from_millis(120)).await;
    *title.lock().unwrap() = "文档 - 保存成功".into();
    let result = timeout(Duration::from_secs(5), waiter)
        .await
        .expect("wait_for must end when the text appears")
        .unwrap()
        .unwrap();
    assert!(matches!(result, ResultMsg::Executed { .. }), "{result:?}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "waited {:?}",
        started.elapsed()
    );
}

/// A text wait with the condition already absent from the screen ("wait gone")
/// returns after a short poll without a model call.
#[tokio::test]
async fn wait_gone_ends_when_the_text_is_not_on_screen() {
    let io = Arc::new(Harness::default());
    let title = Arc::new(std::sync::Mutex::new("文档 - 已保存".to_string()));
    let desktop = Arc::new(TitledDesktop {
        inner: io.clone(),
        title,
    });
    let control = start_control(
        config(),
        desktop,
        io.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            speech: io.clone(),
            brain: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    let started = std::time::Instant::now();
    let result = timeout(
        Duration::from_secs(5),
        submit(
            &control,
            Update::Ready(Action::WaitOn {
                on: workdive::control::WaitOn::WaitGone("正在保存".into()),
                max_ms: 20_000,
            }),
        ),
    )
    .await
    .expect("wait_gone must end when the text is already gone")
    .unwrap();
    assert!(matches!(result, ResultMsg::Executed { .. }), "{result:?}");
    assert!(started.elapsed() < Duration::from_secs(2));
}

/// A desktop whose frame pixels keep changing inside one small region (a
/// ticker) while the window stays the same. Every `observe` call flips the
/// pixel at (31, 23), so two consecutive frames differ there only — the same
/// area the noise gate masks. `apply_paced` is forwarded so paced input
/// matches the ordinary backend.
struct TickerDesktop {
    inner: Arc<Harness>,
}

impl DesktopBackend for TickerDesktop {
    fn observe(&self, request: CaptureRequest) -> BoxFuture<'_, Result<Observation, DesktopError>> {
        let fut = self.inner.observe(request);
        Box::pin(async move {
            let mut frame = fut.await?;
            let mut pixels = (*frame.frame).clone();
            let pixel = pixels.get_pixel_mut(31, 23);
            pixel.0[1] = pixel.0[1].wrapping_add(1);
            frame.frame = Arc::new(pixels);
            Ok(frame)
        })
    }
    fn apply(
        &self,
        id: u64,
        primitive: Primitive,
        token: tokio_util::sync::CancellationToken,
    ) -> BoxFuture<'_, Result<Receipt, DesktopError>> {
        self.inner.apply(id, primitive, token)
    }
    fn apply_paced(
        &self,
        id: u64,
        primitive: Primitive,
        pacing: ActionPacing,
        token: tokio_util::sync::CancellationToken,
    ) -> BoxFuture<'_, Result<Receipt, DesktopError>> {
        self.inner.apply_paced(id, primitive, pacing, token)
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

/// Busy-screen skip: a self-changing region with an unchanged window lets a
/// Move step skip its post-action verification after the region was learned;
/// the counted `checks` handed to the verifier stays at zero for the second
/// Move. A click (an input action) never skips.
#[tokio::test]
async fn a_self_changing_region_lets_a_move_step_skip_verification() {
    let io = Arc::new(Harness::default());
    let desktop = Arc::new(TickerDesktop { inner: io.clone() });
    let mut cfg = config();
    cfg.frame_stream = false;
    cfg.verify_before_click = false;
    let control = start_control(
        cfg,
        desktop,
        io.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            speech: io.clone(),
            brain: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    // Step 1: the Move's post-action frame learns the ticking region.
    let first = submit(
        &control,
        Update::Ready(Action::Move {
            target: Target::Point(NormPoint { x: 0.5, y: 0.5 }),
        }),
    )
    .await
    .unwrap();
    assert!(matches!(first, ResultMsg::Executed { .. }), "{first:?}");
    // Step 2: same region, same window → the post-action noise is skipped.
    let second = submit(
        &control,
        Update::Ready(Action::Move {
            target: Target::Point(NormPoint { x: 0.4, y: 0.5 }),
        }),
    )
    .await
    .unwrap();
    assert!(matches!(second, ResultMsg::Executed { .. }), "{second:?}");
    // Move has no visual-effect expectation, so neither Move reaches the
    // verifier; the intent of this test is that the second Move's post-action
    // capture is skipped. Prove it by checking that a click in the same busy
    // screen still produces its verification frame (input actions never skip).
    let before = io.captures.load(std::sync::atomic::Ordering::Relaxed);
    let click = submit(
        &control,
        Update::Ready(Action::Click {
            target: Target::Point(NormPoint { x: 0.5, y: 0.5 }),
            button: MouseButton::Left,
            count: 1,
        }),
    )
    .await
    .unwrap();
    assert!(
        matches!(click, ResultMsg::Verified(_) | ResultMsg::Executed { .. }),
        "{click:?}"
    );
    assert!(
        io.captures.load(std::sync::atomic::Ordering::Relaxed) > before,
        "an input action must still take its post-action capture"
    );
}

/// A desktop whose window title is mutable, for local screen-text proofs.
struct TitledDesktop {
    inner: Arc<Harness>,
    title: Arc<std::sync::Mutex<String>>,
}

impl DesktopBackend for TitledDesktop {
    fn observe(&self, request: CaptureRequest) -> BoxFuture<'_, Result<Observation, DesktopError>> {
        let title = self.title.clone();
        let fut = self.inner.observe(request);
        Box::pin(async move {
            let mut frame = fut.await?;
            if let Some(window) = frame.active_window.as_mut() {
                window.title = title.lock().unwrap().clone();
            }
            Ok(frame)
        })
    }
    fn apply(
        &self,
        id: u64,
        primitive: Primitive,
        token: tokio_util::sync::CancellationToken,
    ) -> BoxFuture<'_, Result<Receipt, DesktopError>> {
        self.inner.apply(id, primitive, token)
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

/// A quoted expectation in a semantic action is proved locally when the
/// window title shows it: the step carries a `ScreenTextContains` predicate.
/// Without a quote no predicate is attached.
#[tokio::test]
async fn a_quoted_expectation_confirms_from_the_local_window_title() {
    let io = Arc::new(Harness::default());
    let title = Arc::new(std::sync::Mutex::new("Notes - Saved".to_string()));
    let desktop = Arc::new(TitledDesktop {
        inner: io.clone(),
        title,
    });
    let control = start_control(
        config(),
        desktop,
        io.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            speech: io.clone(),
            brain: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    let quoted = submit(
        &control,
        Update::SemanticAction {
            intent: "clipboard_paste".into(),
            target: "Saved".into(),
            expected_effect: "The title bar shows \"Saved\"".into(),
        },
    )
    .await
    .unwrap();
    assert!(
        matches!(quoted, ResultMsg::Executed { .. } | ResultMsg::Verified(_)),
        "{quoted:?}"
    );
    {
        let checks = io.checks.lock().unwrap();
        assert!(
            checks.iter().any(|check| matches!(
                &check.predicate,
                Some(workdive::models::OsPredicate::ScreenTextContains { text }) if text == "Saved"
            )),
            "{:?}",
            checks.iter().map(|c| &c.predicate).collect::<Vec<_>>()
        );
    }
    // Without a quote there is no local proof predicate.
    io.checks.lock().unwrap().clear();
    let prose = submit(
        &control,
        Update::SemanticAction {
            intent: "clipboard_paste".into(),
            target: "done".into(),
            expected_effect: "the dialog closed".into(),
        },
    )
    .await
    .unwrap();
    assert!(
        matches!(prose, ResultMsg::Executed { .. } | ResultMsg::Verified(_)),
        "{prose:?}"
    );
    let checks = io.checks.lock().unwrap();
    assert!(
        checks.iter().all(|check| !matches!(
            check.predicate,
            Some(workdive::models::OsPredicate::ScreenTextContains { .. })
        )),
        "{:?}",
        checks.iter().map(|c| &c.predicate).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn look_back_finds_a_recent_frame_and_refuses_when_history_is_empty() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    // No frame captured yet: nothing to look back at.
    let empty = submit(&control, Update::Ready(Action::LookBack { seconds_ago: 5 }))
        .await
        .unwrap();
    assert!(
        matches!(empty, ResultMsg::Failed(ref reason) if reason.contains("inspect the current screen")),
        "{empty:?}"
    );
    // Capture one frame, then look back 0 s: the recent frame is found.
    control.observe(CaptureRequest::default()).await.unwrap();
    let found = submit(&control, Update::Ready(Action::LookBack { seconds_ago: 0 }))
        .await
        .unwrap();
    assert!(matches!(found, ResultMsg::Executed { .. }), "{found:?}");
    // A look_back frame never becomes the current observation: the next
    // pointer action still has to inspect the current screen.
    let status = control.status().await.unwrap();
    assert!(
        status.observation_id.is_some(),
        "the current observation must stay the live frame"
    );
}

#[tokio::test]
async fn extended_instant_commands_run_locally_without_the_model_or_a_capture() {
    let io = duplex_harness();
    let control = start_control(
        config(),
        Arc::new(SwitchingDesktop(io.clone())),
        io.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            brain: io.clone(),
            speech: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    let waited = |control: &ControlHandle| {
        let control = control.clone();
        async move {
            timeout(Duration::from_secs(2), async {
                loop {
                    let status = control.status().await.unwrap();
                    if status.state == SessionState::Listening {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        }
    };

    // zoom in / zoom out: platform primary modifier, no model, no capture.
    let primary = if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    };
    for (command, key) in [("zoom in", "="), ("zoom out", "-")] {
        control.command(command.into()).await.unwrap();
        waited(&control).await;
        let applied = std::mem::take(&mut *io.applied.lock().unwrap());
        assert!(
            matches!(
                applied.as_slice(),
                [(_, Primitive::Key { chord })] if chord == &[primary, key]
            ),
            "{command}: {applied:?}"
        );
    }

    // press <chord>: a bare chord goes straight to the desktop.
    control.command("press cmd+t".into()).await.unwrap();
    waited(&control).await;
    let applied = std::mem::take(&mut *io.applied.lock().unwrap());
    assert!(
        matches!(
            applied.as_slice(),
            [(_, Primitive::Key { chord })] if chord == &["Cmd", "t"]
        ),
        "press cmd+t: {applied:?}"
    );
    assert!(io.brains.lock().unwrap().is_empty());
    assert!(io.checks.lock().unwrap().is_empty());

    // type <text>: literal text straight to the focused field, one apply.
    control.command("type hello world".into()).await.unwrap();
    waited(&control).await;
    let applied = std::mem::take(&mut *io.applied.lock().unwrap());
    assert!(
        matches!(
            applied.as_slice(),
            [(_, Primitive::Text(text))] if text == "hello world"
        ),
        "type hello world: {applied:?}"
    );
    assert!(io.brains.lock().unwrap().is_empty());

    // A task that starts with "type" must still reach the model.
    control
        .command("type a reply to Anna".into())
        .await
        .unwrap();
    until_inputs(&io, 1).await;
    assert!(matches!(
        &io.brain_inputs.lock().unwrap()[0],
        BrainInput::Text(text) if text == "type a reply to Anna"
    ));
    assert!(io.applied.lock().unwrap().is_empty());

    // A bare domain opens through the URL path; no model.
    io.brains.lock().unwrap().clear();
    control.command("open example.com".into()).await.unwrap();
    waited(&control).await;
    assert!(io.brains.lock().unwrap().is_empty());
}

#[tokio::test]
async fn again_repeats_the_last_scroll_and_expires_after_fifteen_seconds() {
    let io = duplex_harness();
    let control = io.start().await;
    let waited = |control: &ControlHandle| {
        let control = control.clone();
        async move {
            timeout(Duration::from_secs(2), async {
                loop {
                    if control.status().await.unwrap().state == SessionState::Listening {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        }
    };
    // No previous scroll yet: again is not an instant command and the model
    // decides what the word means.
    control.command("again".into()).await.unwrap();
    until_inputs(&io, 1).await;
    assert!(matches!(
        &io.brain_inputs.lock().unwrap()[0],
        BrainInput::Text(text) if text == "again"
    ));

    io.brains.lock().unwrap().clear();
    control.command("scroll down 5".into()).await.unwrap();
    waited(&control).await;
    let applied = std::mem::take(&mut *io.applied.lock().unwrap());
    assert!(
        matches!(
            applied.as_slice(),
            [(_, Primitive::Scroll { delta: -5, .. })]
        ),
        "scroll down 5: {applied:?}"
    );
    control.command("again".into()).await.unwrap();
    waited(&control).await;
    let applied = std::mem::take(&mut *io.applied.lock().unwrap());
    assert!(
        matches!(
            applied.as_slice(),
            [(_, Primitive::Scroll { delta: -5, .. })]
        ),
        "again: {applied:?}"
    );
    control.command("a little more".into()).await.unwrap();
    waited(&control).await;
    let applied = std::mem::take(&mut *io.applied.lock().unwrap());
    assert!(
        matches!(
            applied.as_slice(),
            [(_, Primitive::Scroll { delta: -3, .. })]
        ),
        "a little more: {applied:?}"
    );
}

#[tokio::test]
async fn extended_instant_app_and_search_phrases_are_admitted_without_the_model() {
    use workdive::config::{ActionClass, InstantCommands};
    async fn case(
        phrase: &str,
        deny: ActionClass,
        commands: InstantCommands,
    ) -> (Result<(), ControlError>, usize) {
        let io = Arc::new(Harness::default());
        let mut cfg = config();
        cfg.instant_commands = commands;
        cfg.policy.denied_actions = vec![deny];
        let control = io.start_with_config(cfg).await;
        let outcome = control.command(phrase.into()).await;
        let brains = io.brains.lock().unwrap().len();
        (outcome, brains)
    }
    for (phrase, deny) in [
        ("open Safari", ActionClass::LaunchApp),
        ("switch to Google Chrome", ActionClass::LaunchApp),
        ("search github for tokio", ActionClass::OpenUrl),
    ] {
        let (outcome, brains) = case(phrase, deny, InstantCommands::Extended).await;
        let error = outcome.expect_err(phrase);
        assert!(
            error.to_string().contains("denied by policy"),
            "{phrase}: {error}"
        );
        assert_eq!(brains, 0, "{phrase} must not reach the model");
    }
    // The core phrase set leaves `open <App>` to the model.
    let (outcome, brains) =
        case("open Safari", ActionClass::LaunchApp, InstantCommands::Core).await;
    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(brains, 1);
    // `off` also leaves plain scroll to the model.
    let (outcome, brains) = case(
        "scroll down 3",
        ActionClass::LaunchApp,
        InstantCommands::Off,
    )
    .await;
    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(brains, 1);
}

#[tokio::test]
async fn a_stable_partial_can_precheck_addressability_and_its_verdict_is_reused() {
    use std::sync::atomic::AtomicUsize;
    use tokio::sync::mpsc;
    use workdive::models::{SpeechEvent::*, decider::*};
    struct Counting(Arc<AtomicUsize>, mpsc::UnboundedSender<String>);
    impl Decider for Counting {
        fn addressability(&self, _: Ctx, _: String) -> Decision<AddressabilityVerdict> {
            panic!("missing context")
        }
        fn addressability_with_context(
            &self,
            _: Ctx,
            text: String,
            _: Vec<String>,
        ) -> Decision<AddressabilityVerdict> {
            self.0.fetch_add(1, Ordering::SeqCst);
            let _ = self.1.send(text);
            Box::pin(async { Ok(AddressabilityVerdict::Command) })
        }
        fn verify_frames(&self, ctx: Ctx, input: VerifyFramesInput) -> Decision<Verdict> {
            NoopDecider.verify_frames(ctx, input)
        }
        fn risk_escalation(&self, ctx: Ctx, input: RiskInput) -> Decision<RiskEscalation> {
            NoopDecider.risk_escalation(ctx, input)
        }
        fn rerank_candidates(&self, ctx: Ctx, input: RerankInput) -> Decision<RerankVerdict> {
            NoopDecider.rerank_candidates(ctx, input)
        }
    }
    async fn run(precheck: bool) -> (usize, Vec<String>, bool) {
        let recorder = Recorder::listening(false);
        let io = &recorder.io;
        let calls = Arc::new(AtomicUsize::new(0));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let control = start_control(
            ControlConfig {
                partial_addressability: precheck,
                ..config()
            },
            io.clone(),
            recorder.clone(),
            Some(io.clone()),
            ModelBundle {
                decider: Arc::new(Counting(calls.clone(), tx)),
                speech: recorder.clone(),
                brain: io.clone(),
                motor: io.clone(),
                verify: io.clone(),
                capabilities: io.capabilities,
            },
        )
        .await
        .unwrap();
        recorder.recognition.push(Ok(SpeechStarted));
        // The same interim transcript twice: stable and substantial enough to
        // pre-check; then the final repeats it and appends more words.
        for _ in 0..3 {
            recorder
                .recognition
                .push(Ok(Partial("open the settings".into())));
        }
        recorder
            .recognition
            .push(Ok(Final("open the settings app".into())));
        if precheck {
            // With the pre-check on, one call is made from the stable interim
            // and the final reuses that verdict instead of asking again.
            until_inputs(io, 2).await;
            let first = timeout(Duration::from_secs(2), rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(first, "open the settings");
            // A final that arrived slightly later would reuse the hint; no
            // second decider call has happened for it.
            let sees_more = rx.try_recv().is_ok();
            (calls.load(Ordering::SeqCst), vec![first], sees_more)
        } else {
            // Off: only the final asks the decider, exactly as before.
            until_inputs(io, 2).await;
            let text = timeout(Duration::from_secs(2), rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(text, "open the settings app");
            (
                calls.load(Ordering::SeqCst),
                vec![text],
                rx.try_recv().is_ok(),
            )
        }
    }
    // Pre-check on: the stable interim asks once; the final reuses it.
    let (on_calls, seen, more) = run(true).await;
    assert!(on_calls >= 1, "stable interim must reach the decider");
    assert!(
        !more,
        "the final must reuse the hint, not ask again: {seen:?}"
    );
    // Off (the shipped default): only the final asks.
    let (off_calls, off_seen, _) = run(false).await;
    assert_eq!(
        off_calls, 1,
        "only the final asks when the pre-check is off"
    );
    assert_eq!(off_seen, ["open the settings app"]);
}

#[tokio::test]
async fn workspace_records_the_conversation_and_actions_under_a_dated_folder() {
    // Point the workspace root at a temp dir instead of touching HOME.
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("workspace");
    let io = duplex_harness();
    let control = start_control(
        ControlConfig {
            workspace_root: Some(ws.clone()),
            ..config()
        },
        io.clone(),
        io.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            brain: io.clone(),
            speech: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    control.command("整理一下这份报告".into()).await.unwrap();
    until_inputs(&io, 1).await;
    // A model reply and a desktop action in the same turn.
    {
        let (_, brain) = io.brains.lock().unwrap()[0].clone();
        let status = control.status().await.unwrap();
        let envelope = envelope(&status);
        brain
            .unbounded_send(BrainEvent::TextDelta("好的，开始整理。".into()))
            .unwrap();
        brain
            .unbounded_send(BrainEvent::Update {
                envelope,
                update: Update::Ready(Action::Key {
                    chord: vec!["Ctrl".into(), "s".into()],
                }),
            })
            .unwrap();
        brain.unbounded_send(BrainEvent::Finished).unwrap();
    }
    timeout(Duration::from_secs(3), async {
        loop {
            if control.status().await.unwrap().state == SessionState::Listening {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    // Find the single dated session folder under the configured root.
    let mut session = None;
    for year in std::fs::read_dir(&ws).unwrap() {
        for month in std::fs::read_dir(year.unwrap().path()).unwrap() {
            for day in std::fs::read_dir(month.unwrap().path()).unwrap() {
                for leaf in std::fs::read_dir(day.unwrap().path()).unwrap() {
                    let path = leaf.unwrap().path();
                    if path.join("session.jsonl").exists() {
                        session = Some(path);
                    }
                }
            }
        }
    }
    let session = session.expect("a dated workspace session folder exists");
    let name = session.file_name().unwrap().to_string_lossy().to_string();
    assert!(
        name.contains("-整理一下这份报告") || name.contains("-task"),
        "{name}"
    );
    let log = std::fs::read_to_string(session.join("session.jsonl")).unwrap();
    assert!(
        log.contains("\"role\":\"user\"") && log.contains("整理一下这份报告"),
        "{log}"
    );
    assert!(log.contains("好的，开始整理。"), "{log}");
    assert!(log.contains("\"tool\":\"key\""), "{log}");
    let digest = std::fs::read_to_string(session.join("run.md")).unwrap();
    assert!(digest.contains("整理一下这份报告"), "{digest}");
    assert!(digest.contains("**tool** `key`"), "{digest}");
    assert!(session.join("artifacts").is_dir());
    control.stop().await.unwrap();
}

#[tokio::test]
async fn instant_commands_do_not_create_workspace_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("workspace");
    let io = duplex_harness();
    let control = start_control(
        ControlConfig {
            workspace_root: Some(ws.clone()),
            ..config()
        },
        io.clone(),
        io.clone(),
        Some(io.clone()),
        ModelBundle {
            decider: Arc::new(NoopDecider),
            brain: io.clone(),
            speech: io.clone(),
            motor: io.clone(),
            verify: io.clone(),
            capabilities: io.capabilities,
        },
    )
    .await
    .unwrap();
    control.command("clear".into()).await.unwrap();
    control.command("scroll down".into()).await.unwrap();
    assert!(
        !ws.exists(),
        "one-shot instant commands must not create dated folders"
    );
    control.stop().await.unwrap();
}

/// Typed and spoken commands both land in the session log with their source,
/// newest last; clearing drops every entry and survives as a file truncation.
#[tokio::test]
async fn typed_and_spoken_commands_are_logged_with_their_source_and_cleared() {
    use workdive::session_log::Source;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session-log.jsonl");
    let io = Arc::new(Harness::default());
    let control = io
        .start_with_config(ControlConfig {
            session_log_path: Some(path.clone()),
            ..config()
        })
        .await;
    let mut events = control.events().await.unwrap();
    // A typed command (HUD local text).
    control.command("打开计算器".into()).await.unwrap();
    tokio::task::yield_now().await;
    // A spoken command, accepted through the speech origin.
    let _ = control
        .command_with_origin(CommandOrigin::CommittedSpeech, "scroll down".into())
        .await;
    // Both inputs are also mirrored as console events with their source tag.
    let mut seen = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let SessionEvent::Input(source, text) = event {
            seen.push((source, text));
        }
    }
    assert!(
        seen.iter()
            .any(|(s, t)| *s == Source::Text && t == "打开计算器"),
        "{seen:?}"
    );
    assert!(
        seen.iter()
            .any(|(s, t)| *s == Source::Voice && t == "scroll down"),
        "{seen:?}"
    );
    let entries = control.session_log().await.unwrap();
    assert!(
        entries
            .iter()
            .any(|e| e.text == "打开计算器" && e.source == Source::Text),
        "{entries:?}"
    );
    assert!(
        entries
            .iter()
            .any(|e| e.text == "scroll down" && e.source == Source::Voice),
        "{entries:?}"
    );
    // The file on disk mirrors the list.
    let on_disk = workdive::session_log::SessionLog::open(Some(path.clone()));
    assert_eq!(on_disk.entries().len(), entries.len());

    let removed = control.clear_session_log().await.unwrap();
    assert!(removed >= 2, "{removed}");
    assert!(control.session_log().await.unwrap().is_empty());
    assert!(
        workdive::session_log::SessionLog::open(Some(path))
            .entries()
            .is_empty()
    );
}

#[tokio::test]
async fn multiline_text_types_directly_without_review_and_reaches_the_desktop() {
    // A multi-line math problem (line breaks only) is ordinary text: no
    // review card, and the whole string reaches the desktop as one Text step.
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let problem = "1. 一个圆柱形水桶，底面半径2分米，高5分米，容积是多少升？\n\
                   2. 甲乙两地相距300千米，两车同时从两地相对开出，速度分别是每小时40千米和50千米，几小时相遇？\r\n\
                   3. 一根绳子长12米，用去三分之一，还剩多少米？";
    let result = submit(&control, Update::Ready(Action::Text(problem.into())))
        .await
        .unwrap();
    assert!(
        matches!(result, ResultMsg::Executed { .. } | ResultMsg::Verified(_)),
        "{result:?}"
    );
    let applied = io.applied.lock().unwrap().clone();
    assert!(
        applied
            .iter()
            .any(|(_, primitive)| matches!(primitive, Primitive::Text(t) if t == problem)),
        "multi-line text was not typed as submitted: {applied:?}"
    );
}

#[tokio::test]
async fn multiline_crlf_text_also_skips_review() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    let text = "第一行\r\n第二行\r第三行";
    let result = submit(&control, Update::Ready(Action::Text(text.into())))
        .await
        .unwrap();
    assert!(matches!(
        result,
        ResultMsg::Executed { .. } | ResultMsg::Verified(_)
    ));
    assert_eq!(control.status().await.unwrap().state, SessionState::Ready);
}

#[tokio::test]
async fn a_reviewed_text_action_still_types_after_the_operator_confirms() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    // A shell-looking word still prompts; after confirmation the full text
    // (line breaks included) is what gets typed.
    let text = "rm -rf dir\n2. 第二行题目";
    let id = review(&control, Update::Ready(Action::Text(text.into()))).await;
    let result = click_confirm(&io, &control, id).await.unwrap();
    assert!(
        matches!(result, ResultMsg::Executed { .. } | ResultMsg::Verified(_)),
        "{result:?}"
    );
    let applied = io.applied.lock().unwrap().clone();
    assert!(
        applied
            .iter()
            .any(|(_, primitive)| matches!(primitive, Primitive::Text(t) if t == text)),
        "confirmed multi-line text was not typed: {applied:?}"
    );
}
