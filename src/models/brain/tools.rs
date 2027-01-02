//! Only complete function calls become control updates. No partial text or
//! provider-supplied sequence number can execute a desktop action.
use std::{sync::LazyLock, time::Duration};

use serde::Deserialize;
use serde_json::{Value, json};

use super::{BrainEvent, Ctx, ModelError};
use crate::{
    control::{Action, ActionBlock, ControlError, ControlValidation, Envelope, Update},
    desktop::{MouseButton, NormPoint, Rect},
    models::Target,
    overlay::OverlayShape,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::models) enum FinishOnSuccess {
    #[default]
    Never,
    OnExecuted,
    OnConfirmed,
}

impl FinishOnSuccess {
    fn for_tool(name: &str) -> Self {
        match name {
            "annotate" | "circle" | "ellipse" | "box" | "arrow" | "line" | "curve" | "label"
            | "formula" | "clear" | "key" | "text" | "move" => Self::OnExecuted,
            "click" | "drag" | "scroll" => Self::OnConfirmed,
            _ => Self::Never,
        }
    }
}

pub(in crate::models) fn declarations(motor: super::MotorMode) -> Vec<Value> {
    let coordinate = json!({"type":"number", "minimum":0, "maximum":1});
    let point = json!({
        "type":"object",
        "description":"Fraction of the screen from top left (0,0) to bottom right (1,1). Use [0,1] on each axis, never pixels or [0,1000].",
        "properties":{"x":coordinate,"y":coordinate},"required":["x","y"]
    });
    let string = json!({"type":"string"});
    let color = json!({
        "type":"string",
        "description":"Optional pen colour: ink (default white), red, orange, yellow, green, blue, purple, pink, brown, white, black, grey or cyan.",
        "enum":["ink","red","orange","yellow","green","blue","purple","pink","brown","white","black","grey","cyan"]
    });
    let fill = json!({"type":"boolean","description":"Fill the shape with a translucent wash of its colour."});
    let guidance = match motor {
        super::MotorMode::Grounded => {
            r#"Provide an object with a short query naming only the visible control label (2-4 words, e.g. Issues tab, without surrounding landmarks). A grounding model locates the target. Use query only, never coordinates."#
        }
        super::MotorMode::Direct => {
            r#"Use {"point":{"x":0.75,"y":0.2}} with normalized screen coordinates for a clearly visible target. Text grounding is unavailable."#
        }
        super::MotorMode::Unspecified => {
            r#"Choose exactly one. Prefer {"point":{"x":0.75,"y":0.2}} for visible controls. Use {"query":"button label"} only with a grounding model."#
        }
    };
    let target = if motor == super::MotorMode::Direct {
        json!({
            "type":"object",
            "description":format!("{guidance} If the requested control is absent, obscured or ambiguous, explain that without acting. Never guess its position."),
            "properties":{"point":point},
            "required":["point"]
        })
    } else if motor == super::MotorMode::Grounded {
        json!({
            "type":"object",
            "description":format!("{guidance} If the requested control is absent, obscured or ambiguous, explain that without acting. Never guess its position."),
            "properties":{"query":string}, "required":["query"], "additionalProperties":false
        })
    } else {
        json!({
            "type":"object",
            "description":format!("{guidance} If the requested control is absent, obscured or ambiguous, explain that without acting. Never guess its position."),
            "properties":{"query":string,"point":point}
        })
    };
    let signed = json!({"type":"integer","minimum":i32::MIN,"maximum":i32::MAX});
    let size = json!({"type":"integer","minimum":1,"maximum":u32::MAX});
    let rect = json!({
        "type":"object",
        "properties":{
            "x":signed, "y":signed, "width":size, "height":size
        },
        "required":["x","y","width","height"]
    });
    let function = |name: &str, description: &str, properties: Value, required: &[&str]| {
        json!({"name":name,"description":description,"parameters":{
            "type":"object","properties":properties,"required":required
        }})
    };
    let drawing = |description: &str| {
        format!(
            "{description} Use one annotate call per turn for a drawing. Up to 64 shapes fit one update; each curve carries up to 64 points."
        )
    };
    vec![
        function(
            "move",
            "Hover the pointer without clicking. Do not call move before click, drag, or scroll.",
            json!({"target":target}),
            &["target"],
        ),
        function(
            "click",
            "Move the pointer to a target and click it (defaults to one left click; no separate move call needed). Name the control by the exact visible label, and prefer the currently visible window's control when the label repeats across windows. After clicking, inspect the updated screenshot: if the requested change is now visible (even if verification reports uncertain), finish by replying briefly with no tool calls instead of clicking again. If the screen is unchanged, inspect first rather than repeating the same click.",
            json!({"target":target,
            "button":{"type":"string","enum":["left","middle","right"]},"count":{"type":"integer","minimum":1,"maximum":u8::MAX}}),
            &["target"],
        ),
        function(
            "drag",
            "Drag from one target to another. After acting, inspect the updated screenshot before repeating.",
            json!({"from":target,"to":target}),
            &["from", "to"],
        ),
        function(
            "scroll",
            "Scroll in whole mouse-wheel ticks. Positive scrolls up, negative scrolls down. Use 3 ticks for a small scroll or 8 for approximately one page. Use 1 to 20 ticks in either direction. Never use pixel distances. Inspect the updated screenshot before repeating.",
            json!({"target":target,"delta":{"type":"integer","minimum":-20,"maximum":20}}),
            &["target", "delta"],
        ),
        function(
            "key",
            r#"Press a key chord. Supply separate key names, e.g. ["Ctrl","L"]."#,
            json!({"chord":{"type":"array","items":string}}),
            &["chord"],
        ),
        function(
            "text",
            "Type text. Supply the complete string in one call (for example a whole number or expression), never one character at a time.",
            json!({"text":string}),
            &["text"],
        ),
        function(
            "inspect",
            "Inspect the screen, or locate a named control without acting. Use a fresh inspect after a click with no visible effect before proposing another target; when the target is a query, the reply names the control found.",
            json!({"target":target}),
            &[],
        ),
        function(
            "wait",
            "Wait for a whole number of milliseconds, or for the screen to stop changing. Set `for` to wait on something: `screen` (a stable frame), `step` (the operator finishes a step by hand), `user` (the operator speaks or types again), `wait_for` (the given `text` appears on screen) or `wait_gone` (the given `text` leaves the screen). With `for`, `ms` is an optional upper bound (default 8000).",
            json!({"ms":{"type":"integer","minimum":0},
                "for":{"type":"string","enum":["screen","step","user","wait_for","wait_gone"]},
                "text":{"type":"string","description":"Text to wait for or wait to disappear, used with `wait_for` / `wait_gone` (1 to 80 characters)."},
                "max_ms":{"type":"integer","minimum":0,"maximum":3600000}}),
            &[],
        ),
        function(
            "task",
            "Name the task shown at the top of the screen, or clear it with no name. Set `lasting` true when the task stays open until the user ends it (for example a long-running watch).",
            json!({"name":string,"lasting":{"type":"boolean"}}),
            &[],
        ),
        function(
            "look_back",
            "Look at the screen as it was a few seconds ago (0 to 60 seconds). Use it when something flashed by or you need to compare what changed. The old frame is for comparison only; inspect the current screen before acting on its coordinates.",
            json!({"seconds_ago":{"type":"integer","minimum":0,"maximum":60}}),
            &[],
        ),
        function(
            "stop",
            "Shut down and exit the WorkDive assistant session immediately. Never call stop to complete a normal user request; finish by responding to the user with no tool calls instead.",
            json!({}),
            &[],
        ),
        function(
            "circle",
            &drawing("Draw a circle at a point in [0,1] with radius_px > 0."),
            json!({"center":point,"radius_px":{"type":"number","description":"Radius in pixels, greater than zero."},"color":color,"fill":fill}),
            &["center", "radius_px"],
        ),
        function(
            "ellipse",
            &drawing(
                "Draw an oval (petals, faces, wheels): center in [0,1], radius_x_px / radius_y_px > 0, optional rotation_deg clockwise.",
            ),
            json!({"center":point,"radius_x_px":{"type":"number","description":"Horizontal radius in pixels, greater than zero."},"radius_y_px":{"type":"number","description":"Vertical radius in pixels, greater than zero."},"rotation_deg":{"type":"number","description":"Rotation in degrees, clockwise; 0 is axis aligned."},"color":color,"fill":fill}),
            &["center", "radius_x_px", "radius_y_px"],
        ),
        function(
            "box",
            &drawing("Outline a rectangle in desktop pixels."),
            json!({"bounds":rect,"color":color,"fill":fill}),
            &["bounds"],
        ),
        function(
            "arrow",
            &drawing("Draw an arrow between points in [0,1]."),
            json!({"from":point,"to":point,"color":color}),
            &["from", "to"],
        ),
        function(
            "line",
            &drawing(
                "Draw a straight segment between points in [0,1]; width_px sets the stroke width.",
            ),
            json!({"from":point,"to":point,"width_px":{"type":"number","description":"Stroke width in pixels, 0 < w <= 64."},"color":color}),
            &["from", "to"],
        ),
        function(
            "curve",
            &drawing(
                "Draw a smooth curve through 2 to 64 points in [0,1] (a Catmull-Rom spline; 2 points is a straight segment). Set closed to join the last point back to the first, fill for a translucent wash — petals, leaves, garments, hair.",
            ),
            json!({"points":{"type":"array","description":"2 to 64 points in [0,1]; a smooth curve passes through all of them.","items":point,"minItems":2,"maxItems":64},"closed":{"type":"boolean","description":"Close the outline back to the first point."},"fill":{"type":"boolean","description":"Fill the closed outline with a translucent wash of its colour."},"color":color}),
            &["points"],
        ),
        function(
            "label",
            &drawing(
                "Place a text label at a point in [0,1]. The text may contain line breaks for a multi-line note.",
            ),
            json!({"at":point,"text":string,"color":color}),
            &["at", "text"],
        ),
        function(
            "formula",
            &drawing(
                "Typeset a LaTeX math formula (e.g. \\frac{-b\\pm\\sqrt{b^2-4ac}}{2a}, \\int_0^1 x^2\\,dx, aligned systems) at a point in [0,1]. Use it whenever the operator asks to write or solve a formula on screen.",
            ),
            json!({"at":point,"latex":{"type":"string","description":"LaTeX math source, e.g. \"E = mc^2\" or \"\\\\frac{1}{2}\". Max 2000 characters."},"size_px":{"type":"number","description":"Em height in pixels, 10 to 96; default 22."},"color":color}),
            &["at", "latex"],
        ),
        function(
            "annotate",
            "Draw shapes in one update (a drawing is ONE annotate call per turn). Points use [0,1], boxes use desktop pixels, radii are pixels > 0. Each shape takes an optional color (ink, red, orange, yellow, green, blue, purple, pink, brown, white, black, grey, cyan) for the pen and label text. Use curve for organic outlines (petals, clothing, hair), ellipse for ovals and rounded forms, circle, line, arrow, box and label for the rest; fill gives a translucent wash. label text may contain line breaks for a multi-line note; formula typesets LaTeX math (e.g. \\frac{1}{2}, x^2, aligned systems) at a point. A drawing that needs more than 64 shapes: put the most important shapes first — a second call in the same turn is not possible yet.",
            json!({"shapes":{
                "type":"array",
                "description":"1 to 64 overlay shapes; each item supplies one of circle, ellipse, box, arrow, line, curve, label or formula, with an optional color.",
                "items":{"type":"object","properties":{
                    "circle":{"type":"object","properties":{
                        "center":point,"radius_px":{"type":"number"},"color":color,"fill":fill
                    },"required":["center","radius_px"]},
                    "ellipse":{"type":"object","properties":{
                        "center":point,"radius_x_px":{"type":"number"},"radius_y_px":{"type":"number"},
                        "rotation_deg":{"type":"number"},"color":color,"fill":fill
                    },"required":["center","radius_x_px","radius_y_px"]},
                    "box":{"type":"object","properties":{"bounds":rect,"color":color,"fill":fill},"required":["bounds"]},
                    "arrow":{"type":"object","properties":{"from":point,"to":point,"color":color},"required":["from","to"]},
                    "line":{"type":"object","properties":{"from":point,"to":point,"width_px":{"type":"number"},"color":color},"required":["from","to"]},
                    "curve":{"type":"object","properties":{"points":{"type":"array","items":point,"minItems":2,"maxItems":64},"closed":{"type":"boolean"},"fill":{"type":"boolean"},"color":color},"required":["points"]},
                    "label":{"type":"object","properties":{"at":point,"text":string,"color":color},"required":["at","text"]},
                    "formula":{"type":"object","properties":{"at":point,"latex":{"type":"string"},"size_px":{"type":"number"},"color":color},"required":["at","latex"]}
                }}
            }}),
            &["shapes"],
        ),
        function(
            "action_block",
            "Propose 1 to 16 sequential steps executed in one turn, without a model round-trip between steps. Use exactly one action per item: a type_text item accepts the whole string (type an arithmetic expression or a filled row in one item, never one character per item). Blocks of type_text/press_key/wait only are fast: no screenshot is taken between their steps, so they run back-to-back for an expression, a filled row or a key sequence. Blocks with click/move/scroll keep a screenshot and check after every step. Prefer one block over many single-action calls whenever the follow-up steps are certain from the current screen and do not depend on reading a new screenshot between them (calculator expressions, filling several fields, a chain of key chords). Keep clicking a coordinate, scrolling or dragging in separate blocks unless the next step is guaranteed not to move it. A review stops the sequence; a failed step aborts the rest.",
            json!({"steps":{"type":"array","minItems":1,"maxItems":ActionBlock::MAX_STEPS,
                "items":{"type":"object","additionalProperties":false,"properties":{
                    "move":{"type":"object","properties":{"target":target},"required":["target"]},
                    "click":{"type":"object","properties":{"target":target,
                        "button":{"type":"string","enum":["left","middle","right"]},
                        "count":{"type":"integer","minimum":1,"maximum":255}},
                        "required":["target"]},
                    "type_text":{"type":"object","properties":{"text":string},"required":["text"]},
                    "press_key":{"type":"object","properties":{"chord":{"type":"array","items":string,"minItems":1}},"required":["chord"]},
                    "scroll":{"type":"object","properties":{"target":target,"delta":{"type":"integer","minimum":-20,"maximum":20}},"required":["target","delta"]},
                    "wait":{"type":"object","properties":{"ms":{"type":"integer","minimum":0}},"required":["ms"]}
                }}
            }}),
            &["steps"],
        ),
        function("clear", &drawing("Clear the annotations."), json!({}), &[]),
        function(
            "semantic_action",
            "Request a native action such as focus_window, launch_app, open_url or clipboard_paste. To open an application, use launch_app with the app's display name (for example 微信); never click a Dock icon for that. Use click or key to minimize or close a window.",
            json!({
                "intent":string,
                "target":{"type":"string","description":"Plain text such as a window title, application name, URL or paste content."},
                "expected_effect":{"type":"string","description":"Describe the expected change for verification."}
            }),
            &["intent", "target", "expected_effect"],
        ),
    ]
}

