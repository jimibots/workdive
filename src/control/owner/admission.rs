use super::{Action, ControlError, Duration, Reason, Target, Update, Work, gate};
use crate::control::ExecutionMode;
use crate::models::{
    ModelError, RiskEscalation, RiskInput,
    motor::{is_explicit, is_explicit_query},
};

/// Points and pixel bounds refer to the frame the model saw. Descriptive
/// queries can be resolved against a fresh capture on the first turn.
pub(super) fn uses_frame_coordinates(update: &Update) -> bool {
    match update {
        Update::SceneDelta { changes, .. } => !changes.is_empty(),
        Update::SemanticAction { intent, target, .. }
            if intent.eq_ignore_ascii_case("click") || gate::destructive(intent) =>
        {
            let query = if target.trim().is_empty() {
                intent
            } else {
                target
            };
            is_explicit_query(query)
        }
        Update::Ready(action) => match action {
            Action::Click { target, .. }
            | Action::Move { target }
            | Action::Scroll { target, .. }
            | Action::Inspect {
                target: Some(target),
            } => is_explicit(target),
            Action::Drag { from, to } => is_explicit(from) || is_explicit(to),
            Action::Circle { .. }
            | Action::Ellipse { .. }
            | Action::Box { .. }
            | Action::Arrow { .. }
            | Action::Line { .. }
            | Action::Curve(_)
            | Action::Label { .. }
            | Action::Formula { .. } => true,
            Action::Inspect { target: None }
            | Action::Clear
            | Action::Stop
            | Action::Wait(_)
            | Action::WaitOn { .. }
            | Action::Task { .. }
            | Action::LookBack { .. }
            | Action::Key { .. }
            | Action::Text(_) => false,
        },
        Update::Block(block) => block
            .steps()
            .iter()
            .any(|step| uses_frame_coordinates(&Update::Ready(step.clone().into()))),
        _ => false,
    }
}

/// Final disposition of one step, including the repeat guard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdmissionDecision {
    Allow,
    Plan(crate::control::ResolvedAction),
    Review { review_id: u64 },
    Block(Reason),
    RepeatBlocked,
}

pub(super) struct SafetyAdmission {
    pub review_id: u64,
    pub repeated: bool,
    pub visual_context: bool,
}

// A risk check needs evidence without replacing a caller's observation.
// `evidence` is the frame already captured for this decision; while that
// frame is younger than `max_age` (100 ms by default) a second check of the
// same decision reuses it instead of capturing again. `max_age` of zero
// always captures. The frame is never taken from `work.last`: the screen may
// have changed since the observation the action was planned on, and every
// admission decision still judges the screen as it is now.
async fn risk_capture(
    work: &mut Work,
    evidence: &mut Option<super::Observation>,
    max_age: Duration,
) -> Result<super::Observation, ControlError> {
    if let Some(frame) = evidence
        && !max_age.is_zero()
        && frame.captured_at.elapsed() <= max_age
    {
        return Ok(frame.clone());
    }
    let request = work.capture_request.clone();
    let frame = if work.last.is_some() {
        work.capture_raw(request, None).await?
    } else {
        work.capture(request).await?
    };
    *evidence = Some(frame.clone());
    Ok(frame)
}

