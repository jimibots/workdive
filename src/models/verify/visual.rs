use super::{Arc, Check, Ctx, ModelError, Rect, Verdict, Verify, cancellable, evaluate};
use crate::models::{Decider, VerifyFramesInput};
use futures::future::BoxFuture;

pub(in crate::models) struct Visual {
    pub decider: Arc<dyn Decider>,
    pub os_first: bool,
    pub roi: Option<Rect>,
}

/// A crop smaller than this share of the frame adds no legible detail; send
/// only the full pair instead of a duplicate.
const CROP_MAX_SHARE: f64 = 0.9;
/// Native-resolution context kept around the target region so the model can
/// see the control and what sits next to it.
const CROP_PADDING_PX: i32 = 16;

/// The region a visual verdict should focus on: the configured override,
/// else the action's target region.
fn focus_region(check: &Check, roi: Option<Rect>) -> Option<Rect> {
    let region = roi.or(check.target_roi)?;
    let screen = check.before.bounds;
    let left = region.x.max(screen.x);
    let top = region.y.max(screen.y);
    let right = (i64::from(region.x) + i64::from(region.width))
        .min(i64::from(screen.x) + i64::from(screen.width));
    let bottom = (i64::from(region.y) + i64::from(region.height))
        .min(i64::from(screen.y) + i64::from(screen.height));
    let width = right - i64::from(left);
    let height = bottom - i64::from(top);
    if width <= 0 || height <= 0 {
        return None;
    }
    // Pad by a fixed margin, clamped to the observation.
    let x = left.saturating_sub(CROP_PADDING_PX).max(screen.x);
    let y = top.saturating_sub(CROP_PADDING_PX).max(screen.y);
    let x_end =
        (right + i64::from(CROP_PADDING_PX)).min(i64::from(screen.x) + i64::from(screen.width));
    let y_end =
        (bottom + i64::from(CROP_PADDING_PX)).min(i64::from(screen.y) + i64::from(screen.height));
    Some(Rect {
        x,
        y,
        width: (x_end - i64::from(x)) as u32,
        height: (y_end - i64::from(y)) as u32,
    })
}

fn crop_pair(
    check: &Check,
    region: Rect,
) -> Option<(Arc<image::RgbaImage>, Arc<image::RgbaImage>)> {
    let screen = check.before.bounds;
    let share = f64::from(region.width) * f64::from(region.height)
        / (f64::from(screen.width) * f64::from(screen.height)).max(1.0);
    if share >= CROP_MAX_SHARE {
        return None;
    }
    let (x, y, w, h) = crate::frame::frame_roi(&check.before, region)?;
    let frame_size = check.before.frame.dimensions();
    if w < 8 || h < 8 || (w, h) == frame_size {
        return None;
    }
    if check.after.frame.dimensions() != frame_size {
        return None;
    }
    let before = image::imageops::crop_imm(&*check.before.frame, x, y, w, h).to_image();
    let after = image::imageops::crop_imm(&*check.after.frame, x, y, w, h).to_image();
    Some((Arc::new(before), Arc::new(after)))
}

impl Verify for Visual {
    fn assess(&self, ctx: Ctx, check: Check) -> BoxFuture<'static, Result<Verdict, ModelError>> {
        let decider = self.decider.clone();
        let roi = self.roi;
        let local = roi.is_some() || check.target_roi.is_some() || self.os_first;
        Box::pin(async move {
            cancellable(&ctx, async {
                if local
                    && let result @ (Verdict::Confirmed { .. } | Verdict::Contradicted { .. }) =
                        evaluate(&check, roi)
                {
                    return Ok(result);
                }
                // Keep OS metadata and clipboard digests local.
                let region = focus_region(&check, roi);
                // The rectangle the caller focused on (configured override,
                // else the action's target region) is reported as-is; the
                // crop uses the padded region around it.
                let target_roi = roi.or(check.target_roi);
                let crop =
                    region.and_then(|region| crop_pair(&check, region).map(|pair| (region, pair)));
                let (crop, frame_note) = match crop {
                    Some((region, (before, after))) => (
                        Some((before, after)),
                        Some(format!(
                            "Image 1 = BEFORE (full screen); Image 2 = AFTER (full screen); \
                             Image 3 = BEFORE cropped to the target region ({}x{} at {},{}); \
                             Image 4 = AFTER cropped to the same region at the same scale. \
                             The crop is the primary evidence; the full pair shows whether \
                             the change happened elsewhere.",
                            region.width, region.height, region.x, region.y
                        )),
                    ),
                    None => (None, None),
                };
                decider
                    .verify_frames(
                        ctx.clone(),
                        VerifyFramesInput {
                            before: check.before.frame,
                            after: check.after.frame,
                            expected_effect: check.expected_effect,
                            stop_condition: check.stop_condition,
                            crop,
                            target_roi,
                            frame_note,
                        },
                    )
                    .await
            })
            .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::{Observation, WindowInfo};
    use crate::models::OsPredicate;
    use image::Rgba;

    fn observation(id: u64, width: u32, height: u32) -> Observation {
        Observation {
            observation_id: id,
            captured_at: tokio::time::Instant::now(),
            bounds: Rect {
                x: 0,
                y: 0,
                width,
                height,
            },
            frame: Arc::new(image::RgbaImage::from_pixel(
                width,
                height,
                Rgba([32, 64, 96, 255]),
            )),
            monitors: Vec::new(),
            active_window: Some(WindowInfo {
                editable: None,
                id: "1".into(),
                title: "Editor".into(),
                app: Some("Editor".into()),
                bounds: None,
            }),
            pointer: None,
        }
    }

    #[test]
    fn focus_region_keeps_the_target_and_a_small_context_margin() {
        let check = Check {
            target_roi: Some(Rect {
                x: 100,
                y: 80,
                width: 40,
                height: 20,
            }),
            before: observation(1, 800, 600),
            after: observation(2, 800, 600),
            expected_effect: "clicked".into(),
            stop_condition: None,
            predicate: Some(OsPredicate::FocusChanged),
        };
        let region = focus_region(&check, None).unwrap();
        assert!(region.x <= 100 && region.y <= 80);
        assert!(region.x + region.width as i32 >= 140);
        assert!(region.height <= 20 + 2 * CROP_PADDING_PX as u32);
    }

    #[test]
    fn a_small_region_is_cropped_and_a_full_screen_region_is_not() {
        let mut check = Check {
            target_roi: None,
            before: observation(1, 400, 300),
            after: observation(2, 400, 300),
            expected_effect: "clicked".into(),
            stop_condition: None,
            predicate: None,
        };
        assert!(
            crop_pair(
                &check,
                Rect {
                    x: 0,
                    y: 0,
                    width: 400,
                    height: 300
                }
            )
            .is_none()
        );
        let region = Rect {
            x: 100,
            y: 80,
            width: 40,
            height: 20,
        };
        let (before, after) = crop_pair(&check, region).unwrap();
        assert_eq!(before.dimensions(), (40, 20));
        assert_eq!(after.dimensions(), (40, 20));
        check.target_roi = Some(region);
        let region = focus_region(&check, None).unwrap();
        let (before, _) = crop_pair(&check, region).unwrap();
        assert!(before.width() > 40);
        assert!(before.width() < 400);
    }
}