pub(in crate::models) fn allow_finish_on_success(tools: &mut [Value]) {
    for tool in tools {
        if FinishOnSuccess::for_tool(tool["name"].as_str().unwrap_or_default())
            != FinishOnSuccess::Never
        {
            tool["parameters"]["properties"]["finish_on_success"] = json!({
                "type":"boolean",
                "description":"Set true when this single action completes the user's request and no further step or written answer is needed."
            });
        }
    }
}

// Gemini's Schema protobuf rejects additionalProperties.
pub(in crate::models) fn strip_additional_properties(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.remove("additionalProperties");
            for child in map.values_mut() {
                strip_additional_properties(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                strip_additional_properties(item);
            }
        }
        _ => {}
    }
}

const TARGET_ERROR: &str = r#"TARGET_MODE_MISMATCH: Use query only, e.g. {"query":"Save"}, for each target or drag endpoint. Omit coordinates."#;

const TARGET_MODE_MISMATCH: &str = "TARGET_MODE_MISMATCH";

pub(in crate::models) struct ToolError {
    pub error: ModelError,
    code: &'static str,
}

impl ToolError {
    pub(in crate::models) fn is_target_mismatch(&self) -> bool {
        self.code == TARGET_MODE_MISMATCH
    }
}

impl From<ModelError> for ToolError {
    fn from(error: ModelError) -> Self {
        Self {
            error,
            code: "INVALID_TOOL_ARGUMENTS",
        }
    }
}

