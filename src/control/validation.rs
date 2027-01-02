//! Argument checks only. Admission and desktop state belong to the owner.

use super::{Action, ActionBlock, ControlError, Update};
use crate::{
    desktop::{NormPoint, Rect},
    models::Target,
    overlay::OverlayShape,
};

pub struct ControlValidation;

/// Upper bound for a semantic wait (`WaitOn`) so a model cannot park a turn
/// indefinitely past the session deadline check.
const MAX_WAIT_ON_MS: u64 = 60 * 60 * 1000;
/// How far back the in-memory frame ring goes.
const MAX_LOOK_BACK_SECS: u64 = 60;

impl ControlValidation {
    pub fn model_timeout_secs(value: Option<u64>) -> Result<(), ControlError> {
        if let Some(seconds) = value {
            Self::model_timeout(std::time::Duration::from_secs(seconds))?;
        }
        Ok(())
    }

    pub(super) fn model_timeout(timeout: std::time::Duration) -> Result<(), ControlError> {
        require(!timeout.is_zero(), "model_timeout_secs must be positive")
    }

    pub(super) fn normalize(update: &mut Update) {
        match update {
            Update::Ready(Action::Key { chord }) => {
                for key in chord {
                    if key == "\x08" {
                        *key = "Backspace".into();
                    }
                }
            }
            Update::Ready(Action::Text(text)) if text == "\x08" => {
                *update = Update::Ready(Action::Key {
                    chord: vec!["Backspace".into()],
                });
            }
            _ => {}
        }
    }

    pub fn update(update: &Update) -> Result<(), ControlError> {
        match update {
            Update::Begin(_) => Ok(()),
            Update::Delta(text) | Update::Cancelled(text) => nonblank(text),
            Update::Ready(action) => Self::action(action),
            Update::Block(block) => Self::action_block(block),
            Update::SemanticAction {
                intent,
                target,
                expected_effect,
            } => {
                require(
                    !intent.trim().is_empty(),
                    "intent must be a nonblank string",
                )?;
                if !intent.eq_ignore_ascii_case("clipboard_paste") {
                    require(
                        !target.trim().is_empty(),
                        "target must be a nonblank string",
                    )?;
                }
                require(
                    !expected_effect.trim().is_empty(),
                    "expected_effect must describe the expected change",
                )
            }
            Update::SceneDelta { changes, .. } => {
                require(changes.len() <= MAX_SHAPES, "Expected at most 64 shapes")?;
                changes.iter().enumerate().try_for_each(|(i, shape)| {
                    Self::shape(shape).map_err(|error| match error {
                        ControlError::InvalidRequest(reason) => {
                            ControlError::InvalidRequest(format!("shapes[{i}].{reason}"))
                        }
                        other => other,
                    })
                })
            }
        }
    }

    pub(super) fn shape(shape: &OverlayShape) -> Result<(), ControlError> {
        match shape {
            OverlayShape::Circle {
                center, radius_px, ..
            } => circle(*center, *radius_px),
            OverlayShape::Ellipse {
                center,
                radius_x_px,
                radius_y_px,
                rotation_deg,
                ..
            } => ellipse(*center, *radius_x_px, *radius_y_px, *rotation_deg),
            OverlayShape::Box { bounds, .. } => rectangle(*bounds),
            OverlayShape::Arrow { from, to, .. } => arrow(*from, *to),
            OverlayShape::Line {
                from, to, width_px, ..
            } => line(*from, *to, *width_px),
            OverlayShape::Curve(curve) => curve_check(curve),
            OverlayShape::Label { at, text, .. } => label(*at, text),
            OverlayShape::Formula {
                at, latex, size_px, ..
            } => formula(*at, latex, *size_px),
        }
    }

    pub fn action(action: &Action) -> Result<(), ControlError> {
        match action {
            Action::Move { target }
            | Action::Inspect {
                target: Some(target),
            } => check_target("target", target),
            Action::Click { target, count, .. } => {
                check_target("target", target)?;
                require(*count > 0, "Click count must be in [1,255]")
            }
            Action::Drag { from, to } => {
                check_target("from", from)?;
                check_target("to", to)
            }
            Action::Scroll { target, delta } => {
                check_target("target", target)?;
                require(
                    *delta != 0 && (-20..=20).contains(delta),
                    "scroll.delta must be a nonzero integer in [-20,20]",
                )
            }
            Action::Key { chord } => {
                require(!chord.is_empty(), "Empty key chord")?;
                require(
                    chord.iter().all(|key| !key.trim().is_empty()),
                    "chord must contain nonblank key names",
                )
            }
            Action::Text(text) => require(!text.is_empty(), "Text must not be empty"),
            Action::Circle {
                center, radius_px, ..
            } => circle(*center, *radius_px),
            Action::Ellipse {
                center,
                radius_x_px,
                radius_y_px,
                rotation_deg,
                ..
            } => ellipse(*center, *radius_x_px, *radius_y_px, *rotation_deg),
            Action::Box { bounds, .. } => rectangle(*bounds),
            Action::Arrow { from, to, .. } => arrow(*from, *to),
            Action::Line {
                from, to, width_px, ..
            } => line(*from, *to, *width_px),
            Action::Curve(curve) => curve_check(curve),
            Action::Label { at, text, .. } => label(*at, text),
            Action::Formula {
                at, latex, size_px, ..
            } => formula(*at, latex, *size_px),
            Action::Wait(delay) => require(
                tokio::time::Instant::now().checked_add(*delay).is_some(),
                "Invalid wait",
            ),
            Action::WaitOn { max_ms, .. } => require(
                *max_ms <= MAX_WAIT_ON_MS,
                "wait max_ms must be at most one hour",
            ),
            Action::LookBack { seconds_ago } => require(
                *seconds_ago <= MAX_LOOK_BACK_SECS,
                "look_back seconds_ago must be at most 60",
            ),
            Action::Task { name, .. } => require(
                name.as_ref()
                    .is_none_or(|n| !n.trim().is_empty() && n.chars().count() <= 80),
                "task name must be 1 to 80 characters",
            ),
            Action::Inspect { target: None } | Action::Stop | Action::Clear => Ok(()),
        }
    }

