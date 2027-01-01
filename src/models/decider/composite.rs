//! Local decisions with an optional model-backed fallback.
use super::*;
use crate::control::{Action, ExecutionMode};
use std::time::Duration;

#[derive(Clone)]
pub struct CompositeDecider {
    local: LocalDecider,
    remote: Option<Arc<dyn Decider>>,
}

impl CompositeDecider {
    pub fn new(local: LocalDecider, remote: Option<Arc<dyn Decider>>) -> Self {
        Self { local, remote }
    }
}

pub fn build(
    profile: &ProfileConfig,
    key: Option<&str>,
    wake_words: Vec<String>,
) -> Result<Arc<dyn Decider>, ModelError> {
    let local = LocalDecider { wake_words };
    match profile.adapter.as_str() {
        "local" => Ok(Arc::new(local)),
        "disabled" => super::build(profile, key),
        _ => Ok(Arc::new(CompositeDecider::new(
            local,
            Some(super::build(profile, key)?),
        ))),
    }
}

impl Decider for CompositeDecider {
    fn addressability(&self, ctx: Ctx, transcript: String) -> Decision<AddressabilityVerdict> {
        self.addressability_with_context(ctx, transcript, Vec::new())
    }
    fn addressability_with_context(
        &self,
        ctx: Ctx,
        transcript: String,
        lines: Vec<String>,
    ) -> Decision<AddressabilityVerdict> {
        let lines = recent(lines);
        let local =
            self.local
                .addressability_with_context(ctx.clone(), transcript.clone(), lines.clone());
        let remote = self.remote.clone();
        Box::pin(async move {
            match (local.await?, remote) {
                (AddressabilityVerdict::Uncertain, Some(remote)) => {
                    remote
                        .addressability_with_context(ctx, transcript, lines)
                        .await
                }
                (verdict, _) => Ok(verdict),
            }
        })
    }
    fn verify_frames(&self, ctx: Ctx, input: VerifyFramesInput) -> Decision<Verdict> {
        let local = self.local.verify_frames(ctx.clone(), input.clone());
        let remote = self.remote.clone();
        Box::pin(async move {
            match (local.await?, remote) {
                (Verdict::Uncertain { .. }, Some(remote)) => remote.verify_frames(ctx, input).await,
                (verdict, _) => Ok(verdict),
            }
        })
    }
    fn assess_condition(&self, ctx: Ctx, input: ConditionInput) -> Decision<ConditionVerdict> {
        let Some(remote) = self.remote.clone() else {
            return self.local.assess_condition(ctx, input);
        };
        Box::pin(async move {
            let decision = remote.assess_condition(ctx.clone(), input);
            Ok(cancellable(&ctx, decision)
                .await
                .unwrap_or_else(|_| ConditionVerdict::Uncertain {
                    reason: "Visual condition check unavailable".into(),
                }))
        })
    }

    fn risk_escalation(&self, ctx: Ctx, input: RiskInput) -> Decision<RiskEscalation> {
        self.risk_escalation_with_focus(ctx, input, None)
    }

    fn risk_escalation_with_focus(
        &self,
        mut ctx: Ctx,
        input: RiskInput,
        editable: Option<bool>,
    ) -> Decision<RiskEscalation> {
        let local = self.local.risk_escalation(ctx.clone(), input.clone());
        let remote = self.remote.clone();
        Box::pin(async move {
            let verdict = local.await?;
            let Some(remote) = remote else {
                return Ok(verdict);
            };
            if verdict == RiskEscalation::Review {
                return Ok(verdict);
            }
            if ctx.execution_mode == ExecutionMode::Standard {
                let routine = match &input.update {
                    Update::Ready(Action::Move { .. } | Action::Scroll { .. }) => true,
                    Update::Ready(Action::Text(text)) => {
                        editable == Some(true)
                            && !text.is_empty()
                            && !text
                                .chars()
                                .any(|c| c.is_control() && c != '\n' && c != '\r')
                    }
                    _ => false,
                };
                if routine {
                    return Ok(RiskEscalation::Allow);
                }
                ctx.deadline = ctx
                    .deadline
                    .min(tokio::time::Instant::now() + Duration::from_millis(250));
            }
            let decision = remote.risk_escalation(ctx.clone(), input);
            match cancellable(&ctx, decision).await {
                Err(ModelError::Cancelled) if ctx.cancellation_token.is_cancelled() => {
                    Err(ModelError::Cancelled)
                }
                Err(_) => Ok(RiskEscalation::Review),
                Ok(verdict) => Ok(verdict),
            }
        })
    }
    fn rerank_candidates(&self, ctx: Ctx, input: RerankInput) -> Decision<RerankVerdict> {
        let local = self.local.rerank_candidates(ctx.clone(), input.clone());
        let remote = self.remote.clone();
        Box::pin(async move {
            let count = input.candidates.len();
            let verdict = match (local.await?, remote) {
                (RerankVerdict::Uncertain, Some(remote)) => {
                    remote.rerank_candidates(ctx, input).await?
                }
                (verdict, _) => verdict,
            };
            Ok(match verdict {
                RerankVerdict::Selected { index } if index >= count => RerankVerdict::Uncertain,
                other => other,
            })
        })
    }
}

/// Local decider with a vision model consulted only when several candidates
/// tie on the deterministic label check. Ambiguous grounding otherwise fails
/// the action outright ("Ambiguous motor target"); one model look at the
/// screenshot resolves the tie. Risk review and addressability stay purely
/// local so routing cannot delay or weaken the safety gate.
#[derive(Clone)]
pub struct RerankFallback {
    local: LocalDecider,
    remote: Arc<dyn Decider>,
}

impl RerankFallback {
    pub fn new(local: LocalDecider, remote: Arc<dyn Decider>) -> Self {
        Self { local, remote }
    }
}

impl Decider for RerankFallback {
    fn addressability(&self, ctx: Ctx, transcript: String) -> Decision<AddressabilityVerdict> {
        self.local.addressability(ctx, transcript)
    }
    fn addressability_with_context(
        &self,
        ctx: Ctx,
        transcript: String,
        recent: Vec<String>,
    ) -> Decision<AddressabilityVerdict> {
        self.local
            .addressability_with_context(ctx, transcript, recent)
    }
    fn verify_frames(&self, ctx: Ctx, input: VerifyFramesInput) -> Decision<Verdict> {
        self.local.verify_frames(ctx, input)
    }
    fn risk_escalation(&self, ctx: Ctx, input: RiskInput) -> Decision<RiskEscalation> {
        self.local.risk_escalation(ctx, input)
    }
    fn rerank_candidates(&self, ctx: Ctx, input: RerankInput) -> Decision<RerankVerdict> {
        let local = self.local.rerank_candidates(ctx.clone(), input.clone());
        let remote = self.remote.clone();
        Box::pin(async move {
            let verdict = local.await?;
            match verdict {
                RerankVerdict::Uncertain => {
                    let count = input.candidates.len();
                    Ok(match remote.rerank_candidates(ctx, input).await {
                        Ok(RerankVerdict::Selected { index }) if index < count => {
                            RerankVerdict::Selected { index }
                        }
                        // A failed or out-of-range remote answer leaves the
                        // tie unresolved rather than picking arbitrarily.
                        _ => RerankVerdict::Uncertain,
                    })
                }
                other => Ok(other),
            }
        })
    }
}