pub(in crate::models) fn feedback<T>(result: &Result<T, ToolError>) -> Value {
    match result {
        Err(failure) => {
            json!({"status":"failed","code":failure.code,"error":failure.error.to_string()})
        }
        Ok(_) => {
            json!({"status":"skipped","error":"Skipped due to another invalid call. Retry the corrected batch."})
        }
    }
}

pub(in crate::models) struct RejectedBatch {
    pub error: ModelError,
    pub responses: Vec<Value>,
}

/// Stage all calls in provider order. Even skipped siblings need a tool result.
pub(in crate::models) fn batch<'a>(
    motor: super::MotorMode,
    calls: impl Iterator<Item = &'a super::chat::Call>,
    chat: bool,
) -> Result<(Vec<Update>, FinishOnSuccess), RejectedBatch> {
    let results: Vec<_> = calls
        .map(|call| checked(motor, &call.name, call.args()?, chat))
        .collect();
    let mut finish = FinishOnSuccess::Never;
    let mut updates = Vec::with_capacity(results.len());
    if let Some(index) = results.iter().position(Result::is_err) {
        let responses = results.iter().map(feedback).collect();
        let mut results = results;
        let failure = results.swap_remove(index).unwrap_err();
        return Err(RejectedBatch {
            error: failure.error,
            responses,
        });
    }
    if let [Ok((_, rule))] = results.as_slice() {
        finish = *rule;
    }
    updates.extend(results.into_iter().flatten().map(|(update, _)| update));
    Ok((updates, finish))
}

fn serialized_coordinates(text: &str) -> bool {
    serde_json::from_str::<Value>(text.trim()).is_ok_and(|v| {
        v.as_object().is_some_and(|o| {
            o.contains_key("bounds")
                || o.contains_key("point")
                || o.contains_key("x")
                || o.contains_key("y")
        })
    })
}

fn valid_query_str(text: &str) -> bool {
    let trimmed = text.trim();
    let query = trimmed
        .get(..6)
        .filter(|prefix| prefix.eq_ignore_ascii_case("query:"))
        .map_or(trimmed, |prefix| {
            let _ = prefix;
            trimmed[6..].trim()
        });
    !query.is_empty() && !serialized_coordinates(query) && !coordinate_pair(query)
}

fn query_only(value: &Value) -> bool {
    value.as_str().is_some_and(valid_query_str)
        || (value.as_object().is_some_and(|o| o.len() == 1)
            && value["query"].as_str().is_some_and(valid_query_str))
}

fn check_block_mode(motor: super::MotorMode, steps: &Value) -> Result<(), ToolError> {
    let Some(steps) = steps.as_array() else {
        return Ok(());
    };
    for step in steps {
        for name in ["move", "click", "scroll"] {
            if let Some(args) = step.get(name) {
                check_mode(motor, name, args)?;
            }
        }
    }
    Ok(())
}

impl ActionBlock {
    /// Experimental opt-in decoder. Never run this on streamed text fragments.
    /// Each argument is a JSON string. Separate complete steps with semicolons.
    pub fn parse_terse(line: &str, motor: super::MotorMode) -> Result<Self, ModelError> {
        let syntax = || invalid("Expected a complete click, type or key proposal");
        if line.contains(['\r', '\n']) {
            return Err(syntax());
        }
        let mut rest = line.trim();
        let mut steps = Vec::new();
        loop {
            if steps.len() == Self::MAX_STEPS {
                return Err(invalid("Expected 1 to 16 steps"));
            }
            let (verb, arg) = rest.split_once(' ').ok_or_else(syntax)?;
            let (field, raw) = arg.trim_start().split_once('=').ok_or_else(syntax)?;
            let grounded = verb == "click" && motor == super::MotorMode::Grounded;
            if grounded
                && (matches!(field, "x" | "y" | "point" | "bounds")
                    || raw.starts_with(['{', '['])
                    || coordinate_pair(raw))
            {
                return Err(invalid(TARGET_ERROR));
            }
            let mut values = serde_json::Deserializer::from_str(raw).into_iter::<String>();
            let value = values.next().and_then(Result::ok).ok_or_else(syntax)?;
            let step = match (verb, field) {
                ("click", "target") => {
                    json!({"click":{"target":{"query":value},"button":"left","count":1}})
                }
                ("type", "text") => json!({"type_text":{"text":value}}),
                ("key", "name") => {
                    json!({"press_key":{"chord":value.split('+').map(str::trim).collect::<Vec<_>>()}})
                }
                _ => return Err(syntax()),
            };
            steps.push(step);
            rest = raw[values.byte_offset()..].trim_start();
            if rest.is_empty() {
                break;
            }
            rest = rest.strip_prefix(';').ok_or_else(syntax)?.trim_start();
        }
        let (Update::Block(block), _) =
            checked(motor, "action_block", json!({"steps":steps}), false)
                .map_err(|failure| failure.error)?
        else {
            unreachable!()
        };
        Ok(block)
    }
}

fn coordinate_pair(query: &str) -> bool {
    let mut parts = query
        .trim_matches([' ', '(', ')', '[', ']'])
        .split([',', ' '])
        .filter(|v| !v.is_empty());
    (0..2).all(|_| parts.next().is_some_and(|v| v.parse::<f64>().is_ok())) && parts.next().is_none()
}

fn check_mode(motor: super::MotorMode, name: &str, args: &Value) -> Result<(), ToolError> {
    if motor == super::MotorMode::Grounded {
        let valid = match name {
            "action_block" => {
                check_block_mode(motor, &args["steps"])?;
                true
            }
            "semantic_action" => !args["target"].as_str().is_some_and(serialized_coordinates),
            "drag" => {
                query_only(&args["from"])
                    && query_only(&args["to"])
                    && args.get("point").is_none()
                    && args.get("bounds").is_none()
                    && args.get("target").is_none()
            }
            "click" | "move" | "scroll" | "inspect" => {
                (name == "inspect" && args.is_object() && args["target"].is_null()
                    || query_only(&args["target"]))
                    && ["point", "bounds", "from", "to"]
                        .iter()
                        .all(|key| args.get(key).is_none())
            }
            _ => true,
        };
        if !valid {
            return Err(ToolError {
                error: invalid(TARGET_ERROR),
                code: TARGET_MODE_MISMATCH,
            });
        }
    }
    Ok(())
}

