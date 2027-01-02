//! Line-delimited JSON-RPC. Only the transport writes to stdout.
use std::{collections::VecDeque, sync::Arc};

use base64::{Engine, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::io::{self, AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use crate::{
    control::{
        self, Action, ControlError, ControlHandle, ControlStatus, Envelope, SessionState, Update,
    },
    daemon::{DaemonIpc, GrantOwner},
    desktop::{CaptureRequest, DesktopError, Rect},
    host::{
        Assessment, Host, HostError, HostObservation, IpcHost, LocalHost, ObserveResult,
        ObserveToken, Rejection, ReviewId, SubmissionOutcome,
    },
    overlay::OverlayShape,
    ui_copy::ERR_MCP_BLOCKED,
};

#[derive(Debug, Error)]
pub enum McpError {
    #[error("MCP is unavailable")]
    Unavailable,
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Control(#[from] ControlError),
    #[error(transparent)]
    Host(#[from] HostError),
}

/// All desktop requests go through the owner. Stdout is reserved for JSON-RPC.
pub async fn serve_stdio(host: &LocalHost) -> Result<(), McpError> {
    serve_loop(host, BufReader::new(io::stdin()), io::stdout()).await
}

pub async fn serve_stdio_over_ipc(host: &IpcHost) -> Result<(), McpError> {
    serve_loop(host, BufReader::new(io::stdin()), io::stdout()).await
}

enum Packet {
    Request(Value),
    Response(Value),
}

impl Packet {
    fn calls(&self, tool: &str) -> bool {
        matches!(self, Packet::Request(value)
            if value["method"] == "tools/call" && value["params"]["name"] == tool)
    }
}

/// Run the stdio protocol on any pair of asynchronous streams.
pub async fn serve_rw(
    control: ControlHandle,
    reader: impl AsyncBufRead + Unpin,
    writer: impl AsyncWrite + Unpin,
) -> Result<(), McpError> {
    serve_loop(&LocalHost::new(control), reader, writer).await
}

pub use serve_rw as serve_rw_attached;

pub async fn serve_rw_over_ipc(
    ipc: Arc<dyn DaemonIpc>,
    reader: impl AsyncBufRead + Unpin,
    writer: impl AsyncWrite + Unpin,
) -> Result<(), McpError> {
    serve_loop(&IpcHost::new(ipc), reader, writer).await
}

async fn serve_loop(
    host: &dyn Host,
    mut reader: impl AsyncBufRead + Unpin,
    mut writer: impl AsyncWrite + Unpin,
) -> Result<(), McpError> {
    let mut line = Vec::new();
    let mut last_view = None;
    let mut queued = VecDeque::<Packet>::new();
    let mut eof = false;
    loop {
        let packet = match queued.pop_front() {
            Some(packet) => packet,
            None if eof => break,
            None => {
                if reader.read_until(b'\n', &mut line).await? == 0 {
                    break;
                }
                decode(&mut line)
            }
        };
        // Keep ordinary requests and responses ordered. A stop must still reach
        // the owner while a slow action or capture is waiting on the same pipe.
        let active = frame(host, packet, &mut last_view);
        tokio::pin!(active);
        let response = loop {
            tokio::select! {
                biased;
                response = &mut active => break response,
                read = reader.read_until(b'\n', &mut line), if !eof && queued.len() < 32 => {
                    if read? == 0 { eof = true; continue; }
                    let mut next = decode(&mut line);
                    if next.calls("session_stop") {
                        let status = host.status().await?;
                        if !matches!(status.state, SessionState::Paused | SessionState::Terminated | SessionState::Editing) {
                            let Some(reply) = frame(host, next, &mut None).await else { continue; };
                            next = Packet::Response(reply);
                        }
                    }
                    queued.push_back(next);
                }
            }
        };
        if let Some(response) = response {
            let mut encoded = serde_json::to_vec(&response)?;
            encoded.push(b'\n');
            writer.write_all(&encoded).await?;
            writer.flush().await?;
        }
    }
    Ok(())
}

fn decode(line: &mut Vec<u8>) -> Packet {
    let request = match serde_json::from_slice(line) {
        Ok(value) => Packet::Request(value),
        Err(_) => {
            Packet::Response(json!({"jsonrpc":"2.0","id":null,"error":error(-32700,"Parse error")}))
        }
    };
    line.clear();
    request
}

fn error(code: i32, message: impl Into<String>) -> Value {
    json!({"code": code, "message": message.into()})
}

async fn frame(host: &dyn Host, packet: Packet, last: &mut Option<SentView>) -> Option<Value> {
    let request = match packet {
        Packet::Request(request) => request,
        Packet::Response(response) => return Some(response),
    };
    let id = request.get("id");
    let method = request.get("method").and_then(Value::as_str);
    if request["jsonrpc"] != "2.0"
        || method.is_none()
        || id.is_some_and(|id| !id.is_string() && !id.is_i64() && !id.is_u64())
    {
        return Some(json!({"jsonrpc":"2.0","id":null,"error":error(-32600,"Invalid Request")}));
    }
    // Notifications carry no id. In particular, never run a fire-and-forget mutation.
    let id = id?;
    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
    let response = match dispatch(host, method?, params, last).await {
        Ok(result) => json!({"jsonrpc":"2.0", "id":id, "result":result}),
        Err(error) => json!({"jsonrpc":"2.0", "id":id, "error":error}),
    };
    Some(response)
}

async fn dispatch(
    host: &dyn Host,
    method: &str,
    params: Value,
    last: &mut Option<SentView>,
) -> Result<Value, Value> {
    if !params.is_object() {
        return Err(error(-32602, "Invalid params"));
    }
    match method {
        "initialize" => {
            let version = params["protocolVersion"]
                .as_str()
                .filter(|v| matches!(*v, "2024-11-05" | "2025-03-26" | "2025-06-18"))
                .unwrap_or("2025-11-25");
            Ok(json!({
                "protocolVersion":version,
                "capabilities":{"tools":{"listChanged":false}},
                "serverInfo":{"name":"workdive","version":env!("CARGO_PKG_VERSION")}
            }))
        }
        "ping" => Ok(json!({})),
        "tools/call" => call(host, params, last).await,
        "tools/list" => Ok(json!({"tools":tools()})),
        _ => Err(error(-32601, "Method not found")),
    }
}

fn tools() -> Value {
    let number = json!({"type":"integer","minimum":0});
    let text = json!({"type":"string"});
    let point = json!({
        "type":"object","required":["x","y"],
        "properties":{"x":{"type":"number","minimum":0,"maximum":1},"y":{"type":"number","minimum":0,"maximum":1}}
    });
    let target = json!({"type":"object","minProperties":1,"maxProperties":1,"additionalProperties":false,
        "properties":{"point":point,"query":text}});
    let positive = json!({"type":"integer","minimum":1});
    let rect = json!({"type":"object","required":["x","y","width","height"],
        "properties":{"x":{"type":"integer"},"y":{"type":"integer"},"width":positive,"height":positive}});
    let envelope = json!({
        "type":"object","required":["session_id","generation_id","seq","command_id","scene_revision"],
        "properties":{"session_id":text,"generation_id":number,"seq":number,"command_id":text,
            "observation_id":{"type":["integer","null"]},"scene_revision":number}
    });
    let color = json!({"type":"string","enum":["ink","red","orange","yellow","green","blue","purple","pink","brown","white","black","grey","cyan"]});
    let fill = json!({"type":"boolean"});
    let circle = json!({"type":"object","required":["center","radius_px"],"properties":{"center":point,"radius_px":{"type":"number","exclusiveMinimum":0},"color":color,"fill":fill}});
    let ellipse = json!({"type":"object","required":["center","radius_x_px","radius_y_px"],"properties":{"center":point,"radius_x_px":{"type":"number","exclusiveMinimum":0},"radius_y_px":{"type":"number","exclusiveMinimum":0},"rotation_deg":{"type":"number"},"color":color,"fill":fill}});
    let box_shape = json!({"type":"object","required":["bounds"],"properties":{"bounds":rect,"color":color,"fill":fill}});
    let arrow = json!({"type":"object","required":["from","to"],"properties":{"from":point,"to":point,"color":color}});
    let line = json!({"type":"object","required":["from","to"],"properties":{"from":point,"to":point,"width_px":{"type":"number","exclusiveMinimum":0,"maximum":64},"color":color}});
    let curve = json!({"type":"object","required":["points"],"properties":{"points":{"type":"array","items":point,"minItems":2,"maxItems":64},"closed":{"type":"boolean"},"fill":{"type":"boolean"},"color":color}});
    let label = json!({"type":"object","required":["at","text"],"properties":{"at":point,"text":text,"color":color}});
    let formula = json!({"type":"object","required":["at","latex"],"properties":{"at":point,"latex":text,"size_px":{"type":"number","minimum":10,"maximum":96},"color":color}});
    let shape = json!({"type":"object","minProperties":1,"maxProperties":1,"additionalProperties":false,"properties":{
        "circle":circle,
        "ellipse":ellipse,
        "box":box_shape,
        "arrow":arrow,
        "line":line,
        "curve":curve,
        "label":label,
        "formula":formula
    }});
    let action = json!({
        "type":"object",
        "description":"Exactly one action key (for stopping or clearing overlays, use session_stop or overlay_annotate with shapes: []).",
        "minProperties":1,
        "maxProperties":1,
        "additionalProperties":false,
        "properties":{
            "text":{"type":"string","description":"Type literal text via Unicode injection; this is not a physical key press, so pages may see an empty KeyboardEvent.code. For a real key press (games, shortcut handlers), use key with a single-character chord instead."},
            "key":{"type":"object","description":"Press a real key chord, e.g. {\"chord\":[\"Down\"]} or {\"chord\":[\"s\"]} for a single printable character as a virtual-key press.","required":["chord"],"properties":{"chord":{"type":"array","items":text,"minItems":1}}},
            "click":{"type":"object","required":["target","button","count"],"properties":{"target":target,"button":{"type":"string","enum":["left","right","middle"]},"count":{"type":"integer","minimum":1,"maximum":255}}},
            "move":{"type":"object","required":["target"],"properties":{"target":target}},
            "drag":{"type":"object","required":["from","to"],"properties":{"from":target,"to":target}},
            "scroll":{"type":"object","required":["target","delta"],"properties":{"target":target,"delta":{"type":"integer"}}},
            "inspect":{"type":"object","properties":{"target":target}},
            "wait":{"type":"object","required":["secs","nanos"],"properties":{"secs":number,"nanos":number}},
            "circle":circle,
            "ellipse":ellipse,
            "box":box_shape,
            "arrow":arrow,
            "line":line,
            "curve":curve,
            "label":label,
            "formula":formula
        }
    });
    let update = json!({"type":"object","minProperties":1,"maxProperties":1,"additionalProperties":false,
        "properties":{"ready":action,"semantic_action":{"type":"object","required":["intent","target","expected_effect"],
            "properties":{"intent":{"type":"string","description":"Use open_url, launch_app, focus_window or clipboard_paste for native operations."},"target":text,"expected_effect":text}}}});
    let block_step = json!({"type":"object","minProperties":1,"maxProperties":1,"additionalProperties":false,"properties":{
        "move":{"type":"object","required":["target"],"properties":{"target":target}},
        "click":{"type":"object","required":["target"],"properties":{"target":target,"button":{"type":"string","enum":["left","right","middle"]},"count":{"type":"integer","minimum":1,"maximum":255}}},
        "type_text":{"type":"object","required":["text"],"properties":{"text":text}},
        "press_key":{"type":"object","required":["chord"],"properties":{"chord":{"type":"array","items":text,"minItems":1}}},
        "scroll":{"type":"object","required":["target","delta"],"properties":{"target":target,"delta":{"type":"integer","minimum":-20,"maximum":20}}},
        "wait":{"type":"object","required":["ms"],"properties":{"ms":{"type":"integer","minimum":0}}}
    }});
    let workflow = json!({"type":"object","required":["steps"],"additionalProperties":false,"properties":{
        "steps":{"type":"array","items":block_step,"minItems":1,"maxItems":WORKFLOW_MAX_STEPS,
            "description":"Ordered steps. Every step passes its own admission check; a refusal or review discards the rest."},
        "checkpoints":{"type":"array","items":{"type":"integer","minimum":1,"maximum":WORKFLOW_MAX_STEPS},
            "maxItems":WORKFLOW_MAX_CHECKPOINTS,
            "description":"One-based step numbers (strictly increasing, before the final step) that pause for local confirmation before running."}
    }});
    let empty = json!({"type":"object","properties":{},"additionalProperties":false});
    json!([
        {"name":"desktop_observe","description":"Capture a HUD-free JPEG. Optional roi crops virtual desktop pixels before max_size scaling. Keep using full source bounds for normalized desktop_act points.","inputSchema":{
            "type":"object","additionalProperties":false,"properties":{
                "monitor_id":{"type":"string","minLength":1},
                "max_size":{"type":"array","items":positive,"minItems":2,"maxItems":2},
                "roi":rect,
                "since_observation_id":{"type":"integer","minimum":0,"description":"Pass the latest observation ID from this connection to omit unchanged images."}
            }}},
        {"name":"desktop_act","description":"Submit one action, update or guarded workflow with the observed envelope. Guide blocks desktop input. DryRun returns a plan. StepConfirm and destructive actions require local confirmation. Set return_observation to get the post-action frame in the same reply.","inputSchema":{
            "type":"object","properties":{"envelope":envelope,"action":action,"update":update,"workflow":workflow,
                "return_observation":{"type":"boolean","default":false,"description":"Include the post-action frame in this reply (move, click, drag, scroll, text, key, workflow). Not available for wait-only, inspect or overlay actions."}},"additionalProperties":false}},
        {"name":"overlay_annotate","description":"Append shapes on the captured desktop, including in Guide. An empty list clears the canvas. Unavailable during review.","inputSchema":{
            "type":"object","properties":{"envelope":envelope,"base_revision":number,"shapes":{"type":"array","items":shape}},"required":["shapes"],"additionalProperties":false}},
        {"name":"session_status","description":"Read the current session state and revision counters.","inputSchema":empty},
        {"name":"session_resume","description":"Check whether local control has resumed. This read-only check cannot clear a pause, stop, edit or pending review.","inputSchema":empty},
        {"name":"session_stop","description":"Stop automation, release held input and flush audio.","inputSchema":empty}
    ])
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Act {
    #[serde(default)]
    envelope: Option<Envelope>,
    #[serde(default)]
    action: Option<Action>,
    #[serde(default)]
    update: Option<Update>,
    /// Return the post-action frame in the same response (one round trip).
    #[serde(default)]
    return_observation: bool,
    /// Ordered guarded steps executed with one admission per step.
    #[serde(default)]
    workflow: Option<WorkflowRequest>,
}

/// `workflow_v1`: 1 to 12 ordered steps, checkpoints naming one-based step
/// numbers (strictly increasing, before the final step).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkflowRequest {
    steps: Vec<crate::control::ActionBlockStep>,
    #[serde(default)]
    checkpoints: Vec<usize>,
}

/// A workflow is a bounded read-modify loop: each step is admitted on its own.
/// A checkpoint asks for local confirmation before the named step runs, and a
/// review or refusal discards the remaining steps.
const WORKFLOW_MAX_STEPS: usize = 12;
const WORKFLOW_MAX_CHECKPOINTS: usize = 3;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Annotate {
    envelope: Option<Envelope>,
    base_revision: Option<u64>,
    shapes: Vec<OverlayShape>,
}

fn params<T: DeserializeOwned>(value: Value) -> Result<T, Value> {
    serde_json::from_value(value).map_err(|err| error(-32602, err.to_string()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Observe {
    monitor_id: Option<String>,
    max_size: Option<(u32, u32)>,
    roi: Option<Rect>,
    since_observation_id: Option<u64>,
}

fn capture_params(args: Value) -> Result<Observe, Value> {
    // An explicit null selector must never silently widen a capture.
    if args
        .as_object()
        .is_some_and(|fields| fields.values().any(Value::is_null))
    {
        return Err(error(
            -32602,
            "Omit unused capture options instead of passing null",
        ));
    }
    let request: Observe = params(args)?;
    if request
        .monitor_id
        .as_ref()
        .is_some_and(|id| id.trim().is_empty())
        || matches!(request.max_size, Some((0, _) | (_, 0)))
        || request
            .roi
            .is_some_and(|roi| roi.width == 0 || roi.height == 0)
    {
        return Err(error(-32602, "Invalid capture region or size"));
    }
    Ok(request)
}

fn blocked(state: SessionState) -> Value {
    let state = json!(state);
    let message = ERR_MCP_BLOCKED.replacen("{}", state.as_str().unwrap(), 1);
    json!({"code":-32001,"message":message,"data":{"state":state}})
}

fn host_error(err: HostError) -> Value {
    match err {
        HostError::Busy(owner) => control_error(ControlError::Busy(owner)),
        HostError::Blocked(state) => blocked(state),
        HostError::Invalid(message) => error(-32602, message),
        HostError::Control(err) => control_error(err),
        _ => error(-32000, err.to_string()),
    }
}

fn control_error(err: ControlError) -> Value {
    match err {
        ControlError::Busy(owner) => json!({
            "code": -32002,
            "message": "Desktop busy. Retry after the active controller finishes.",
            "data": {"state": "busy", "owner": owner}
        }),
        ControlError::Blocked(state) => blocked(state),
        ControlError::InvalidRoi {
            ref monitor_id,
            bounds,
        } => json!({
            "code": -32602, "message": err.to_string(),
            "data": {"monitor_id":monitor_id, "bounds":bounds}
        }),
        ControlError::InvalidRequest(reason)
        | ControlError::Desktop(DesktopError::InvalidInput(reason)) => error(-32602, reason),
        _ => error(-32000, err.to_string()),
    }
}

fn tool_result(data: Value, failed: bool) -> Value {
    json!({
        "content":[{"type":"text","text":data.to_string()}],
        "structuredContent":data,
        "isError":failed,
    })
}

fn envelope(status: &ControlStatus) -> Envelope {
    Envelope {
        session_id: status.session_id.clone(),
        generation_id: status.generation_id,
        scene_revision: status.scene_revision,
        command_id: format!("mcp-{}", status.next_seq),
        seq: status.next_seq,
        observation_id: status.observation_id,
    }
}

async fn call(
    host: &dyn Host,
    request: Value,
    last: &mut Option<SentView>,
) -> Result<Value, Value> {
    let name = request["name"]
        .as_str()
        .ok_or_else(|| error(-32602, "Expected a tool name"))?;
    let args = request
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if !args.is_object() {
        return Err(error(-32602, "Expected an arguments object"));
    }
    match name {
        "session_status" | "session_stop" | "session_resume" => {
            if args != json!({}) {
                return Err(error(-32602, "This tool takes no arguments"));
            }
            if name == "session_stop" {
                host.stop().await.map_err(host_error)?;
            }
            let status = host.status().await.map_err(host_error)?;
            // Never send a local Resume command. A physical stop can arrive
            // even between reading the state and queuing such a command.
            if name == "session_resume" && control::blocked(status.state) {
                return Err(blocked(status.state));
            }
            return Ok(tool_result(json!(status), false));
        }
        "desktop_observe" | "desktop_act" | "overlay_annotate" => {}
        _ => return Err(error(-32602, "Unknown tool")),
    }

    let status = host.status().await.map_err(host_error)?;
    if control::blocked(status.state) {
        return Err(blocked(status.state));
    }
    let implicit = || {
        let mut header = envelope(&status);
        if let Some(view) = last.as_ref() {
            header.observation_id = Some(view.id);
        }
        header
    };
    let (header, update) = match name {
        "desktop_observe" => {
            let request = capture_params(args)?;
            let capture = CaptureRequest {
                monitor_id: request.monitor_id.clone(),
                max_size: request.max_size,
            };
            let since = last
                .as_ref()
                .filter(|view| {
                    request.since_observation_id == Some(view.id)
                        && status.observation_id == Some(view.id)
                })
                .and_then(|view| view.token.clone());
            let mut header = envelope(&status);
            return match host
                .observe_since(capture, request.roi, since)
                .await
                .map_err(host_error)?
            {
                ObserveResult::Full(obs) => screenshot_encoded(header, obs, request, last).await,
                ObserveResult::Unchanged { observation_id, .. } => {
                    let view = last
                        .as_mut()
                        .ok_or_else(|| error(-32603, "Missing comparison token"))?;
                    view.id = observation_id;
                    header.observation_id = Some(observation_id);
                    Ok(tool_result(
                        json!({"status":"unchanged","observation_id":observation_id,"envelope":header}),
                        false,
                    ))
                }
            };
        }
        "desktop_act" => {
            let act: Act = params(args)?;
            if let Some(workflow) = act.workflow {
                if act.action.is_some() || act.update.is_some() {
                    return Err(error(
                        -32602,
                        "Provide exactly one of action, update or workflow",
                    ));
                }
                if after_crop(last) {
                    return Err(error(
                        -32602,
                        "A cropped observation cannot start a workflow. Take a full desktop_observe first",
                    ));
                }
                return run_workflow(
                    host,
                    workflow,
                    act.envelope,
                    act.return_observation,
                    &status,
                    last,
                )
                .await;
            }
            let update = match (act.action, act.update) {
                (Some(action), None) => Update::Ready(action),
                (
                    None,
                    Some(
                        update @ (Update::Ready(_)
                        | Update::SemanticAction { .. }
                        | Update::Block(_)),
                    ),
                ) => update,
                _ => return Err(error(-32602, "Provide one action or semantic update")),
            };
            if act.return_observation && !allows_return_observation(&update) {
                return Err(error(
                    -32602,
                    "return_observation is available for move, click, drag, scroll, text, key and actions",
                ));
            }
            if act.return_observation && after_crop(last) {
                return Err(error(
                    -32602,
                    "A cropped observation cannot request an automatic image. Take a full desktop_observe first",
                ));
            }
            let header = act.envelope.unwrap_or_else(implicit);
            return submit_with_observation(host, header, update, act.return_observation, last)
                .await;
        }
        _ => {
            let annotation: Annotate = params(args)?;
            let header = annotation.envelope.unwrap_or_else(implicit);
            let base_revision = annotation.base_revision.unwrap_or(header.scene_revision);
            (
                header,
                Update::SceneDelta {
                    base_revision,
                    changes: annotation.shapes,
                },
            )
        }
    };
    let outcome = host
        .submit(Some(GrantOwner::Mcp), header, update)
        .await
        .map_err(host_error)?;
    submission_result(outcome)
}

fn submission_result(outcome: SubmissionOutcome) -> Result<Value, Value> {
    let data = match outcome {
        SubmissionOutcome::Applied {
            receipt,
            verification,
        } => {
            let mut data = match verification {
                Assessment::NotRequested => json!({"status":"executed"}),
                Assessment::Evidence(verdict) => {
                    json!({"status":"verified", "verdict":verdict, "elapsed_ms":receipt.execution_ms})
                }
                Assessment::Unavailable(reason) => {
                    json!({"status":"applied_unverified","reason":reason,"retryable":false})
                }
            };
            data["observation_id"] = json!(receipt.observation_id);
            data["timings"] = json!({
                "queued_ms":receipt.queued_ms,
                "grounding_ms":receipt.grounding_ms,
                "execution_ms":receipt.execution_ms
            });
            data
        }
        SubmissionOutcome::Planned(plan) => {
            let mut data = json!(plan);
            data["status"] = json!("planned");
            data["executed"] = json!(false);
            data
        }
        SubmissionOutcome::Block(outcome) => {
            let mut data = json!({"status":"block", "outcome":outcome});
            if matches!(outcome, control::BlockOutcome::Planned { .. }) {
                data["executed"] = json!(false);
            }
            return Ok(tool_result(
                data,
                matches!(outcome, control::BlockOutcome::Aborted { .. }),
            ));
        }
        SubmissionOutcome::Reviewing(ReviewId(id)) => json!({
            "status":"reviewing","review_id":id,"reason":"Awaiting confirmation on the desktop"
        }),
        SubmissionOutcome::Rejected(rejection) => {
            return match rejection {
                Rejection::Busy(owner) => Err(host_error(HostError::Busy(owner))),
                Rejection::Blocked(state) => Err(blocked(state)),
                Rejection::Nack {
                    reason,
                    current_generation,
                    current_revision,
                } => Ok(tool_result(
                    json!({"status":"nack","reason":reason,"current_generation":current_generation,"current_revision":current_revision}),
                    true,
                )),
                Rejection::Failed(reason) => Ok(tool_result(
                    json!({"status":"failed","reason":reason}),
                    true,
                )),
                Rejection::Invalid(message) => Err(error(-32602, message)),
            };
        }
    };
    Ok(tool_result(data, false))
}

// One successfully returned viewport per transport. Never retain a screenshot
// or borrow the model's or a confirmation prompt's observation history.
struct SentView {
    id: u64,
    token: Option<ObserveToken>,
    /// True when the last view came from a cropped observation. Automatic
    /// images and workflows need a full, uncropped frame first.
    cropped: bool,
}

/// Whether the last view is a crop; callers must obtain a full observation
/// before asking for an automatic image or a workflow.
fn after_crop(last: &Option<SentView>) -> bool {
    last.as_ref().is_some_and(|view| view.cropped)
}

/// Actions whose effect is visible on screen, so a post-action frame helps.
/// Wait-only, inspect and overlay actions cannot request one.
fn allows_return_observation(update: &Update) -> bool {
    match update {
        Update::Ready(
            Action::Move { .. }
            | Action::Click { .. }
            | Action::Drag { .. }
            | Action::Scroll { .. }
            | Action::Key { .. }
            | Action::Text(_),
        ) => true,
        Update::Ready(
            Action::Circle { .. }
            | Action::Box { .. }
            | Action::Arrow { .. }
            | Action::Label { .. }
            | Action::Formula { .. }
            | Action::Clear,
        ) => false,
        Update::Ready(
            Action::Wait(_)
            | Action::WaitOn { .. }
            | Action::Task { .. }
            | Action::LookBack { .. }
            | Action::Inspect { .. }
            | Action::Stop,
        ) => false,
        Update::Block(block) => block
            .steps()
            .iter()
            .any(|step| allows_return_observation(&Update::Ready(step.clone().into()))),
        _ => false,
    }
}

/// Submit one update and, when requested, append the post-action frame to the
/// same reply. The frame is a plain capture (no crop): callers must not reuse
/// a cropped coordinate space, so the full desktop bounds stay authoritative.
async fn submit_with_observation(
    host: &dyn Host,
    header: Envelope,
    update: Update,
    with_observation: bool,
    last: &mut Option<SentView>,
) -> Result<Value, Value> {
    let outcome = host
        .submit(Some(GrantOwner::Mcp), header, update)
        .await
        .map_err(host_error)?;
    let applied = matches!(outcome, SubmissionOutcome::Applied { .. });
    let mut value = submission_result(outcome)?;
    if with_observation {
        if !applied {
            // Reviewing, planned, blocked or refused: no new frame to attach.
            return Ok(value);
        }
        attach_observation(host, &mut value, last).await?;
    }
    Ok(value)
}

/// Capture a full frame after an applied action and attach it to `value`.
async fn attach_observation(
    host: &dyn Host,
    value: &mut Value,
    last: &mut Option<SentView>,
) -> Result<(), Value> {
    let status = host.status().await.map_err(host_error)?;
    let request = Observe {
        monitor_id: None,
        max_size: None,
        roi: None,
        since_observation_id: None,
    };
    let mut header = envelope(&status);
    match host
        .observe_since(CaptureRequest::default(), None, None)
        .await
        .map_err(host_error)?
    {
        ObserveResult::Full(obs) => {
            let obs_id = obs.observation_id;
            header.observation_id = Some(obs_id);
            let image = screenshot_encoded(header, obs, request, last).await?;
            // screenshot_encoded returns the success copy; graft its image
            // content onto the action reply.
            if let Some(content) = image.get("content").cloned() {
                value["content"] = content;
                value["structuredContent"]["observation_id"] = json!(obs_id);
            }
        }
        ObserveResult::Unchanged { observation_id, .. } => {
            value["structuredContent"]["observation_id"] = json!(observation_id);
        }
    }
    Ok(())
}

/// Execute a guarded workflow: each step is submitted on its own, so every
/// admission, policy check and review applies to that single step. Execution
/// stops at the first review, refusal or failure, and the reply reports how
/// many steps ran. A checkpoint is a caller-visible stopping point: the steps
/// from that index on are not attempted until the caller submits them again.
async fn run_workflow(
    host: &dyn Host,
    workflow: WorkflowRequest,
    envelope: Option<Envelope>,
    return_observation: bool,
    _status: &ControlStatus,
    last: &mut Option<SentView>,
) -> Result<Value, Value> {
    if workflow.steps.is_empty() || workflow.steps.len() > WORKFLOW_MAX_STEPS {
        return Err(error(-32602, "workflow.steps must contain 1 to 12 steps"));
    }
    if workflow.checkpoints.len() > WORKFLOW_MAX_CHECKPOINTS {
        return Err(error(-32602, "At most 3 checkpoints"));
    }
    for pair in workflow.checkpoints.windows(2) {
        if pair[0] >= pair[1] {
            return Err(error(-32602, "Checkpoints must be strictly increasing"));
        }
    }
    let total = workflow.steps.len();
    // A checkpoint names a step to pause *before*; one on the final step has
    // nothing left to gate and is rejected along with out-of-range numbers.
    if workflow.checkpoints.iter().any(|&n| n == 0 || n >= total) {
        return Err(error(
            -32602,
            "Checkpoints are one-based step numbers before the final step",
        ));
    }
    let mut completed = 0usize;
    let mut results = Vec::new();
    for (index, step) in workflow.steps.iter().enumerate() {
        let step_number = index + 1;
        if index > 0 && workflow.checkpoints.contains(&step_number) {
            return Ok(tool_result(
                json!({
                    "status": "checkpoint",
                    "completed_steps": completed,
                    "planned_steps": total,
                    "next_step": step_number,
                    "results": results,
                }),
                false,
            ));
        }
        let live = host.status().await.map_err(host_error)?;
        if control::blocked(live.state) {
            return Err(blocked(live.state));
        }
        let mut header = envelope
            .clone()
            .unwrap_or_else(|| envelope_for(&live, last));
        header.session_id = live.session_id.clone();
        header.generation_id = live.generation_id;
        header.scene_revision = live.scene_revision;
        header.seq = live.next_seq;
        header.command_id = format!("mcp-workflow-{}-{step_number}", live.next_seq);
        let update = Update::Ready(step.clone().into());
        let outcome = host
            .submit(Some(GrantOwner::Mcp), header, update)
            .await
            .map_err(host_error)?;
        let applied = matches!(outcome, SubmissionOutcome::Applied { .. });
        let reply = submission_result(outcome)?;
        let mut summary = reply["structuredContent"].clone();
        if let Some(obj) = summary.as_object_mut() {
            obj.insert("step".into(), json!(step_number));
        }
        results.push(summary);
        if applied {
            completed += 1;
            continue;
        }
        // A review, refusal or failure ends the workflow: never continue past
        // a step that did not run, and never replay it.
        let mut value = tool_result(
            json!({
                "status": "stopped",
                "completed_steps": completed,
                "planned_steps": total,
                "results": results,
            }),
            true,
        );
        let _ = &mut value;
        return Ok(value);
    }
    let mut value = tool_result(
        json!({
            "status": "executed",
            "completed_steps": completed,
            "planned_steps": total,
            "results": results,
        }),
        false,
    );
    if return_observation {
        attach_observation(host, &mut value, last).await?;
    }
    Ok(value)
}

fn envelope_for(status: &ControlStatus, last: &Option<SentView>) -> Envelope {
    let mut header = envelope(status);
    if let Some(view) = last.as_ref() {
        header.observation_id = Some(view.id);
    }
    header
}

async fn screenshot_encoded(
    mut header: Envelope,
    mut observation: HostObservation,
    request: Observe,
    last: &mut Option<SentView>,
) -> Result<Value, Value> {
    let id = observation.observation_id;
    let bounds = observation.bounds;
    let token = observation.take_observe_token();
    let monitor_id = token
        .as_ref()
        .and_then(|t| t.monitor_id.clone())
        .or(request.monitor_id);
    let image = observation.image;
    let ((width, height), data) = tokio::task::spawn_blocking(move || {
        let dimensions = ImageReader::with_format(std::io::Cursor::new(&image), ImageFormat::Jpeg)
            .into_dimensions()?;
        Ok::<_, image::ImageError>((dimensions, STANDARD.encode(image)))
    })
    .await
    .map_err(|_| error(-32603, "Image encoder unavailable"))?
    .map_err(|err| error(-32603, err.to_string()))?;
    header.observation_id = Some(id);
    *last = Some(SentView {
        id,
        token,
        cropped: request.roi.is_some(),
    });
    let meta = json!({
        "monitor_id": monitor_id,
        "max_size": request.max_size,
        "roi": request.roi,
        "bounds": bounds,
        "monitors": observation.monitors,
        "active_window": observation.active_window,
        "pointer": observation.pointer,
        "width": width,
        "height": height,
        "observation_id": id,
        "envelope": header,
    });
    // Clients such as Codex CLI drop the sibling image if structuredContent is present.
    Ok(json!({
        "content": [
            {"type": "text", "text": meta.to_string()},
            {"type": "image", "mimeType": "image/jpeg", "data": data},
        ],
        "isError": false,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contains_key(value: &Value, needle: &str) -> bool {
        match value {
            Value::Object(map) => {
                map.contains_key(needle) || map.values().any(|entry| contains_key(entry, needle))
            }
            Value::Array(items) => items.iter().any(|entry| contains_key(entry, needle)),
            _ => false,
        }
    }

    #[test]
    fn tool_schemas_avoid_one_of_and_keep_action_wire_compatibility() {
        let list = tools();
        assert!(!contains_key(&list, "oneOf"));
        let act = list
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "desktop_act")
            .unwrap();
        let action = &act["inputSchema"]["properties"]["action"];
        assert_eq!(action["type"], "object");
        let props = action["properties"].as_object().unwrap();
        for key in [
            "text", "key", "click", "move", "drag", "scroll", "inspect", "wait", "circle", "box",
            "arrow", "label",
        ] {
            assert!(props.contains_key(key), "missing action schema key {key}");
        }
        assert_eq!(props["click"]["properties"]["button"]["type"], "string");
        assert!(
            params::<Act>(json!({
                "action": {
                    "click": {
                        "target": {"point": {"x": 0.5, "y": 0.5}},
                        "button": "left",
                        "count": 1
                    }
                }
            }))
            .is_ok()
        );
        assert!(
            params::<Act>(json!({
                "action": {
                    "circle": {"center": {"x": 0.25, "y": 0.25}, "radius_px": 10.0}
                }
            }))
            .is_ok()
        );
        assert!(params::<Act>(json!({"action": "stop"})).is_ok());
        assert!(params::<Act>(json!({"action": "clear"})).is_ok());
    }

    #[test]
    fn capture_arguments_preserve_monitor_and_resolution() {
        let capture = capture_params(json!({"monitor_id":"right", "max_size":[640, 360]})).unwrap();
        assert_eq!(capture.monitor_id.as_deref(), Some("right"));
        assert_eq!(capture.max_size, Some((640, 360)));
    }

    #[test]
    fn semantic_update_accepts_the_frozen_wire_format_and_rejects_a_remote_confirmation() {
        let update = json!({"semantic_action":{
            "intent":"focus_window", "target":"Notes", "expected_effect":"Notes has focus"
        }});
        let args: Act = params(json!({"update":update})).unwrap();
        assert!(
            matches!(args.update, Some(Update::SemanticAction { target, .. }) if target == "Notes")
        );
        assert!(params::<Act>(json!({"update":update, "confirm":true})).is_err());
    }
}
