//! Bounded requests share admission, usage settlement and record framing.
//! HTTP brains also share one transcript, tool and retry lifecycle.
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

use futures::{FutureExt, StreamExt};
use reqwest::RequestBuilder;
use serde_json::Value;
use tokio::sync::{Mutex, MutexGuard};
use tokio::time::{Instant, timeout_at};

use super::usage::{Billing, gemini_usage};
use crate::{
    config::ProviderCacheConfig,
    control::{Evidence, ResultMsg},
    models::{
        Brain, BrainEvent, BrainInput, Ctx, Input, ModelError, Output, ProfileConfig, Verdict,
        brain::{
            MotorMode, Usage, UsageMeter, Vision, anthropic,
            chat::Call,
            history::{HttpEpoch, declarations_for_mode},
            media, ollama,
            tools::{self, FinishOnSuccess, Scene},
            transport::{
                AttemptError, Events, Records, Recovery, Transport, invalid_response, output,
            },
        },
    },
};

/// Best-effort parse of a complete streamed call, for an advisory warm-up
/// only: a descriptive query on one of the pointer tools. Anything else is
/// ignored; the accepted batch is still parsed and checked in full later.
fn preview_query(name: &str, arguments: &str) -> Option<String> {
    if !matches!(name, "click" | "move" | "scroll") {
        return None;
    }
    let value: Value = serde_json::from_str(arguments).ok()?;
    let target = value.get("target")?;
    let text = target
        .as_str()
        .or_else(|| target.get("query").and_then(Value::as_str))?;
    let text = text.trim();
    // Coordinates and serialized envelopes are not grounding queries.
    if text.is_empty() || text.starts_with('{') || text.parse::<f64>().is_ok() {
        return None;
    }
    Some(text.to_owned())
}

/// A complete streamed call's arguments (a JSON object), validated exactly as
/// the accepted batch will validate them. Advisory: only used to start a risk
/// question early; the answer is reused only for the identical action on the
/// identical observation.
fn preview_call_update(name: &str, arguments: &str) -> Option<crate::control::Update> {
    let args: Value = serde_json::from_str(arguments).ok()?;
    let (update, _) = crate::models::brain::tools::checked(
        crate::models::brain::MotorMode::Unspecified,
        name,
        args,
        true,
    )
    .ok()?;
    Some(update)
}

/// One closed action_block step as `Update::Ready(action)`: the step's own
/// action, validated by the same parser the accepted block uses. The owner
/// prefetches risk for the step, so admission later can reuse it.
fn preview_step_update(
    motor: crate::models::brain::MotorMode,
    step: Value,
    chat: bool,
) -> Option<crate::control::Update> {
    use crate::control::Update;
    let (Update::Block(block), _) = crate::models::brain::tools::checked(
        motor,
        "action_block",
        serde_json::json!({"steps": [step]}),
        chat,
    )
    .ok()?
    else {
        return None;
    };
    Some(Update::Ready(block.steps().first()?.clone().into()))
}