fn check_fields(name: &str, args: &Value, chat: bool) -> Result<(), ModelError> {
    // `inspect` only reads the screen: a stray field (for example a note or
    // reason a model adds alongside its intent) cannot change what it does,
    // so it is ignored instead of failing the whole turn. Every action that
    // can move the pointer or type keeps strict declared fields, where an
    // undeclared coordinate next to a valid target would be a safety issue.
    if name == "inspect" {
        return Ok(());
    }
    // Top-level keys do not vary with motor mode.
    static SCHEMAS: LazyLock<Vec<Value>> =
        LazyLock::new(|| declarations(super::MotorMode::Unspecified));
    let schema = SCHEMAS
        .iter()
        .find(|tool| tool["name"] == name)
        .ok_or_else(|| invalid("Unknown desktop tool"))?;
    let declared = schema["parameters"]["properties"]
        .as_object()
        .map(|properties| {
            properties
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    if args.as_object().is_some_and(|args| {
        args.keys().any(|key| {
            !(chat && key == "finish_on_success")
                && schema["parameters"]["properties"].get(key).is_none()
        })
    }) {
        return Err(invalid(format!(
            "Unexpected tool argument. Use only declared fields ({declared})."
        )));
    }
    Ok(())
}

/// A typed gateway action is externally tagged. Check the original fields
/// before serde can discard an extra coordinate next to a valid target.
pub(in crate::models) fn gateway_update(
    motor: super::MotorMode,
    value: Value,
) -> Result<Update, ToolError> {
    if let Some(steps) = value.get("block") {
        check_block_mode(motor, steps)?;
    }
    if let Some(args) = value.get("semantic_action") {
        check_mode(motor, "semantic_action", args)?;
    }
    if let Some(action) = value["ready"].as_object() {
        for (name, args) in action {
            check_mode(motor, name, args)?;
            // Typed text, wait, task and look_back are validated by parse().
            if !matches!(name.as_str(), "text" | "wait" | "task" | "look_back") {
                check_fields(name, args, false)?;
            }
        }
    }
    validated(serde_json::from_value(value).map_err(|_| super::transport::invalid_response())?)
        .map_err(Into::into)
}

/// Check the raw object before the permissive legacy target parser can discard fields.
pub(in crate::models) fn checked(
    motor: super::MotorMode,
    name: &str,
    args: Value,
    chat: bool,
) -> Result<(Update, FinishOnSuccess), ToolError> {
    let validate = || -> Result<_, ToolError> {
        check_mode(motor, name, &args)?;
        let finish = match args.get("finish_on_success") {
            None | Some(Value::Null | Value::Bool(false)) => FinishOnSuccess::Never,
            Some(Value::Bool(true)) => FinishOnSuccess::for_tool(name),
            Some(_) => return Err(invalid("finish_on_success must be a boolean").into()),
        };
        let update = parse(name, &args).and_then(validated)?;
        check_fields(name, &args, chat)?;
        Ok((update, finish))
    };
    validate().inspect_err(|failure| warn_rejected(name, &args, &failure.error))
}

// Only declared field names and numbers in numeric fields are safe to show.
// The schema also bounds recursion and output size regardless of the payload.
fn sanitized(args: &Value, schema: &Value) -> Value {
    match args {
        Value::Object(fields) => {
            let mut summary = serde_json::Map::new();
            if let Some(properties) = schema["properties"].as_object() {
                for (key, property) in properties {
                    if let Some(value) = fields.get(key) {
                        summary.insert(key.clone(), sanitized(value, property));
                    }
                }
            }
            if fields.len() > summary.len() {
                summary.insert("extra_fields".into(), json!(fields.len() - summary.len()));
            }
            Value::Object(summary)
        }
        Value::Number(_) if matches!(schema["type"].as_str(), Some("number" | "integer")) => {
            args.clone()
        }
        Value::Number(_) => json!("<number>"),
        Value::String(_) => json!("<string>"),
        Value::Array(items) => json!({"items":items.len()}),
        Value::Bool(_) | Value::Null => args.clone(),
    }
}

pub(in crate::models) fn warn_rejected(name: &str, args: &Value, error: &ModelError) {
    let tool = declarations(super::MotorMode::Unspecified)
        .into_iter()
        .find(|tool| tool["name"] == name)
        .unwrap_or_default();
    tracing::warn!(
        tool = tool["name"].as_str().unwrap_or("<unknown>"),
        reason = %error,
        args = %sanitized(args, &tool["parameters"]),
        "Rejected desktop tool call"
    );
}

#[cfg(test)]
pub(in crate::models) fn update(name: &str, args: Value) -> Result<Update, ModelError> {
    checked(super::MotorMode::Unspecified, name, args, false)
        .map(|(update, _)| update)
        .map_err(|failure| failure.error)
}

fn invalid(message: impl Into<String>) -> ModelError {
    ModelError::Protocol(message.into())
}

// Live can encode an integer as 1.0. Never round fractional values or
// saturate a conversion. Keep native JSON integers at their full precision.
fn integer<T: TryFrom<i128>>(value: &Value, expected: &str) -> Result<T, ModelError> {
    value
        .as_number()
        .and_then(|n| {
            n.as_i128().or_else(|| {
                let f = n.as_f64()?;
                (f.fract() == 0.0 && f.abs() < (1u64 << 53) as f64).then_some(f as i128)
            })
        })
        .and_then(|n| T::try_from(n).ok())
        .ok_or_else(|| invalid(expected))
}

fn point(value: &Value, field: &str) -> Result<NormPoint, ModelError> {
    let axis = |key: &str| {
        value[key]
            .as_f64()
            .ok_or_else(|| invalid(format!("{field}.{key} must be a number in [0,1]")))
    };
    Ok(NormPoint {
        x: axis("x")?,
        y: axis("y")?,
    })
}

fn rect(value: &Value, field: &str) -> Result<Rect, ModelError> {
    Ok(Rect {
        x: integer(
            &value["x"],
            &format!("{field}.x must be a signed 32-bit pixel coordinate"),
        )?,
        y: integer(
            &value["y"],
            &format!("{field}.y must be a signed 32-bit pixel coordinate"),
        )?,
        width: integer(
            &value["width"],
            &format!("{field}.width must be a positive 32-bit integer in pixels"),
        )?,
        height: integer(
            &value["height"],
            &format!("{field}.height must be a positive 32-bit integer in pixels"),
        )?,
    })
}

fn shape_color(
    value: &Value,
    field: &str,
) -> Result<Option<crate::overlay::ShapeColor>, ModelError> {
    match value.get("color") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(name)) => Ok(Some(match name.as_str() {
            "ink" => crate::overlay::ShapeColor::Ink,
            "red" => crate::overlay::ShapeColor::Red,
            "orange" => crate::overlay::ShapeColor::Orange,
            "yellow" => crate::overlay::ShapeColor::Yellow,
            "green" => crate::overlay::ShapeColor::Green,
            "blue" => crate::overlay::ShapeColor::Blue,
            "purple" => crate::overlay::ShapeColor::Purple,
            "pink" => crate::overlay::ShapeColor::Pink,
            "brown" => crate::overlay::ShapeColor::Brown,
            "white" => crate::overlay::ShapeColor::White,
            "black" => crate::overlay::ShapeColor::Black,
            "grey" | "gray" => crate::overlay::ShapeColor::Grey,
            "cyan" => crate::overlay::ShapeColor::Cyan,
            _ => {
                return Err(invalid(format!(
                    "{field}.color must be one of ink, red, orange, yellow, green, blue, purple, pink, brown, white, black, grey or cyan"
                )));
            }
        })),
        Some(_) => Err(invalid(format!("{field}.color must be a colour name"))),
    }
}

/// LaTeX source for a formula shape: non-blank, bounded length, no control
/// characters other than ordinary whitespace.
fn formula_latex(value: &Value, field: &str) -> Result<String, ModelError> {
    let Some(text) = value.as_str() else {
        return Err(invalid(format!("{field} must be a string")));
    };
    if text.trim().is_empty() {
        return Err(invalid(format!("{field} must not be blank")));
    }
    if text.chars().count() > 2000 {
        return Err(invalid(format!("{field} must be at most 2000 characters")));
    }
    if text
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(invalid(format!(
            "{field} must not contain control characters"
        )));
    }
    Ok(text.to_owned())
}

fn formula_size(body: &Value, field: &str) -> Result<Option<f64>, ModelError> {
    match body.get("size_px") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => match value.as_f64() {
            Some(size) if size.is_finite() && (10.0..=96.0).contains(&size) => Ok(Some(size)),
            _ => Err(invalid(format!(
                "{field}.size_px must be a number in [10, 96]"
            ))),
        },
    }
}