/// Apply `[policy]` lists before any review: a denied app target or effect
/// class is refused outright, never offered to a decider or a Confirm card.
/// The foreground app is read from a fresh capture when any app list is set,
/// so a stale frame can neither hide a denied app nor block an allowed one.
async fn deny_by_policy(
    update: &Update,
    policy: &crate::config::PolicySettings,
    privacy: &crate::config::PrivacySettings,
    work: &mut Work,
    evidence: &mut Option<super::Observation>,
) -> Result<Option<String>, ControlError> {
    if !policy.denied_actions.is_empty() {
        for class in gate::action_classes(update) {
            if policy.denied_actions.contains(&class) {
                return Ok(Some(format!("Action denied by policy: {}", class.name())));
            }
        }
    }
    if policy.denied_apps.is_empty() && privacy.excluded_apps.is_empty() {
        return Ok(None);
    }
    let active_app = match risk_capture(work, evidence, Duration::ZERO).await {
        Ok(obs) => obs
            .active_window
            .as_ref()
            .and_then(|window| window.app.clone()),
        Err(ControlError::Desktop(_)) => None,
        Err(error) => return Err(error),
    };
    // Pointer/key/text effects are judged by the foreground app; `focus_window`
    // and `launch_app` name their own target app, so both are checked.
    let targeted = gate::targeted_app(update, active_app.as_deref());
    let candidates: Vec<&str> = active_app
        .as_deref()
        .into_iter()
        .chain(targeted.as_deref())
        .collect();
    for app in &candidates {
        if gate::app_denied(&policy.denied_apps, Some(app)) {
            return Ok(Some(format!("App denied by policy: {app}")));
        }
    }
    // Excluded apps also withhold the observation behind these actions.
    for app in &candidates {
        if gate::app_denied(&privacy.excluded_apps, Some(app)) {
            return Ok(Some(format!(
                "Observation withheld by privacy policy: {app}"
            )));
        }
    }
    Ok(None)
}

