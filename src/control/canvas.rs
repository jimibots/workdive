use super::*;

pub(super) fn changes(update: &Update) -> Option<Vec<OverlayShape>> {
    Some(match update {
        Update::SceneDelta { changes, .. } => changes.clone(),
        Update::Ready(Action::Clear) => vec![],
        Update::Ready(Action::Circle {
            center,
            radius_px,
            color,
            fill,
        }) => vec![OverlayShape::Circle {
            center: *center,
            radius_px: *radius_px,
            color: *color,
            fill: *fill,
        }],
        Update::Ready(Action::Ellipse {
            center,
            radius_x_px,
            radius_y_px,
            rotation_deg,
            color,
            fill,
        }) => vec![OverlayShape::Ellipse {
            center: *center,
            radius_x_px: *radius_x_px,
            radius_y_px: *radius_y_px,
            rotation_deg: *rotation_deg,
            color: *color,
            fill: *fill,
        }],
        Update::Ready(Action::Box {
            bounds,
            color,
            fill,
        }) => vec![OverlayShape::Box {
            bounds: *bounds,
            color: *color,
            fill: *fill,
        }],
        Update::Ready(Action::Arrow { from, to, color }) => vec![OverlayShape::Arrow {
            from: *from,
            to: *to,
            color: *color,
        }],
        Update::Ready(Action::Line {
            from,
            to,
            width_px,
            color,
        }) => vec![OverlayShape::Line {
            from: *from,
            to: *to,
            width_px: *width_px,
            color: *color,
        }],
        Update::Ready(Action::Curve(curve)) => vec![OverlayShape::Curve(curve.clone())],
        Update::Ready(Action::Label { at, text, color }) => vec![OverlayShape::Label {
            at: *at,
            text: text.clone(),
            color: *color,
        }],
        Update::Ready(Action::Formula {
            at,
            latex,
            size_px,
            color,
        }) => vec![OverlayShape::Formula {
            at: *at,
            latex: latex.clone(),
            size_px: *size_px,
            color: *color,
        }],
        _ => return None,
    })
}

pub(super) fn point(p: NormPoint) -> bool {
    (0.0..=1.0).contains(&p.x) && (0.0..=1.0).contains(&p.y)
}