fn shape_fill(body: &Value, field: &str) -> Result<bool, ModelError> {
    match body.get("fill") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(invalid(format!("{field}.fill must be a boolean"))),
    }
}

fn positive_f64(value: &Value, field: &str) -> Result<f64, ModelError> {
    match value.as_f64() {
        Some(v) if v.is_finite() && v > 0.0 => Ok(v),
        Some(_) => Err(invalid(format!(
            "{field} must be a positive number in pixels"
        ))),
        None => Err(invalid(format!(
            "{field} must be a positive number in pixels"
        ))),
    }
}

fn curve_points(value: &Value, field: &str) -> Result<Vec<NormPoint>, ModelError> {
    let Some(items) = value.as_array() else {
        return Err(invalid(format!(
            "{field} must be an array of 2 to 64 points in [0,1]"
        )));
    };
    if !(2..=64).contains(&items.len()) {
        return Err(invalid(format!(
            "{field} must contain between 2 and 64 points"
        )));
    }
    items
        .iter()
        .enumerate()
        .map(|(i, item)| point(item, &format!("{field}[{i}]")))
        .collect()
}

fn overlay_shape(value: &Value, index: usize) -> Result<OverlayShape, ModelError> {
    let prefix = format!("shapes[{index}]");
    let Some(entries) = value.as_object().filter(|entries| entries.len() == 1) else {
        return Err(invalid(format!(
            "{prefix} must be an object specifying exactly one of circle, ellipse, box, arrow, line, curve, label or formula"
        )));
    };
    let (kind, body) = entries.iter().next().expect("checked len == 1");
    let kind = match kind.as_str() {
        "circle" | "ellipse" | "box" | "arrow" | "line" | "curve" | "label" | "formula" => {
            kind.as_str()
        }
        _ => {
            return Err(invalid(format!(
                "{prefix} must specify one of circle, ellipse, box, arrow, line, curve, label or formula"
            )));
        }
    };
    if !body.is_object() {
        return Err(invalid(format!("{prefix}.{kind} must be a JSON object")));
    }
    match kind {
        "circle" => Ok(OverlayShape::Circle {
            center: point(&body["center"], &format!("{prefix}.circle.center"))?,
            radius_px: positive_f64(&body["radius_px"], &format!("{prefix}.circle.radius_px"))?,
            color: shape_color(body, &format!("{prefix}.circle"))?,
            fill: shape_fill(body, &format!("{prefix}.circle"))?,
        }),
        "ellipse" => Ok(OverlayShape::Ellipse {
            center: point(&body["center"], &format!("{prefix}.ellipse.center"))?,
            radius_x_px: positive_f64(
                &body["radius_x_px"],
                &format!("{prefix}.ellipse.radius_x_px"),
            )?,
            radius_y_px: positive_f64(
                &body["radius_y_px"],
                &format!("{prefix}.ellipse.radius_y_px"),
            )?,
            rotation_deg: body
                .get("rotation_deg")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            color: shape_color(body, &format!("{prefix}.ellipse"))?,
            fill: shape_fill(body, &format!("{prefix}.ellipse"))?,
        }),
        "box" => Ok(OverlayShape::Box {
            bounds: rect(&body["bounds"], &format!("{prefix}.box.bounds"))?,
            color: shape_color(body, &format!("{prefix}.box"))?,
            fill: shape_fill(body, &format!("{prefix}.box"))?,
        }),
        "arrow" => Ok(OverlayShape::Arrow {
            from: point(&body["from"], &format!("{prefix}.arrow.from"))?,
            to: point(&body["to"], &format!("{prefix}.arrow.to"))?,
            color: shape_color(body, &format!("{prefix}.arrow"))?,
        }),
        "line" => {
            let width_px = match body.get("width_px") {
                None | Some(Value::Null) => None,
                Some(_) => Some(positive_f64(
                    &body["width_px"],
                    &format!("{prefix}.line.width_px"),
                )?),
            };
            if width_px.is_some_and(|w| w > 64.0) {
                return Err(invalid(format!(
                    "{prefix}.line.width_px must be at most 64"
                )));
            }
            Ok(OverlayShape::Line {
                from: point(&body["from"], &format!("{prefix}.line.from"))?,
                to: point(&body["to"], &format!("{prefix}.line.to"))?,
                width_px,
                color: shape_color(body, &format!("{prefix}.line"))?,
            })
        }
        "curve" => Ok(OverlayShape::Curve(crate::overlay::Curve {
            points: curve_points(&body["points"], &format!("{prefix}.curve.points"))?,
            closed: body.get("closed").and_then(Value::as_bool).unwrap_or(false),
            fill: shape_fill(body, &format!("{prefix}.curve"))?,
            color: shape_color(body, &format!("{prefix}.curve"))?,
        })),
        "label" => Ok(OverlayShape::Label {
            at: point(&body["at"], &format!("{prefix}.label.at"))?,
            text: body["text"]
                .as_str()
                .map(String::from)
                .ok_or_else(|| invalid(format!("{prefix}.label.text must be a string")))?,
            color: shape_color(body, &format!("{prefix}.label"))?,
        }),
        "formula" => Ok(OverlayShape::Formula {
            at: point(&body["at"], &format!("{prefix}.formula.at"))?,
            latex: formula_latex(&body["latex"], &format!("{prefix}.formula.latex"))?,
            size_px: formula_size(body, &format!("{prefix}.formula"))?,
            color: shape_color(body, &format!("{prefix}.formula"))?,
        }),
        _ => Err(invalid(format!(
            "{prefix} must specify one of circle, ellipse, box, arrow, line, curve, label or formula"
        ))),
    }
}

fn target(value: &Value, field: &str) -> Result<Target, ModelError> {
    if let Some(query) = value.as_str() {
        let trimmed = query.trim();
        let stripped = trimmed
            .get(..6)
            .filter(|prefix| prefix.eq_ignore_ascii_case("query:"))
            .map(|_| trimmed[6..].trim())
            .filter(|rest| !rest.is_empty());
        return Ok(Target::Query(stripped.unwrap_or(query).into()));
    }
    if let Some(fields) = value.as_object().filter(|fields| fields.len() == 1) {
        if let Some(query) = fields.get("query").and_then(Value::as_str) {
            return Ok(Target::Query(query.into()));
        }
        if let Some(p) = fields.get("point") {
            return point(p, &format!("{field}.point")).map(Target::Point);
        }
    }
    Err(invalid(format!(
        r#"{field} must contain exactly one of {{"query":"label"}} or {{"point":{{"x":0.5,"y":0.5}}}} with coordinates in [0,1]"#
    )))
}