impl SafetyAdmission {
    pub async fn decide(
        &self,
        update: &Update,
        work: &mut Work,
    ) -> Result<AdmissionDecision, ControlError> {
        super::ControlValidation::update(update)?;
        let mode = work.ctx.execution_mode;
        if mode == ExecutionMode::Guide {
            return Ok(AdmissionDecision::Block(
                "Desktop input is disabled in Guide mode".into(),
            ));
        }
        if mode == ExecutionMode::DryRun {
            let frame = work.before().await?;
            let action = match update {
                Update::Ready(Action::Wait(delay)) => super::ResolvedAction::wait(&frame, *delay),
                Update::Ready(Action::WaitOn { on, max_ms }) => {
                    super::ResolvedAction::wait_on(&frame, on.clone(), *max_ms)
                }
                Update::Ready(Action::Task { name, lasting }) => {
                    super::ResolvedAction::task(&frame, name.clone(), *lasting)
                }
                Update::Ready(Action::LookBack { seconds_ago }) => {
                    super::ResolvedAction::look_back(&frame, *seconds_ago)
                }
                _ => work.resolve(update, &frame, frame.bounds).await?,
            };
            return Ok(AdmissionDecision::Plan(action));
        }
        if self.repeated {
            return Ok(AdmissionDecision::RepeatBlocked);
        }
        // Policy lists are enforced before any review: a denied app or action
        // class never reaches the model's advice or the confirmation card.
        let policy = work.config_policy.clone();
        let privacy = work.config_privacy.clone();
        // One frame per decision: every risk check below reuses this evidence.
        let mut evidence = None;
        let risk_age = work.risk_frame_max_age;
        if let Some(reason) = deny_by_policy(update, &policy, &privacy, work, &mut evidence).await?
        {
            return Ok(AdmissionDecision::Block(reason));
        }
        // `unknown_text_focus = "confirm"`: macOS could not positively identify
        // the focused field, so text entry asks for local confirmation instead
        // of being refused. Positive protection still blocks in the backend.
        let unknown_text_review = mode == ExecutionMode::Standard
            && work.unknown_text_focus == crate::config::UnknownTextFocus::Confirm
            && gate::is_text_entry(update)
            && work.desktop.text_focus_uncertain();
        let floor = if mode == ExecutionMode::StepConfirm {
            true
        } else if unknown_text_review {
            true
        } else if gate::single_backspace(update) {
            // A mandatory-floor decision always captures its own frame: the
            // reuse above exists for the optional risk advice, never for the
            // floor that a decider cannot waive.
            !gate::editable(&work.capture(work.capture_request.clone()).await?)
        } else {
            gate::policy_requires_review(
                update,
                work.review_policy,
                &work.config_policy.review_actions,
            )
        };
        // A key chord may move focus to another field; later text steps of the
        // same block must not reuse focus evidence gathered before it.
        if matches!(update, Update::Ready(Action::Key { .. })) {
            work.focus_editable = None;
        }
        // A decider never receives an opportunity to waive the mandatory floor.
        if !floor {
            let (editable, frame) = match update {
                Update::Ready(Action::Text(_)) if mode == ExecutionMode::Standard => {
                    // Focus evidence is optional: unavailable capture stays None (fail-closed)
                    // instead of aborting before execution or post-action verification.
                    // A following step of a fast block types into the same focused
                    // field the block's first step already checked, so it reuses
                    // that evidence instead of capturing the screen again.
                    let editable = match (work.fast_follow, work.focus_editable) {
                        (true, Some(known)) => Some(known),
                        // Focus evidence gates a safety decision: like the
                        // policy lists and the floor, it never reuses an
                        // older frame; within this decision it still reuses
                        // the one frame already captured above.
                        _ => match risk_capture(work, &mut evidence, Duration::ZERO).await {
                            Ok(obs) => Some(gate::editable(&obs)),
                            Err(ControlError::Desktop(_)) => None,
                            Err(error) => return Err(error),
                        },
                    };
                    work.focus_editable = editable;
                    (editable, None)
                }
                Update::Ready(Action::Click {
                    target: Target::Point(_),
                    ..
                }) if self.visual_context => (
                    None,
                    Some(risk_capture(work, &mut evidence, risk_age).await?.frame),
                ),
                _ => (None, None),
            };
            // Reduced and Unattended skip optional Decider risk advice.
            if work.review_policy != crate::config::ReviewPolicy::Standard {
                work.decider_calls_saved += 1;
                return Ok(AdmissionDecision::Allow);
            }
            // A risk question already answered `Allow` for this exact action
            // on this exact frame (prefetched while the model was still
            // writing the turn) replaces the optional decider call. Review,
            // errors and stale frames are never cached or reused.
            if let Some(id) = work.last.as_ref().map(|o| o.observation_id)
                && let Some(cache) = &work.verdicts
                && cache.take_allow(&crate::control::verdict_cache::VerdictKey {
                    observation_id: id,
                    action: crate::control::verdict_cache::digest(update),
                    editable,
                })
            {
                work.decider_calls_saved += 1;
                return Ok(AdmissionDecision::Allow);
            }
            let input = RiskInput {
                update: update.clone(),
                frame,
            };
            match work
                .decide(|decider, ctx| decider.risk_escalation_with_focus(ctx, input, editable))
                .await
            {
                Ok(RiskEscalation::Allow) => return Ok(AdmissionDecision::Allow),
                Ok(RiskEscalation::Review) | Err(ModelError::DeadlineExceeded) => {}
                Err(ModelError::Transport(reason)) => {
                    tracing::warn!(%reason, "Risk advice unavailable, requesting review");
                }
                Err(error) => return Err(error.into()),
            }
        } else {
            work.decider_calls_saved += 1;
        }
        Ok(AdmissionDecision::Review {
            review_id: self.review_id,
        })
    }
}

impl super::ResolvedAction {
    pub(super) fn wait(frame: &super::Observation, delay: Duration) -> Self {
        Self {
            observation_id: frame.observation_id,
            bounds: frame.bounds,
            step: super::ResolvedStep::Wait(delay),
        }
    }

    pub(super) fn wait_on(frame: &super::Observation, on: super::WaitOn, max_ms: u64) -> Self {
        Self {
            observation_id: frame.observation_id,
            bounds: frame.bounds,
            step: super::ResolvedStep::WaitOn { on, max_ms },
        }
    }

    pub(super) fn task(frame: &super::Observation, name: Option<String>, lasting: bool) -> Self {
        Self {
            observation_id: frame.observation_id,
            bounds: frame.bounds,
            step: super::ResolvedStep::Task { name, lasting },
        }
    }

    pub(super) fn look_back(frame: &super::Observation, seconds_ago: u64) -> Self {
        Self {
            observation_id: frame.observation_id,
            bounds: frame.bounds,
            step: super::ResolvedStep::LookBack { seconds_ago },
        }
    }
}