/// The grounding query of one closed action_block step, validated exactly as
/// the accepted block will be; anything else is ignored.
fn preview_step_query(
    motor: crate::models::brain::MotorMode,
    step: Value,
    chat: bool,
) -> Option<String> {
    use crate::control::Update;
    let (Update::Block(block), _) = crate::models::brain::tools::checked(
        motor,
        "action_block",
        serde_json::json!({"steps": [step]}),
        chat,
    )
    .ok()?
    else {
        return None;
    };
    let step = block.steps().first()?.clone();
    let action = match Update::Ready(step.into()) {
        Update::Ready(action) => action,
        _ => return None,
    };
    let target = match &action {
        crate::control::Action::Click { target, .. }
        | crate::control::Action::Move { target }
        | crate::control::Action::Scroll { target, .. } => target,
        _ => return None,
    };
    match target {
        crate::models::Target::Query(q) => {
            let text = q.trim();
            if text.is_empty() || text.starts_with('{') || text.parse::<f64>().is_ok() {
                None
            } else {
                Some(text.to_owned())
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod preview_tests {
    use super::preview_query;

    #[test]
    fn only_complete_query_targets_preview() {
        assert_eq!(
            preview_query("click", r#"{"target":"Save"}"#),
            Some("Save".into())
        );
        assert_eq!(
            preview_query("click", r#"{"target":{"query":" Issues tab "}}"#),
            Some("Issues tab".into())
        );
        // Coordinates and incomplete JSON never warm a grounding query.
        assert_eq!(
            preview_query("click", r#"{"target":{"point":{"x":0.1,"y":0.2}}}"#),
            None
        );
        assert_eq!(preview_query("click", r#"{"target":"Sa"#), None);
        // Only pointer tools with a query target are useful.
        assert_eq!(preview_query("type", r#"{"text":"Save"}"#), None);
    }
}

pub(in crate::models) enum Reports<'a> {
    Cumulative(Option<&'a UsageMeter>),
    Gateway(Option<&'a UsageMeter>),
}

pub(in crate::models) fn request_timeout(billing: &Billing, profile_secs: Option<u64>) -> Duration {
    Duration::from_secs(
        billing
            .route()
            .map(|r| r.timeout_secs)
            .or(profile_secs)
            .unwrap_or(60),
    )
}

/// Provider counters are cumulative within one attempt. The last report
/// survives cancellation, invalid tools and rate-limited retries.
pub(in crate::models) struct BoundedWire<'a> {
    records: Records,
    deadline: Instant,
    billing: &'a Billing,
    _permit: Option<MutexGuard<'a, ()>>,
    reports: Reports<'a>,
    report: Value,
    anthropic: bool,
}

impl<'a> BoundedWire<'a> {
    pub(in crate::models) async fn start(
        ctx: &Ctx,
        billing: &'a Billing,
        timeout_secs: Option<u64>,
        reports: Reports<'a>,
        request: impl FnOnce() -> RequestBuilder,
    ) -> Result<Self, AttemptError> {
        // A fresh deadline covers admission, headers and the entire response body.
        let deadline = Instant::now()
            .checked_add(request_timeout(billing, timeout_secs))
            .unwrap_or(ctx.deadline);
        let (permit, records) = timeout_at(deadline, async {
            let permit = billing.reserve_http().await?;
            ctx.check_budget()?;
            Ok::<_, AttemptError>((permit, Records::attempt(request()).await?))
        })
        .await
        .map_err(|_| ModelError::DeadlineExceeded)??;
        Ok(Self {
            records,
            deadline,
            billing,
            _permit: permit,
            reports,
            report: Value::Null,
            anthropic: false,
        })
    }

    pub(in crate::models) async fn next(&mut self) -> Result<Option<Value>, AttemptError> {
        let Some(mut event) = timeout_at(self.deadline, self.records.next_attempt())
            .await
            .map_err(|_| ModelError::DeadlineExceeded)??
        else {
            return Ok(None);
        };
        if let Reports::Gateway(meter) = self.reports {
            self.billing.gateway_usage(meter, &event);
        } else if event.get("usageMetadata").is_some() {
            self.report = gemini_usage(&event["usageMetadata"]);
        } else if event.get("eval_count").is_some() || event.get("prompt_eval_count").is_some() {
            self.report = ollama::usage(&event);
        } else if event.pointer("/message/usage").is_some() || self.anthropic {
            self.anthropic = true;
            anthropic::read_usage(&mut self.report, &event);
        } else if event["response"]["usage"].is_object() {
            self.report = event["response"]["usage"].take();
        } else if event["usage"].is_object() {
            self.report = event["usage"].take();
        }
        Ok(Some(event))
    }
}

impl Drop for BoundedWire<'_> {
    fn drop(&mut self) {
        if self.report.is_object() {
            if self.anthropic {
                anthropic::usage(&mut self.report);
            }
            if let Reports::Cumulative(Some(meter)) = self.reports {
                meter.record(&self.report);
            }
            self.billing.settle_usage(&self.report);
        }
    }
}

pub(in crate::models) struct Assistant {
    pub text: String,
    pub calls: Vec<Call>,
    pub items: Vec<Value>,
}

pub(in crate::models) trait Codec: Clone + Send + Sync + 'static {
    type Reply: Default + Send;
    const CHAT: bool = false;
    fn drain_usage(&self) -> bool {
        true
    }

    fn user(&self, text: &str) -> Value;
    fn attach_image(
        &self,
        turn: &mut Vec<Value>,
        data: String,
        detail: &str,
    ) -> Result<(), ModelError>;
    fn prune_images(&self, turn: &mut [Value]);
    /// Text a chat protocol can append in place of a repeated image. `None`
    /// (stateless protocols) means the caller always attaches the image.
    fn unchanged_screen(&self) -> Option<Value> {
        None
    }
    fn answer(&self, call: &Call, result: &Value) -> Value;
    fn answers(&self, items: Vec<Value>) -> Vec<Value> {
        items
    }
    fn merge_user(&self, _last: &Value, _next: &mut Value) -> Result<bool, ModelError> {
        Ok(false)
    }
    fn request(
        &self,
        config: &Settings,
        tools: Vec<Value>,
        epoch: &HttpEpoch,
        messages: &[Value],
        turn: &[Value],
    ) -> RequestBuilder;
    fn absorb(&self, reply: &mut Self::Reply, record: Value) -> Result<bool, AttemptError>;
    fn text(reply: &Self::Reply) -> &str;
    /// Streamed calls whose JSON arguments have just become complete, in
    /// arrival order, drained once. Advisory: used only to warm a grounding
    /// cache before the batch is accepted. Default: none.
    fn take_previews(_reply: &mut Self::Reply) -> Vec<(String, String, String)> {
        Vec::new()
    }
    /// Steps of a streamed `action_block` whose JSON object is already
    /// closed, as `(tool name, step value)`, in arrival order, drained once.
    /// Advisory like `take_previews`: only used to warm a grounding query.
    fn take_closed_steps(_reply: &mut Self::Reply) -> Vec<(String, Value)> {
        Vec::new()
    }
    fn finish(
        &self,
        reply: Self::Reply,
        completed: bool,
        done: bool,
    ) -> Result<Assistant, ModelError>;
}

#[derive(Clone)]
pub(in crate::models) struct Settings {
    pub transport: Transport,
    pub model: Option<String>,
    pub motor: MotorMode,
    pub cache: ProviderCacheConfig,
    /// True when `cache.prompt_cache_key` was generated here rather than
    /// written by the operator: `routed` then refines it with the provider
    /// name and role so every binding gets its own stable shard.
    auto_cache_key: bool,
    vision: Vision,
    timeout_secs: Option<u64>,
    blocks: bool,
    /// Do not re-attach a frame identical to the last one sent in this chat
    /// epoch (chat protocols only; stateless protocols must resend pixels).
    frame_dedup: bool,
    billing: Billing,
    usage: UsageMeter,
}

/// A stable, opaque KV-cache routing key (at most 35 ASCII chars, zero PII):
/// `wd-` plus the 128-bit hash of the parts joined by a separator. The same
/// provider + model + endpoint (and, once routed, role) always maps to the
/// same key, so consecutive turns and restarted sessions share a cache shard
/// like Freefall's `prompt_cache_key`, while no model name, host or key ever
/// appears in the request.
fn derive_cache_key(parts: &[&str]) -> String {
    format!(
        "wd-{:032x}",
        xxhash_rust::xxh3::xxh3_128(parts.join("\u{1f}").as_bytes())
    )
}

type Sessions = Mutex<HashMap<String, Arc<Mutex<Transcript>>>>;

#[derive(Clone)]
pub(in crate::models) struct Client<C> {
    config: Settings,
    codec: C,
    sessions: Arc<Sessions>,
}

#[derive(Default)]
struct Transcript {
    epoch: HttpEpoch,
    messages: Vec<Value>,
    pending: Vec<Call>,
    finish_rule: FinishOnSuccess,
    results: Vec<Value>,
    scene: Scene,
    seq: u64,
    generation: Option<u64>,
    completed: usize,
    merged: Option<Value>,
    /// A look_back image waiting for the tool result it belongs to.
    recall: Option<(String, Arc<image::RgbaImage>)>,
}

enum AfterTools {
    Pending,
    Respond(Vec<Value>),
    Finished,
}

impl Transcript {
    fn enter(&mut self, generation: u64) -> Result<(), ModelError> {
        if self.generation.is_some_and(|last| last > generation) {
            return Err(ModelError::Cancelled);
        }
        if self.generation != Some(generation) {
            // Never replay unanswered tools on a new generation.
            self.messages.truncate(self.completed);
            if let Some(original) = self.merged.take() {
                self.messages.push(original);
                self.completed += 1;
            }
            self.epoch.abort_staged();
            self.pending.clear();
            self.finish_rule = FinishOnSuccess::Never;
            self.results.clear();
            self.recall = None;
            self.generation = Some(generation);
            self.scene = Scene::default();
        }
        Ok(())
    }

    fn tool_results(
        &mut self,
        codec: &impl Codec,
        id: &str,
        result: &ResultMsg,
    ) -> Result<AfterTools, ModelError> {
        let next = self
            .pending
            .get(self.results.len())
            .filter(|call| call.id == id)
            .ok_or_else(|| ModelError::Protocol("Unexpected tool result".into()))?;
        let finish = self.pending.len() == 1
            && matches!(
                (self.finish_rule, result),
                (FinishOnSuccess::OnExecuted, ResultMsg::Executed { .. })
                    | (
                        FinishOnSuccess::OnConfirmed,
                        ResultMsg::Verified(Evidence {
                            verdict: Verdict::Confirmed { .. },
                            ..
                        })
                    )
            );
        let answer = codec.answer(next, &result.wire_payload());
        if self.results.len() + 1 < self.pending.len() {
            self.results.push(answer);
            return Ok(AfterTools::Pending);
        }
        // Keep the final output staged until the server accepts it.
        let mut answers = self.results.clone();
        answers.push(answer);
        let answers = codec.answers(answers);
        if finish {
            self.messages.extend(answers);
            self.pending.clear();
            self.results.clear();
            self.finish_rule = FinishOnSuccess::Never;
            self.merged = None;
            self.completed = self.messages.len();
            return Ok(AfterTools::Finished);
        }
        Ok(AfterTools::Respond(answers))
    }
}

impl<C: Codec> Client<C> {
    pub(in crate::models) fn create(
        codec: C,
        transport: Transport,
        profile: &ProfileConfig,
        motor: MotorMode,
        mut vision: Vision,
    ) -> Result<Self, ModelError> {
        if transport.websocket() {
            return Err(ModelError::Config("Expected an HTTP model endpoint".into()));
        }
        if let Some(edge) = profile.vision_max_edge {
            vision.vision_max_edge = edge;
        }
        let mut cache = profile.cache.clone().unwrap_or_default();
        // `None` means "not configured": generate a stable routing key. An
        // explicit empty string stays as written and suppresses the field.
        let generated_key = cache.prompt_cache_key.is_none();
        if generated_key {
            cache.prompt_cache_key = Some(derive_cache_key(&[
                &profile.adapter,
                profile.model_id().as_deref().unwrap_or_default(),
                profile.endpoint.as_deref().unwrap_or_default(),
            ]));
        }
        Ok(Self {
            config: Settings {
                transport,
                model: profile.model_id(),
                motor,
                cache,
                auto_cache_key: generated_key,
                vision: vision.validate()?,
                timeout_secs: profile.timeout_secs,
                blocks: false,
                // Off until the router enables it from `[control] frame_dedup`
                // (plain `brain::build` clients keep re-sending every frame).
                frame_dedup: false,
                billing: Billing::default(),
                usage: UsageMeter::default(),
            },
            codec,
            sessions: Arc::default(),
        })
    }

    pub(in crate::models) fn routed(mut self, billing: Billing, blocks: bool) -> Self {
        let config = &mut self.config;
        // A local engine without a model selector must stay unnamed even
        // when it speaks a protocol whose hosted preset has a default.
        if let Some(route) = billing.route() {
            config.model.clone_from(&route.model);
            if let Some(edge) = route.vision_max_edge {
                config.vision.vision_max_edge = edge;
            }
            if config.auto_cache_key {
                config.cache.prompt_cache_key = Some(derive_cache_key(&[
                    &route.provider_name,
                    route.model.as_deref().unwrap_or_default(),
                    route.endpoint.as_str(),
                    route.role.as_str(),
                ]));
            }
        }
        config.billing = billing;
        config.blocks = blocks;
        self
    }

    /// Turn off re-upload de-duplication for this client (used by tests that
    /// compare the exact number of image uploads).
    pub(in crate::models) fn with_frame_dedup(mut self, on: bool) -> Self {
        self.config.frame_dedup = on;
        self
    }

    async fn complete(
        &self,
        ctx: &Ctx,
        epoch: &HttpEpoch,
        retry: bool,
        prior: &[Value],
        turn: &[Value],
        events: &Events<BrainEvent>,
    ) -> Result<Assistant, AttemptError> {
        let cfg = &self.config;
        let mut tools = declarations_for_mode(cfg.motor, epoch.mode(), cfg.blocks);
        if C::CHAT && epoch.mode() != crate::control::ExecutionMode::Guide {
            tools::allow_finish_on_success(&mut tools);
        }

        let mut wire = BoundedWire::start(
            ctx,
            &cfg.billing,
            cfg.timeout_secs,
            Reports::Cumulative(Some(&cfg.usage)),
            || {
                if retry {
                    cfg.usage.record_retry();
                }
                epoch.count_upload(&cfg.usage);
                self.codec.request(cfg, tools, epoch, prior, turn)
            },
        )
        .await?;
        let mut reply = C::Reply::default();
        let mut completed = false;
        while let Some(record) = wire.next().await.map_err(|e| {
            if C::text(&reply).is_empty() {
                e
            } else {
                e.non_retryable()
            }
        })? {
            if completed {
                continue;
            }
            let offset = C::text(&reply).len();
            completed = self
                .codec
                .absorb(&mut reply, record)
                .map_err(|e| if offset == 0 { e } else { e.non_retryable() })?;
            let delta = &C::text(&reply)[offset..];
            if !delta.is_empty() {
                events.emit(BrainEvent::TextDelta(delta.into())).await?;
            }
            // Mid-stream only: once the stream completes, the accepted batch
            // emits its real updates. A preview is advisory and never acts.
            let previews = C::take_previews(&mut reply);
            if !completed {
                for (_, name, arguments) in previews {
                    if let Some(query) = preview_query(&name, &arguments) {
                        ctx.note_query_preview(&query);
                    }
                    // A complete single-call argument object: the accepted
                    // batch will carry exactly this update. Hand it to the
                    // owner so it can start the risk question early.
                    if let Some(update) = preview_call_update(&name, &arguments) {
                        ctx.note_update_preview(&update);
                    }
                }
                // A streamed action_block reports each step as soon as that
                // step's JSON object closes, so a grounded click inside the
                // block warms the next-locate slot before the block is whole.
                for (name, step) in C::take_closed_steps(&mut reply) {
                    if name != "action_block" {
                        continue;
                    }
                    if let Some(query) = preview_step_query(cfg.motor, step.clone(), C::CHAT) {
                        ctx.note_query_preview(&query);
                    }
                    // The same closed step as it will be admitted (a one-step
                    // block): risk can start before the rest of the block is
                    // written.
                    if let Some(update) = preview_step_update(cfg.motor, step, C::CHAT) {
                        ctx.note_update_preview(&update);
                    }
                }
            }
            if completed && !self.codec.drain_usage() {
                break;
            }
        }
        Ok(self.codec.finish(reply, completed, wire.records.done)?)
    }

    async fn respond(
        &self,
        ctx: &Ctx,
        history: &mut Transcript,
        mut turn: Vec<Value>,
        scene: Scene,
        item: &BrainInput,
        events: &Events<BrainEvent>,
    ) -> Result<(), ModelError> {
        let config = &self.config;
        let mut prior = history.messages.as_slice();
        if let Some((last, rest)) = prior.split_last()
            && let Some(first) = turn.first_mut()
            && self.codec.merge_user(last, first)?
        {
            prior = rest;
        }
        let prior_len = prior.len();
        let mut recovery = Recovery::default();
        let (calls, updates, finish_rule, text) = loop {
            let reply = match self
                .complete(
                    ctx,
                    &history.epoch,
                    recovery.attempts() > 0,
                    prior,
                    &turn,
                    events,
                )
                .await
            {
                Ok(reply) => reply,
                Err(e) if e.retryable => {
                    recovery.retry(e.error)?;
                    tokio::time::sleep(std::time::Duration::from_millis(
                        100 * recovery.attempts() as u64,
                    ))
                    .await;
                    continue;
                }
                Err(e) => return Err(e.error),
            };
            let mut ids = HashSet::new();
            if reply
                .calls
                .iter()
                .any(|c| c.id.trim().is_empty() || !ids.insert(&c.id))
            {
                return Err(invalid_response());
            }
            turn.extend(reply.items);
            match history
                .epoch
                .batch(config.motor, reply.calls.iter(), C::CHAT, config.blocks)
            {
                Ok((updates, finish)) => break (reply.calls, updates, finish, reply.text),
                Err(batch) => {
                    recovery.retry(batch.error)?;
                    let answers = reply
                        .calls
                        .iter()
                        .zip(batch.responses)
                        .map(|(call, feedback)| self.codec.answer(call, &feedback))
                        .collect();
                    turn.extend(self.codec.answers(answers));
                }
            }
        };
        // Without de-duplication the stored turn keeps no image (every next
        // request attaches its own). With de-duplication the newest image
        // stays in history so an unchanged screen can re-use it.
        if history.epoch.sending_image()
            && !(config.frame_dedup && C::CHAT && history.epoch.uploaded_fresh_image())
        {
            self.codec.prune_images(&mut turn);
        }
        history.epoch.accepted(events).await?;
        history.epoch.stage(item, &text);
        history.scene = scene;
        // If a takeover aborts a turn merged with a previous user message,
        // preserve the last committed tool results.
        if prior_len < history.completed && !calls.is_empty() {
            history.completed = prior_len;
            history.merged = history.messages.pop();
        }
        history.messages.truncate(prior_len);
        history.messages.extend(turn);
        history.pending = calls;
        history.finish_rule = finish_rule;
        history.results.clear();
        if history.pending.is_empty() {
            history.merged = None;
            history.completed = history.messages.len();
            history.epoch.commit_staged();
            history.epoch.finished(events).await?;
        } else {
            for (call, update) in history.pending.iter().zip(updates) {
                events
                    .emit(scene.event(ctx, &mut history.seq, call.id.clone(), update))
                    .await?;
            }
        }
        Ok(())
    }
}

impl<C: Codec> Brain for Client<C> {
    fn retire_session<'a>(&'a self, session_id: &'a str) -> futures::future::BoxFuture<'a, ()> {
        Box::pin(async move {
            self.sessions.lock().await.remove(session_id);
        })
    }
    fn usage(&self) -> Usage {
        self.config.usage.snapshot()
    }

    fn open(&self, mut ctx: Ctx, input: Input<BrainInput>) -> Output<BrainEvent> {
        let client = self.clone();
        output(ctx.clone(), move |events| async move {
            let session = client
                .sessions
                .lock()
                .await
                .entry(ctx.session_id.clone())
                .or_default()
                .clone();
            let mut input = Box::pin(input.peekable());
            let mut screen = None;
            let mut after_finish = false;
            while let Some(item) = input.next().await {
                tokio::task::consume_budget().await;
                let mut history = session.lock().await;
                history.enter(ctx.generation_id)?;
                let idle = history.pending.is_empty();
                if history
                    .epoch
                    .prepare(&ctx, &item, idle, &client.config.usage, &events)
                    .await?
                {
                    history.messages.clear();
                    history.completed = 0;
                    history.scene = Scene::default();
                    if matches!(item, BrainInput::RotateEpoch(_)) {
                        screen = None;
                    }
                }
                ctx.memory.snapshot = None;
                let mut turn = match item {
                    BrainInput::FlushEpoch { .. } | BrainInput::RotateEpoch(_) => continue,
                    BrainInput::Observation {
                        observation,
                        scene_revision,
                    } => {
                        screen = Some((observation, scene_revision));
                        continue;
                    }
                    BrainInput::Text(ref text) => {
                        if !idle {
                            return Err(ModelError::Protocol("Missing tool results".into()));
                        }
                        vec![client.codec.user(text)]
                    }
                    BrainInput::ToolResult {
                        ref command_id,
                        ref result,
                    } => match history.tool_results(&client.codec, command_id, result)? {
                        AfterTools::Pending => {
                            history.epoch.stage(&item, "");
                            continue;
                        }
                        AfterTools::Respond(answers) => answers,
                        AfterTools::Finished => {
                            screen = None;
                            after_finish = true;
                            history.epoch.stage(&item, "");
                            history.epoch.commit_staged();
                            history.epoch.finished(&events).await?;
                            continue;
                        }
                    },
                    BrainInput::Recall { command_id, frame } => {
                        history.recall = Some((command_id, frame));
                        continue;
                    }
                    BrainInput::Audio(_) => {
                        return Err(ModelError::Config(
                            "Transcribe audio before sending it to a chat model".into(),
                        ));
                    }
                };
                let finished = std::mem::take(&mut after_finish);
                if screen.is_none() || history.pending.len() > 1 || finished || (!C::CHAT && !idle)
                {
                    for _ in 0..64 {
                        let Some(Some(BrainInput::Observation { .. })) =
                            input.as_mut().peek().now_or_never()
                        else {
                            break;
                        };
                        if let Some(BrainInput::Observation {
                            observation,
                            scene_revision,
                        }) = input.next().await
                        {
                            screen = Some((observation, scene_revision));
                        }
                    }
                }
                // A look_back frame rides with its own tool answer, never as
                // the current scene: coordinates read from it stay stale.
                if let Some((command_id, frame)) = history.recall.take()
                    && matches!(&item, BrainInput::ToolResult { command_id: id, .. } if *id == command_id)
                {
                    let vision = &client.config.vision;
                    let image = media::jpeg(frame, vision.vision_max_edge).await?;
                    client
                        .codec
                        .attach_image(&mut turn, image, &vision.image_detail)?;
                } else if let Some(pending) = history.recall.take() {
                    history.recall = Some(pending);
                }
                let mut scene = history.scene;
                if let Some((o, revision)) = screen.take() {
                    history.epoch.offer(&o, revision, &mut scene);
                    // A chat epoch that already sent this exact picture (same
                    // screen signature, size and scene revision) does not
                    // upload it again: the model is told the screen is
                    // unchanged and the previous image stays in the turn. A
                    // stateless protocol must resend pixels, so it never skips.
                    let dedup = client.config.frame_dedup && C::CHAT;
                    let repeat = dedup && history.epoch.frame_unchanged(&o, revision);
                    if repeat {
                        if let Some(note) = client.codec.unchanged_screen() {
                            turn.push(note);
                        }
                        history.epoch.mark_uploaded(false);
                    } else {
                        let vision = &client.config.vision;
                        let image = media::jpeg(o.frame.clone(), vision.vision_max_edge).await?;
                        client
                            .codec
                            .attach_image(&mut turn, image, &vision.image_detail)?;
                        history.epoch.note_frame_sent(&o, revision);
                        history.epoch.mark_uploaded(true);
                        // The fresh image replaces every older screenshot: the
                        // request keeps exactly one picture, the newest.
                        if dedup {
                            client.codec.prune_images(&mut history.messages);
                        }
                    }
                }
                client
                    .respond(&ctx, &mut history, turn, scene, &item, &events)
                    .await?;
            }
            Ok(())
        })
    }
}