fn parse(name: &str, args: &Value) -> Result<Update, ModelError> {
    if !args.is_object() {
        return Err(invalid("Tool arguments must be a JSON object"));
    }
    let string = |key: &str| {
        args[key]
            .as_str()
            .map(String::from)
            .ok_or_else(|| invalid(format!("{key} must be a string")))
    };
    let action = match name {
        "action_block" => {
            let mut steps = args["steps"].clone();
            if let Some(items) = steps.as_array_mut() {
                for item in items {
                    let Some(map) = item.as_object_mut() else {
                        continue;
                    };
                    for variant in ["move", "click", "scroll"] {
                        if let Some(body) = map.get_mut(variant).and_then(Value::as_object_mut)
                            && let Some(raw) = body.get("target")
                            && raw.is_string()
                            && let Ok(Target::Query(q)) = target(raw, "target")
                        {
                            body.insert("target".into(), json!({"query": q}));
                        }
                    }
                }
            }
            return serde_json::from_value(steps)
                .map(Update::Block)
                .map_err(|_| invalid("Expected 1 to 16 complete action steps"));
        }
        "annotate" => {
            let shapes = match args.get("shapes") {
                Some(Value::Array(shapes)) if !shapes.is_empty() && shapes.len() <= 64 => shapes,
                _ => {
                    return Err(invalid(
                        "shapes must contain a non-empty array of 1 to 64 overlay shapes",
                    ));
                }
            };
            let changes = shapes
                .iter()
                .enumerate()
                .map(|(i, shape)| overlay_shape(shape, i))
                .collect::<Result<Vec<_>, _>>()?;
            return Ok(Update::SceneDelta {
                base_revision: 0,
                changes,
            });
        }
        "semantic_action" => {
            return Ok(Update::SemanticAction {
                intent: string("intent")?,
                target: string("target")?,
                expected_effect: string("expected_effect")?,
            });
        }
        "text" => Action::Text(string("text")?),
        "wait" => {
            if let Some(on) = args.get("for").and_then(Value::as_str) {
                let condition = |args: &serde_json::Value| -> Result<String, ModelError> {
                    let text = args
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|t| !t.is_empty())
                        .ok_or_else(|| invalid("wait.text is required with wait_for/wait_gone"))?;
                    if text.chars().count() > 80 || text.chars().any(char::is_control) {
                        return Err(invalid(
                            "wait.text must be 1 to 80 characters without control characters",
                        ));
                    }
                    Ok(text.to_owned())
                };
                let on = match on {
                    "screen" => crate::control::WaitOn::Screen,
                    "step" => crate::control::WaitOn::Step,
                    "user" => crate::control::WaitOn::User,
                    "wait_for" => crate::control::WaitOn::WaitFor(condition(args)?),
                    "wait_gone" => crate::control::WaitOn::WaitGone(condition(args)?),
                    _ => {
                        return Err(invalid(
                            "wait.for must be screen, step, user, wait_for or wait_gone",
                        ));
                    }
                };
                let max_ms = args
                    .get("max_ms")
                    .map(|v| integer(v, "max_ms must be a nonnegative integer in milliseconds"))
                    .transpose()?
                    .unwrap_or(8_000);
                Action::WaitOn { on, max_ms }
            } else {
                Action::Wait(Duration::from_millis(integer(
                    &args["ms"],
                    "ms must be a nonnegative integer in milliseconds",
                )?))
            }
        }
        "task" => Action::Task {
            name: match args.get("name") {
                None | Some(Value::Null) => None,
                Some(Value::String(text)) if !text.trim().is_empty() => {
                    Some(text.trim().to_owned())
                }
                Some(_) => return Err(invalid("name must be a nonempty string or null")),
            },
            lasting: args
                .get("lasting")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        },
        "look_back" => Action::LookBack {
            seconds_ago: args
                .get("seconds_ago")
                .map(|v| integer(v, "seconds_ago must be an integer in [0,60]"))
                .transpose()?
                .unwrap_or(5),
        },
        "stop" => Action::Stop,
        "clear" => Action::Clear,
        "move" => Action::Move {
            target: target(&args["target"], "target")?,
        },
        "click" => Action::Click {
            target: target(&args["target"], "target")?,
            button: match args.get("button") {
                None | Some(Value::Null) => MouseButton::Left,
                Some(value) => match value.as_str() {
                    Some("left") => MouseButton::Left,
                    Some("middle") => MouseButton::Middle,
                    Some("right") => MouseButton::Right,
                    _ => return Err(invalid("button must be left, middle or right")),
                },
            },
            count: match args.get("count") {
                None | Some(Value::Null) => 1,
                Some(n) => integer(n, "count must be an integer in [1,255]")?,
            },
        },
        "drag" => Action::Drag {
            from: target(&args["from"], "from")?,
            to: target(&args["to"], "to")?,
        },
        "scroll" => Action::Scroll {
            target: target(&args["target"], "target")?,
            delta: integer(&args["delta"], "delta must be a signed 32-bit integer")?,
        },
        "key" => Action::Key {
            chord: Vec::<String>::deserialize(&args["chord"]).map_err(|_| {
                invalid(r#"chord must be an array of key names, e.g. ["Ctrl","L"]"#)
            })?,
        },
        "inspect" => {
            // Models sometimes flatten the query to the top level; accept it
            // as the target so the named-control lookup still happens.
            let raw = args
                .get("target")
                .filter(|v| !v.is_null())
                .or_else(|| args.get("query").filter(|v| !v.is_null()));
            Action::Inspect {
                target: raw.map(|v| target(v, "target")).transpose()?,
            }
        }
        "circle" => Action::Circle {
            center: point(&args["center"], "center")?,
            radius_px: positive_f64(&args["radius_px"], "radius_px")?,
            color: shape_color(&args, "circle")?,
            fill: shape_fill(&args, "circle")?,
        },
        "ellipse" => Action::Ellipse {
            center: point(&args["center"], "center")?,
            radius_x_px: positive_f64(&args["radius_x_px"], "radius_x_px")?,
            radius_y_px: positive_f64(&args["radius_y_px"], "radius_y_px")?,
            rotation_deg: args
                .get("rotation_deg")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
            color: shape_color(&args, "ellipse")?,
            fill: shape_fill(&args, "ellipse")?,
        },
        "box" => Action::Box {
            bounds: rect(&args["bounds"], "bounds")?,
            color: shape_color(&args, "box")?,
            fill: shape_fill(&args, "box")?,
        },
        "arrow" => Action::Arrow {
            from: point(&args["from"], "from")?,
            to: point(&args["to"], "to")?,
            color: shape_color(&args, "arrow")?,
        },
        "line" => {
            let width_px = match args.get("width_px") {
                None | Some(Value::Null) => None,
                Some(_) => Some(positive_f64(&args["width_px"], "width_px")?),
            };
            if width_px.is_some_and(|w| w > 64.0) {
                return Err(invalid("width_px must be at most 64"));
            }
            Action::Line {
                from: point(&args["from"], "from")?,
                to: point(&args["to"], "to")?,
                width_px,
                color: shape_color(&args, "line")?,
            }
        }
        "curve" => Action::Curve(crate::overlay::Curve {
            points: curve_points(&args["points"], "points")?,
            closed: args.get("closed").and_then(Value::as_bool).unwrap_or(false),
            fill: shape_fill(&args, "curve")?,
            color: shape_color(&args, "curve")?,
        }),
        "label" => Action::Label {
            at: point(&args["at"], "at")?,
            text: string("text")?,
            color: shape_color(&args, "color")?,
        },
        "formula" => Action::Formula {
            at: point(&args["at"], "at")?,
            latex: formula_latex(&args["latex"], "latex")?,
            size_px: formula_size(&args, "formula")?,
            color: shape_color(&args, "color")?,
        },
        _ => {
            return Err(invalid(
                "Unknown desktop tool. Use a declared function name.",
            ));
        }
    };
    Ok(Update::Ready(action))
}

pub fn valid_point(p: NormPoint) -> bool {
    (0.0..=1.0).contains(&p.x) && (0.0..=1.0).contains(&p.y)
}

fn validated(update: Update) -> Result<Update, ModelError> {
    ControlValidation::update(&update).map_err(|error| match error {
        ControlError::InvalidRequest(reason) => invalid(reason),
        other => invalid(other.to_string()),
    })?;
    Ok(update)
}

#[derive(Default, Clone, Copy)]
pub(in crate::models) struct Scene {
    pub observation_id: Option<u64>,
    pub revision: u64,
}