    pub fn action_block(block: &ActionBlock) -> Result<(), ControlError> {
        require(
            (1..=ActionBlock::MAX_STEPS).contains(&block.steps().len()),
            "Expected 1 to 16 steps",
        )?;
        block
            .steps()
            .iter()
            .try_for_each(|step| Self::action(&step.clone().into()))
    }
}

/// Upper bound on shapes in one annotation batch. Raised from 16 so a complex
/// drawing (flower, garment) fits one update; a single `curve` carries up to
/// 64 points.
pub(super) const MAX_SHAPES: usize = 64;

fn require(valid: bool, message: &str) -> Result<(), ControlError> {
    if valid {
        Ok(())
    } else {
        Err(ControlError::InvalidRequest(message.into()))
    }
}

fn nonblank(text: &str) -> Result<(), ControlError> {
    require(!text.trim().is_empty(), "Expected nonblank text")
}

fn check_target(field: &str, target: &Target) -> Result<(), ControlError> {
    match target {
        Target::Point(p) => point(&format!("{field}.point"), *p),
        Target::Query(query) => require(
            !query.trim().is_empty(),
            &format!("{field}.query must be a nonblank string"),
        ),
    }
}

fn point(field: &str, p: NormPoint) -> Result<(), ControlError> {
    if super::canvas::point(p) {
        return Ok(());
    }
    let axis = if (0.0..=1.0).contains(&p.x) { "y" } else { "x" };
    Err(ControlError::InvalidRequest(format!(
        "{field}.{axis} must be in [0,1]. Express x and y as fractions of screen width and height."
    )))
}

fn circle(center: NormPoint, radius: f64) -> Result<(), ControlError> {
    point("circle.center", center)?;
    require(
        radius.is_finite() && radius > 0.0,
        "circle.radius_px must be positive",
    )
}

fn rectangle(bounds: Rect) -> Result<(), ControlError> {
    require(
        bounds.width > 0 && bounds.height > 0,
        "box.bounds.width and height must be positive",
    )
}

fn arrow(from: NormPoint, to: NormPoint) -> Result<(), ControlError> {
    point("arrow.from", from)?;
    point("arrow.to", to)
}

fn label(at: NormPoint, text: &str) -> Result<(), ControlError> {
    point("label.at", at)?;
    nonblank(text)
}

/// Upper bound for a formula's LaTeX source. Generous for an aligned system
/// of equations, small enough that parsing and layout stay bounded.
const MAX_FORMULA_CHARS: usize = 2000;
/// Default and bounds for `formula.size_px` (em height in pixels).
const FORMULA_SIZE: std::ops::RangeInclusive<f64> = 10.0..=96.0;

fn formula(at: NormPoint, latex: &str, size_px: Option<f64>) -> Result<(), ControlError> {
    point("formula.at", at)?;
    require(!latex.trim().is_empty(), "formula.latex must not be blank")?;
    require(
        latex.chars().count() <= MAX_FORMULA_CHARS,
        "formula.latex must be at most 2000 characters",
    )?;
    require(
        !latex
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t'),
        "formula.latex must not contain control characters",
    )?;
    if let Some(size) = size_px {
        require(
            size.is_finite() && FORMULA_SIZE.contains(&size),
            "formula.size_px must be in [10, 96]",
        )?;
    }
    Ok(())
}

fn ellipse(center: NormPoint, rx: f64, ry: f64, rotation_deg: f64) -> Result<(), ControlError> {
    point("ellipse.center", center)?;
    require(
        rx.is_finite() && rx > 0.0 && ry.is_finite() && ry > 0.0,
        "ellipse radii must be positive",
    )?;
    require(
        rotation_deg.is_finite(),
        "ellipse.rotation_deg must be finite",
    )
}

fn line(from: NormPoint, to: NormPoint, width_px: Option<f64>) -> Result<(), ControlError> {
    point("line.from", from)?;
    point("line.to", to)?;
    if let Some(width) = width_px {
        require(
            width.is_finite() && width > 0.0 && width <= 64.0,
            "line.width_px must be in (0, 64]",
        )?;
    }
    Ok(())
}

fn curve_check(curve: &crate::overlay::Curve) -> Result<(), ControlError> {
    require(
        (2..=64).contains(&curve.points.len()),
        "curve.points must contain 2 to 64 points",
    )?;
    for (i, p) in curve.points.iter().enumerate() {
        point(&format!("curve.points[{i}]"), *p)?;
    }
    Ok(())
}