impl Scene {
    pub fn event(
        self,
        ctx: &Ctx,
        seq: &mut u64,
        command_id: String,
        mut update: Update,
    ) -> BrainEvent {
        *seq += 1;
        if let Update::SceneDelta { base_revision, .. } = &mut update {
            *base_revision = self.revision;
        }
        BrainEvent::Update {
            envelope: Envelope {
                session_id: ctx.session_id.clone(),
                generation_id: ctx.generation_id,
                seq: *seq,
                command_id,
                observation_id: self.observation_id,
                scene_revision: self.revision,
            },
            update,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_for_and_task_tools_parse_into_their_actions() {
        assert_eq!(
            update("wait", json!({"for":"screen","max_ms":5000})).unwrap(),
            Update::Ready(Action::WaitOn {
                on: crate::control::WaitOn::Screen,
                max_ms: 5000,
            })
        );
        // With `for`, max_ms defaults to 8000 and ms is optional.
        assert_eq!(
            update("wait", json!({"for":"user"})).unwrap(),
            Update::Ready(Action::WaitOn {
                on: crate::control::WaitOn::User,
                max_ms: 8000,
            })
        );
        // A plain numeric wait keeps the original Action::Wait shape.
        assert_eq!(
            update("wait", json!({"ms": 250})).unwrap(),
            Update::Ready(Action::Wait(Duration::from_millis(250)))
        );
        // Semantic text waits carry the condition in `text`.
        assert_eq!(
            update(
                "wait",
                json!({"for":"wait_for","text":"保存成功","max_ms":3000})
            )
            .unwrap(),
            Update::Ready(Action::WaitOn {
                on: crate::control::WaitOn::WaitFor("保存成功".into()),
                max_ms: 3000,
            })
        );
        assert_eq!(
            update("wait", json!({"for":"wait_gone","text":"正在保存"})).unwrap(),
            Update::Ready(Action::WaitOn {
                on: crate::control::WaitOn::WaitGone("正在保存".into()),
                max_ms: 8000,
            })
        );
        // A text wait without text, or with control characters, is refused.
        assert!(update("wait", json!({"for":"wait_for"})).is_err());
        assert!(update("wait", json!({"for":"wait_for","text":"  "})).is_err());
        assert!(update("wait", json!({"for":"wait_gone","text":"a\nb"})).is_err());
        assert!(update("wait", json!({"for":"moon"})).is_err());
        assert!(update("wait", json!({})).is_err());

        assert_eq!(
            update("task", json!({"name":"整理下载目录","lasting":true})).unwrap(),
            Update::Ready(Action::Task {
                name: Some("整理下载目录".into()),
                lasting: true,
            })
        );
        assert_eq!(
            update("task", json!({})).unwrap(),
            Update::Ready(Action::Task {
                name: None,
                lasting: false,
            })
        );
        assert!(update("task", json!({"name":"  "})).is_err());

        assert_eq!(
            update("look_back", json!({"seconds_ago": 12})).unwrap(),
            Update::Ready(Action::LookBack { seconds_ago: 12 })
        );
        // Default is 5 s when seconds_ago is omitted.
        assert_eq!(
            update("look_back", json!({})).unwrap(),
            Update::Ready(Action::LookBack { seconds_ago: 5 })
        );
        assert!(update("look_back", json!({"seconds_ago": 61})).is_err());
        assert!(update("look_back", json!({"seconds_ago": -1})).is_err());
    }

    #[test]
    fn block_schema_and_gateway_enforce_the_same_grounded_targets() {
        let mode = super::super::MotorMode::Grounded;
        let steps = json!([{"wait":{"ms":1}},{"move":{"target":{"point":{"x":0.2,"y":0.4}}}}]);
        let args = json!({"steps":steps});
        assert!(
            checked(mode, "action_block", args.clone(), false)
                .unwrap_err()
                .is_target_mismatch()
        );
        assert!(
            gateway_update(mode, json!({"block":steps}))
                .unwrap_err()
                .is_target_mismatch()
        );
        assert!(matches!(update("action_block", args), Ok(Update::Block(_))));
        assert!(update("action_block", json!({"steps":steps,"extra":1})).is_err());
        assert!(
            update(
                "action_block",
                json!({"steps":[{"wait":{"ms":1,"extra":1}}]})
            )
            .is_err()
        );
    }

    #[test]
    fn annotate_shapes_accept_an_optional_colour() {
        let delta = update(
            "annotate",
            json!({"shapes":[
                {"circle":{"center":{"x":0.5,"y":0.5},"radius_px":10,"color":"red"}},
                {"arrow":{"from":{"x":0.1,"y":0.1},"to":{"x":0.2,"y":0.2},"color":"blue"}},
                {"label":{"at":{"x":0.3,"y":0.3},"text":"自行车","color":"red"}},
                {"box":{"bounds":{"x":0,"y":0,"width":4,"height":4}}}
            ]}),
        )
        .unwrap();
        let Update::SceneDelta { changes, .. } = delta else {
            panic!("expected scene delta");
        };
        assert!(matches!(
            &changes[0],
            OverlayShape::Circle {
                color: Some(crate::overlay::ShapeColor::Red),
                ..
            }
        ));
        assert!(matches!(
            &changes[1],
            OverlayShape::Arrow {
                color: Some(crate::overlay::ShapeColor::Blue),
                ..
            }
        ));
        assert!(matches!(
            &changes[2],
            OverlayShape::Label {
                color: Some(crate::overlay::ShapeColor::Red),
                ..
            }
        ));
        assert!(matches!(&changes[3], OverlayShape::Box { color: None, .. }));
        // Single-shape tools accept the same colour field.
        assert!(matches!(
            update(
                "circle",
                json!({"center":{"x":0.5,"y":0.5},"radius_px":4,"color":"green"})
            )
            .unwrap(),
            Update::Ready(Action::Circle {
                color: Some(crate::overlay::ShapeColor::Green),
                ..
            })
        ));
        let err = update(
            "annotate",
            json!({"shapes":[{"circle":{"center":{"x":0.5,"y":0.5},"radius_px":4,"color":"chartreuse"}}]})
        )
        .unwrap_err();
        assert!(err.to_string().contains("shapes[0].circle.color"), "{err}");
    }

    #[test]
    fn annotate_parses_ellipse_line_curve_and_fill() {
        let delta = update(
            "annotate",
            json!({"shapes":[
                {"ellipse":{"center":{"x":0.5,"y":0.5},"radius_x_px":40,"radius_y_px":18,"rotation_deg":-30,"color":"pink","fill":true}},
                {"line":{"from":{"x":0.1,"y":0.2},"to":{"x":0.3,"y":0.4},"width_px":3,"color":"green"}},
                {"curve":{"points":[{"x":0.1,"y":0.1},{"x":0.2,"y":0.3},{"x":0.3,"y":0.2}],"closed":true,"fill":true,"color":"blue"}}
            ]})
        )
        .unwrap();
        let Update::SceneDelta { changes, .. } = delta else {
            panic!("expected scene delta");
        };
        assert!(matches!(
            &changes[0],
            OverlayShape::Ellipse {
                rotation_deg,
                color: Some(crate::overlay::ShapeColor::Pink),
                fill: true,
                ..
            } if (*rotation_deg - (-30.0)).abs() < 1e-9
        ));
        assert!(matches!(
            &changes[1],
            OverlayShape::Line {
                width_px: Some(w),
                color: Some(crate::overlay::ShapeColor::Green),
                ..
            } if (w - 3.0).abs() < 1e-9
        ));
        assert!(matches!(
            &changes[2],
            OverlayShape::Curve(c)
                if c.points.len() == 3 && c.closed && c.fill
                    && c.color == Some(crate::overlay::ShapeColor::Blue)
        ));
        // A single-point curve and a zero radius are rejected with their path.
        let err = update(
            "annotate",
            json!({"shapes":[{"curve":{"points":[{"x":0.1,"y":0.1}]}}]}),
        )
        .unwrap_err();
        assert!(err.to_string().contains("shapes[0].curve.points"), "{err}");
        let err = update(
            "annotate",
            json!({"shapes":[{"ellipse":{"center":{"x":0.5,"y":0.5},"radius_x_px":0,"radius_y_px":5}}]})
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("shapes[0].ellipse.radius_x_px"),
            "{err}"
        );
        let err = update(
            "annotate",
            json!({"shapes":[{"line":{"from":{"x":0.1,"y":0.1},"to":{"x":0.2,"y":0.2},"width_px":99}}]})
        )
        .unwrap_err();
        assert!(err.to_string().contains("width_px"), "{err}");
    }

    #[test]
    fn formula_tool_and_annotate_formula_shape_parse_latex_and_size() {
        // Single tool: latex required, size defaults to None.
        assert_eq!(
            update(
                "formula",
                json!({"at":{"x":0.5,"y":0.4},"latex":"E = mc^2"})
            )
            .unwrap(),
            Update::Ready(Action::Formula {
                at: NormPoint { x: 0.5, y: 0.4 },
                latex: "E = mc^2".into(),
                size_px: None,
                color: None,
            })
        );
        // Inside annotate: aligned system, explicit size and colour.
        let parsed = update(
            "annotate",
            json!({"shapes":[{"formula":{
                "at":{"x":0.2,"y":0.2},
                "latex":"\\begin{aligned}x+y&=3\\\\x-y&=1\\end{aligned}",
                "size_px":30,
                "color":"cyan"
            }}]}),
        )
        .unwrap();
        let Update::SceneDelta { changes, .. } = parsed else {
            panic!("expected scene delta");
        };
        assert!(matches!(
            &changes[0],
            OverlayShape::Formula { latex, size_px: Some(30.0), color: Some(crate::overlay::ShapeColor::Cyan), .. }
                if latex.contains("aligned")
        ));
        // Rejections carry the indexed path, never the payload.
        for (args, hint) in [
            (json!({"at":{"x":0.5,"y":0.5},"latex":"  "}), "latex"),
            (json!({"at":{"x":0.5,"y":0.5}}), "latex"),
            (
                json!({"at":{"x":0.5,"y":0.5},"latex":"x","size_px":200}),
                "size_px",
            ),
            (
                json!({"at":{"x":0.5,"y":0.5},"latex":"x","size_px":"big"}),
                "size_px",
            ),
            (json!({"at":{"x":0.5,"y":0.5},"latex":"x\u{7}"}), "latex"),
        ] {
            let err = update("formula", args).unwrap_err().to_string();
            assert!(err.contains(hint), "{hint}: {err}");
        }
        let err = update(
            "annotate",
            json!({"shapes":[{"formula":{"at":{"x":0.5,"y":0.5},"latex":""}}]}),
        )
        .unwrap_err();
        assert!(err.to_string().contains("shapes[0].formula.latex"), "{err}");
    }

    #[test]
    fn annotate_requires_one_to_sixty_four_shapes() {
        let shape = json!({"circle":{"center":{"x":0.5,"y":0.5},"radius_px":0.5}});
        for count in [0, 16, 64, 65] {
            let args = json!({"shapes":vec![shape.clone(); count]});
            assert_eq!(
                update("annotate", args).is_ok(),
                (1..=64).contains(&count),
                "{count}"
            );
        }
        assert!(update("annotate", json!({})).is_err());
        assert!(update("annotate", json!({"shapes":shape})).is_err());
    }

    #[test]
    fn annotate_reuses_strict_field_parsers_and_reports_indexed_paths() {
        assert_eq!(
            update(
                "annotate",
                json!({"shapes":[
                    {"box":{"bounds":{"x":-5.0,"y":0,"width":8.0,"height":1}}}
                ]})
            )
            .unwrap(),
            Update::SceneDelta {
                base_revision: 0,
                changes: vec![OverlayShape::Box {
                    bounds: Rect {
                        x: -5,
                        y: 0,
                        width: 8,
                        height: 1,
                    },
                    color: None,
                    fill: false,
                }],
            }
        );

        let err = update(
            "annotate",
            json!({"shapes":[{"circle":{"center":[0.5, 0.5],"radius_px":12}}]}),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("shapes[0].circle.center.x"),
            "{err}"
        );

        let err = update(
            "annotate",
            json!({"shapes":[
                {"label":{"at":{"x":0.1,"y":0.2},"text":"ok"}},
                {"circle":{"center":{"x":0.5,"y":0.5},"radius_px":null}}
            ]}),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("shapes[1].circle.radius_px"),
            "{err}"
        );

        let err = update(
            "annotate",
            json!({"shapes":[
                {"circle":{"center":{"x":0.5,"y":0.5},"radius_px":4},"clear":{}}
            ]}),
        )
        .unwrap_err();
        assert!(err.to_string().contains("shapes[0]"), "{err}");

        let err = update("annotate", json!({"shapes":["bad"]})).unwrap_err();
        assert!(err.to_string().contains("shapes[0]"), "{err}");

        let err = update("annotate", json!({"shapes":[{"PRIVATE":null}]})).unwrap_err();
        assert!(
            err.to_string().contains("shapes[0]") && !err.to_string().contains("PRIVATE"),
            "{err}"
        );
    }

    #[test]
    fn inspect_ignores_undeclared_fields_while_actions_still_reject_them() {
        // A read-only inspect succeeds even when the model adds a stray field.
        for args in [
            json!({}),
            json!({"target":"Save"}),
            json!({"target":"Save","reason":"check the canvas"}),
            json!({"target":{"query":"Save"},"note":"extra"}),
        ] {
            let parsed = checked(super::super::MotorMode::Unspecified, "inspect", args, true)
                .unwrap_or_else(|e| panic!("inspect failed: {}", e.error));
            assert!(matches!(parsed.0, Update::Ready(Action::Inspect { .. })));
        }
        // Grounded mode still refuses a coordinate smuggled into inspect.
        let err = checked(
            super::super::MotorMode::Grounded,
            "inspect",
            json!({"target":{"query":"Save","point":{"x":0.5,"y":0.5}}}),
            true,
        )
        .expect_err("grounded inspect must reject coordinates");
        assert!(err.is_target_mismatch(), "{}", err.error);
        // Other tools keep strict fields and name what is allowed.
        let err = checked(
            super::super::MotorMode::Unspecified,
            "click",
            json!({"target":"OK","note":"extra"}),
            true,
        )
        .expect_err("click must reject undeclared fields");
        let message = err.error.to_string();
        assert!(
            message.contains("Unexpected tool argument") && message.contains("target"),
            "{message}"
        );
    }

    #[test]
    fn grounded_mode_accepts_plain_string_labels_and_defaulted_action_block_clicks() {
        for (name, args) in [
            ("click", json!({"target":"COUNT"})),
            ("move", json!({"target":"query: NEXT"})),
            ("scroll", json!({"target":"List","delta":-3})),
            ("drag", json!({"from":"File","to":"Bin"})),
            (
                "action_block",
                json!({"steps":[
                    {"click":{"target":"COUNT"}},
                    {"click":{"target":{"query":"NEXT"}}},
                    {"type_text":{"text":"ok"}}
                ]}),
            ),
        ] {
            let parsed = checked(super::super::MotorMode::Grounded, name, args, true)
                .unwrap_or_else(|e| panic!("{name} failed: {}", e.error));
            if name == "action_block"
                && let (Update::Block(block), _) = parsed
            {
                assert_eq!(block.steps().len(), 3);
                assert!(matches!(
                    &block.steps()[0],
                    crate::control::ActionBlockStep::Click {
                        target: Target::Query(q),
                        button: MouseButton::Left,
                        count: 1,
                    } if q == "COUNT"
                ));
            }
        }

        for bad in [
            json!({"target":""}),
            json!({"target":"0.3,0.4"}),
            json!({"target":"query: 0.3,0.4"}),
            json!({"target":"{\"point\":{\"x\":0,\"y\":1}}"}),
            json!({"target":{"query":"Save","point":{"x":0,"y":1}}}),
        ] {
            let err = checked(super::super::MotorMode::Grounded, "click", bad, true)
                .expect_err("coordinates must fail TARGET_MODE_MISMATCH");
            assert!(err.is_target_mismatch(), "{}", err.error);
        }

        assert!(
            checked(
                super::super::MotorMode::Grounded,
                "action_block",
                json!({"steps":[{"click":{"target":"0.2,0.5"}}]}),
                true,
            )
            .is_err()
        );
        assert!(
            checked(
                super::super::MotorMode::Grounded,
                "action_block",
                json!({"steps":vec![json!({"type_text":{"text":"1"}}); crate::control::ActionBlock::MAX_STEPS + 1]}),
                true,
            )
            .is_err()
        );
    }
}
