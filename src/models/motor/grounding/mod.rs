use cache::{CachedGrounding, GroundingCache, GroundingCacheKey};
use image::{RgbaImage, imageops};
use serde::Deserialize;
use serde_json::Value;
use std::sync::{Arc, Mutex};

use super::{
    Ctx, ModelError, MotorEvent, NormPoint, Observation, Rect, center, valid_point, vision,
};
use crate::models::GroundingCandidate;

pub mod cache;

pub(super) struct Client {
    pub http: vision::Http,
    pub cache: Mutex<GroundingCache>,
    /// Consecutive failed attempts per query, with the time of the last one.
    /// A retry adds a hint to the prompt so a deterministic model is not
    /// asked the identical question twice.
    pub retries: Mutex<std::collections::HashMap<String, (u8, std::time::Instant)>>,
}

/// Default longest edge for full-screen grounding requests. A provider can
/// raise or lower it with `vision_max_edge`; the native-resolution crop used
/// for refinement is never downscaled by this constant.
const MAX_EDGE: u32 = 1024;
type Location = (NormPoint, Option<Rect>);

#[derive(Clone, Copy)]
enum Space {
    Normalized,
    Pixel,
    Norm1000,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScopedQuery {
    query: String,
    roi: Rect,
}

pub(super) async fn locate(
    ctx: &Ctx,
    client: &Client,
    obs: &Observation,
    query: &str,
) -> Result<Option<MotorEvent>, ModelError> {
    let scoped = query
        .trim_start()
        .starts_with('{')
        .then(|| serde_json::from_str::<ScopedQuery>(query))
        .transpose()
        .map_err(|_| ModelError::Config("Invalid scoped query".into()))?;
    let (query, roi) = scoped
        .as_ref()
        .map_or((query, obs.bounds), |q| (q.query.as_str(), q.roi));
    let (x, y, w, h) = crate::frame::frame_roi(obs, roi)
        .ok_or_else(|| ModelError::Config("Invalid grounding region".into()))?;
    if query.trim().is_empty() {
        return Err(ModelError::Config("Empty grounding query".into()));
    }
    let viewport = if (w, h) == obs.frame.dimensions() {
        obs.frame.clone()
    } else {
        Arc::new(imageops::crop_imm(&*obs.frame, x, y, w, h).to_image())
    };
    let query = query.trim();
    // Include raster shape: equal byte sequences can represent different images.
    let key = GroundingCacheKey::new(viewport.as_raw(), &format!("{w}x{h}:{query}"), roi);
    let cached = client.cache.lock().unwrap().lookup(&key, viewport.as_raw());
    // Keep cached points ROI-relative, including when the enclosing capture moves.
    let absolute = |mut point: NormPoint| {
        if roi != obs.bounds {
            point.x = (f64::from(roi.x) - f64::from(obs.bounds.x)
                + point.x * f64::from(roi.width - 1))
                / f64::from((obs.bounds.width - 1).max(1));
            point.y = (f64::from(roi.y) - f64::from(obs.bounds.y)
                + point.y * f64::from(roi.height - 1))
                / f64::from((obs.bounds.height - 1).max(1));
        }
        point
    };
    let observation_id = obs.observation_id;
    let attempt = {
        let mut retries = client.retries.lock().unwrap();
        match retries.get_mut(query) {
            Some((count, at)) if at.elapsed() < std::time::Duration::from_secs(45) => *count,
            _ => {
                retries.remove(query);
                0
            }
        }
    };
    // A large viewport is downscaled before the model sees it (norm1000 over
    // 1280 px quantises to ~3.4 screen px per step on a 3420 px display), so
    // the answer is only coarse. When the target is small the coarse point is
    // re-located once on a native-resolution crop around it.
    let edge = client.http.vision_max_edge.unwrap_or(MAX_EDGE);
    let downscaled = viewport.width().max(viewport.height()) > edge;
    let CachedGrounding { point, bounds } = if let Some(hit) = cached {
        hit
    } else {
        let (reply, size) = request(ctx, &client.http, viewport.clone(), query, attempt).await?;
        if let Some(options) = reply.get("candidates") {
            let options = options.as_array().ok_or_else(invalid)?;
            if options.is_empty() {
                return Ok(None);
            }
            if options.len() > 64 {
                return Err(invalid());
            }
            let default_space = reply
                .get("space")
                .filter(|v| !v.is_null())
                .or_else(|| reply.get("coordinate_space").filter(|v| !v.is_null()));
            let mut candidates = Vec::with_capacity(options.len());
            for candidate in options {
                let label = candidate["label"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(invalid)?;
                let (point, bounds) =
                    parse(candidate, size, roi, default_space)?.ok_or_else(invalid)?;
                candidates.push(GroundingCandidate {
                    label: label.into(),
                    point: absolute(point),
                    bounds,
                });
            }
            return Ok(Some(MotorEvent::Candidates {
                observation_id,
                candidates,
            }));
        }
        let Some((point, bounds)) = parse(&reply, size, roi, None)? else {
            return Ok(None);
        };
        let coarse = CachedGrounding { point, bounds };
        let value = if downscaled && needs_refinement(&coarse, obs.bounds, roi) {
            // A refinement is an improvement attempt, not a requirement: a
            // protocol error or an implausible answer keeps the coarse point
            // rather than failing the action.
            match refine_point(ctx, &client.http, &viewport, roi, query, coarse, attempt).await {
                Ok(Some(refined)) => refined,
                Ok(None) | Err(_) => coarse,
            }
        } else {
            coarse
        };
        client
            .cache
            .lock()
            .unwrap()
            .insert(key, viewport.as_raw(), value);
        value
    };
    Ok(Some(MotorEvent::Target {
        observation_id,
        point: absolute(point),
        bounds,
    }))
}

/// Verification of an action located through this client did not confirm the
/// effect: drop the remembered point for `query` and note the miss so the
/// next attempt is phrased as a re-check instead of repeating the same answer.
pub(super) fn note_miss(client: &Client, query: &str) {
    // Only this query's entries are stale. A different query's cached point
    // (for example one prefetched while this step ran) stays usable.
    client.cache.lock().unwrap().clear_query(query);
    if !query.is_empty() {
        let mut retries = client.retries.lock().unwrap();
        let entry = retries
            .entry(query.to_owned())
            .or_insert((0, std::time::Instant::now()));
        if entry.1.elapsed() >= std::time::Duration::from_secs(45) {
            entry.0 = 0;
        }
        entry.0 = entry.0.saturating_add(1).min(3);
        entry.1 = std::time::Instant::now();
    }
}

/// The action was confirmed: clear the miss counter for the query.
pub(super) fn note_hit(client: &Client, query: &str) {
    client.retries.lock().unwrap().remove(query);
}

/// A small target is where a few pixels of quantisation matter. A bare point
/// carries no size information, but the coarse answer can now include the
/// control's own outline: when the point sits inside a labelled box and the
/// box is large enough (both sides over 64 screen px), a second API call buys
/// little, so the refinement is skipped.
fn needs_refinement(coarse: &CachedGrounding, screen: Rect, _roi: Rect) -> bool {
    let Some(bounds) = coarse.bounds else {
        // A bare point carries no size information and is the least precise
        // answer there is: always give it the native-resolution second look.
        return true;
    };
    // A box the point does not sit inside is not trustworthy enough to skip
    // the native look; refine it like a bare point.
    if let Ok((x, y)) = coarse.point.to_pixel(screen)
        && !bounds.contains(x, y)
    {
        return true;
    }
    // A labelled box only needs refinement when it is small enough that
    // quantisation can put the click near or outside its edge. The native
    // crop buys accuracy there; for a large control the box is a trustworthy
    // target and the extra round trip is not worth it.
    let width = bounds.width.min(screen.width);
    let height = bounds.height.min(screen.height);
    width <= 64 || height <= 64
}

/// Re-locate on a native-resolution crop around the coarse answer.
///
/// `viewport` is the frame the coarse point is relative to; `roi` its screen
/// rectangle. Returns the refined location in the same coordinate space as the
/// coarse one (point relative to `viewport`, bounds absolute in screen px).
async fn refine_point(
    ctx: &Ctx,
    http: &vision::Http,
    viewport: &RgbaImage,
    roi: Rect,
    query: &str,
    coarse: CachedGrounding,
    attempt: u8,
) -> Result<Option<CachedGrounding>, ModelError> {
    let (vw, vh) = viewport.dimensions();
    if vw < 24 || vh < 24 {
        return Ok(None);
    }
    let (vw_i, vh_i) = (vw as i32, vh as i32);
    let cx = (coarse.point.x * f64::from(vw - 1)).round() as i32;
    let cy = (coarse.point.y * f64::from(vh - 1)).round() as i32;
    // A window a quarter of the viewport around the answer keeps neighbours
    // visible, so an adjacent button with a similar label cannot be mistaken.
    let half_w = ((vw / 8) as i32).max(96).min(vw_i / 2);
    let half_h = ((vh / 8) as i32).max(72).min(vh_i / 2);
    let left = (cx - half_w).clamp(0, vw_i - 1);
    let top = (cy - half_h).clamp(0, vh_i - 1);
    let right = (cx + half_w).clamp(left + 1, vw_i);
    let bottom = (cy + half_h).clamp(top + 1, vh_i);
    let (ax, ay) = (left as u32, top as u32);
    let (aw, ah) = ((right - left) as u32, (bottom - top) as u32);
    // A crop covering nearly the whole viewport would just repeat the request.
    if aw * ah >= vw * vh * 3 / 4 {
        return Ok(None);
    }
    // Only a crop the endpoint will see at native resolution adds anything:
    // if it would be downscaled again, the same quantisation applies.
    let edge = http.vision_max_edge.unwrap_or(MAX_EDGE);
    if aw.max(ah) > edge || edge < 64 {
        return Ok(None);
    }
    let crop = imageops::crop_imm(viewport, ax, ay, aw, ah).to_image();
    // Tell the model this is a magnified detail view with the target near
    // its centre; without that framing a vision model sometimes reads the
    // crop as a small full screen.
    let detail = format!(
        "The following image is a magnified detail view of one part of the screen, \n\
         cropped around a first estimate of the target. The target is near the centre \n\
         of this detail view. Report coordinates relative to this detail view only."
    );
    let (reply, size) =
        request_with(ctx, http, Arc::new(crop), query, attempt, Some(&detail)).await?;
    // The crop covers this rectangle of the screen, in virtual desktop pixels.
    let map_x = |value: u32| -> i32 {
        roi.x.saturating_add(
            ((f64::from(value) * f64::from(roi.width - 1)) / f64::from(vw.saturating_sub(1).max(1)))
                .round() as i32,
        )
    };
    let map_y = |value: u32| -> i32 {
        roi.y.saturating_add(
            ((f64::from(value) * f64::from(roi.height - 1))
                / f64::from(vh.saturating_sub(1).max(1)))
            .round() as i32,
        )
    };
    let crop_screen = Rect {
        x: map_x(ax),
        y: map_y(ay),
        width: map_x(ax + aw - 1).saturating_sub(map_x(ax)).max(0) as u32 + 1,
        height: map_y(ay + ah - 1).saturating_sub(map_y(ay)).max(0) as u32 + 1,
    };
    let Some((point_in_crop, bounds)) = parse(&reply, size, crop_screen, None)? else {
        return Ok(None);
    };
    // Map the crop-relative point back to the viewport-relative space.
    let px = (f64::from(ax) + point_in_crop.x * f64::from(aw - 1)) / f64::from(vw - 1);
    let py = (f64::from(ay) + point_in_crop.y * f64::from(ah - 1)) / f64::from(vh - 1);
    let point = NormPoint {
        x: px.clamp(0., 1.),
        y: py.clamp(0., 1.),
    };
    // The crop was centred on the coarse answer: a refined point that lands
    // far from that centre came from the model reading the crop as another
    // full screen. Keep such a jump out rather than moving the click across
    // the window; the coarse answer was already on target.
    let jump_x = (point.x - coarse.point.x).abs() * f64::from(vw - 1);
    let jump_y = (point.y - coarse.point.y).abs() * f64::from(vh - 1);
    if jump_x > f64::from(aw) / 4.0 || jump_y > f64::from(ah) / 4.0 {
        return Ok(None);
    }
    Ok(valid_point(point).then_some(CachedGrounding { point, bounds }))
}

async fn request(
    ctx: &Ctx,
    client: &vision::Http,
    frame: Arc<RgbaImage>,
    query: &str,
    attempt: u8,
) -> Result<(Value, (u32, u32)), ModelError> {
    request_with(ctx, client, frame, query, attempt, None).await
}

async fn request_with(
    ctx: &Ctx,
    client: &vision::Http,
    frame: Arc<RgbaImage>,
    query: &str,
    attempt: u8,
    preface: Option<&str>,
) -> Result<(Value, (u32, u32)), ModelError> {
    let edge = client.vision_max_edge.unwrap_or(MAX_EDGE);
    let (url, size) = tokio::task::spawn_blocking(move || vision::png_url(&frame, edge))
        .await
        .map_err(|_| ModelError::Unavailable("Image encoder stopped".into()))??;
    let hint = if attempt > 0 {
        format!(
            "\nA previous click at an earlier location found for this element had no visible effect. \
             Look again carefully: if two controls share a similar label choose the one that matches the \
             whole query, and return the exact centre of the intended control's visible boundary."
        )
    } else {
        String::new()
    };
    let intro = preface.map(|text| format!("{text}\n")).unwrap_or_default();
    let prompt = format!(
        "{intro}Localize the UI element {query:?}. Return only JSON.\n\
         Visible match: {{\"x\":<int 0-1000>,\"y\":<int 0-1000>,\"space\":\"norm1000\",\
         \"bounds\":[<left>,<top>,<right>,<bottom>]}} with a point inside the control and the \
         control's own visible outline as bounds (omit bounds if the outline is unclear).\n\
         No match: {{\"found\":false}}.\n\
         Several plausible matches: {{\"candidates\":[{{\"label\":\"...\",\"x\":<int>,\"y\":<int>,\
         \"bounds\":[...]}}],\"space\":\"norm1000\"}}.\n\
         Coordinates are relative to this image, from top left to bottom right.{hint}"
    );
    ctx.check_budget()?;
    let result = client.structured(prompt, vec![url]).await?;
    Ok((result, size))
}

fn invalid() -> ModelError {
    ModelError::Protocol("Invalid grounding coordinates".into())
}

fn parse(
    reply: &Value,
    size: (u32, u32),
    screen: Rect,
    default_space: Option<&Value>,
) -> Result<Option<Location>, ModelError> {
    if reply.get("found") == Some(&Value::Bool(false)) {
        return Ok(None);
    }
    let point = reply
        .get("point")
        .or_else(|| (reply.is_array() || reply.get("x").is_some()).then_some(reply))
        .filter(|v| !v.is_null())
        .map(|p| {
            if p.is_object() {
                Ok([
                    p["x"].as_f64().ok_or_else(invalid)?,
                    p["y"].as_f64().ok_or_else(invalid)?,
                ])
            } else {
                serde_json::from_value::<[f64; 2]>(p.clone()).map_err(|_| invalid())
            }
        })
        .transpose()?;
    let raw_bounds = reply
        .get("bounds")
        .or_else(|| reply.get("bbox"))
        .filter(|v| !v.is_null());
    let bounds = raw_bounds
        .map(|v| {
            if v.is_object() {
                Ok([
                    v["x"].as_f64().ok_or_else(invalid)?,
                    v["y"].as_f64().ok_or_else(invalid)?,
                    v["width"].as_f64().ok_or_else(invalid)?,
                    v["height"].as_f64().ok_or_else(invalid)?,
                ])
            } else {
                serde_json::from_value::<[f64; 4]>(v.clone()).map_err(|_| invalid())
            }
        })
        .transpose()?;
    let space = match reply
        .get("space")
        .filter(|v| !v.is_null())
        .or_else(|| reply.get("coordinate_space").filter(|v| !v.is_null()))
        .or(default_space)
    {
        Some(Value::String(s)) => match s.as_str() {
            "pixel" | "pixels" => Space::Pixel,
            "normalized" => Space::Normalized,
            "norm1000" | "thousand" | "0-1000" => Space::Norm1000,
            _ => return Err(invalid()),
        },
        None => match reply.get("normalized") {
            Some(Value::Bool(true)) => Space::Normalized,
            Some(Value::Bool(false)) => Space::Pixel,
            None if point
                .iter()
                .flatten()
                .chain(bounds.iter().flatten())
                .any(|&n| n > 1.) =>
            {
                Space::Pixel
            }
            None => Space::Normalized,
            _ => return Err(invalid()),
        },
        _ => return Err(invalid()),
    };
    let normalize = |x: f64, y: f64| {
        let point = match space {
            Space::Pixel => {
                if size.0 == 0 || size.1 == 0 {
                    return Err(invalid());
                }
                if x > f64::from(size.0 - 1) || y > f64::from(size.1 - 1) {
                    return Err(invalid());
                }
                NormPoint {
                    x: x / f64::from((size.0 - 1).max(1)),
                    y: y / f64::from((size.1 - 1).max(1)),
                }
            }
            Space::Norm1000 => {
                if ![x, y]
                    .into_iter()
                    .all(|n| n.is_finite() && (0.0..=1000.0).contains(&n))
                {
                    return Err(invalid());
                }
                NormPoint {
                    x: x / 1000.,
                    y: y / 1000.,
                }
            }
            Space::Normalized => NormPoint { x, y },
        };
        valid_point(point).then_some(point).ok_or_else(invalid)
    };
    let rect = bounds
        .map(|[x0, y0, mut x1, mut y1]| {
            if raw_bounds.is_some_and(Value::is_object) {
                // A pixel Rect uses a count, while corner coordinates are inclusive.
                let adjustment = if matches!(space, Space::Pixel) {
                    1.
                } else {
                    0.
                };
                if x1 <= 0. || y1 <= 0. {
                    return Err(invalid());
                }
                x1 += x0 - adjustment;
                y1 += y0 - adjustment;
            }
            if x0 > x1 || y0 > y1 {
                return Err(invalid());
            }
            let a = normalize(x0, y0)?;
            let b = normalize(x1, y1)?;
            let axis = |start: f64, end: f64, origin: i32, length: u32| {
                if length == 0 {
                    return Err(invalid());
                }
                let scale = f64::from(length - 1);
                let start = (start * scale).round() as u32;
                let end = (end * scale).round() as u32;
                Ok((
                    origin.checked_add_unsigned(start).ok_or_else(invalid)?,
                    end - start + 1,
                ))
            };
            let (x, width) = axis(a.x, b.x, screen.x, screen.width)?;
            let (y, height) = axis(a.y, b.y, screen.y, screen.height)?;
            Ok(Rect {
                x,
                y,
                width,
                height,
            })
        })
        .transpose()?;
    let point = match (point, rect) {
        // A box that is button-sized and contains the stated point: the centre
        // of that box is steadier than the raw point, which may sit near an
        // edge of the control. Large boxes (a whole pane) keep the point:
        // only part of them was meant.
        (Some([x, y]), Some(rect)) => {
            let point = normalize(x, y)?;
            let inside = rect.width <= 160
                && rect.height <= 96
                && point_to_screen(point, screen).is_some_and(|(px, py)| {
                    px >= rect.x
                        && py >= rect.y
                        && px < rect.x.saturating_add_unsigned(rect.width)
                        && py < rect.y.saturating_add_unsigned(rect.height)
                });
            if inside {
                // `rect` is correct for small boxes; keeping it gives the
                // verifier a tight target region.
                center(rect, screen).unwrap_or(point)
            } else {
                point
            }
        }
        (Some([x, y]), None) => normalize(x, y)?,
        (None, Some(rect)) => center(rect, screen)?,
        (None, None) => return Err(invalid()),
    };
    Ok(Some((point, rect)))
}

/// A normalized, screen-relative point back in virtual desktop pixels.
fn point_to_screen(point: NormPoint, screen: Rect) -> Option<(i32, i32)> {
    let axis = |value: f64, origin: i32, length: u32| -> Option<i32> {
        (length > 0).then(|| origin.saturating_add((value * f64::from(length - 1)).round() as i32))
    };
    Some((
        axis(point.x, screen.x, screen.width)?,
        axis(point.y, screen.y, screen.height)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn parse_rejects_zero_raster_and_screen_dimensions_without_panicking() {
        let screen = Rect {
            x: 0,
            y: 0,
            width: 100,
            height: 100,
        };
        assert!(matches!(
            parse(
                &json!({"x": 0, "y": 0, "space": "pixel"}),
                (0, 100),
                screen,
                None
            ),
            Err(ModelError::Protocol(_))
        ));
        assert!(matches!(
            parse(
                &json!({"x": 0.5, "y": 0.5, "bounds": [0.1, 0.1, 0.5, 0.5], "space": "normalized"}),
                (100, 100),
                Rect { width: 0, ..screen },
                None,
            ),
            Err(ModelError::Protocol(_))
        ));
    }

    #[test]
    fn small_bounds_recenter_an_off_center_point_and_large_bounds_keep_it() {
        let screen = Rect {
            x: 0,
            y: 0,
            width: 100,
            height: 100,
        };
        // Button-sized box: the stated point is inside it but near an edge;
        // the centre of the visible box is the steadier click target.
        let (point, bounds) = parse(
            &json!({"point":[0.42,0.42],"bounds":[0.4,0.4,0.6,0.6],"space":"normalized"}),
            (100, 100),
            screen,
            None,
        )
        .unwrap()
        .unwrap();
        let bounds = bounds.unwrap();
        assert_eq!(bounds.width, 20);
        assert!((point.x - 0.5).abs() < 1e-6, "{point:?}");
        assert!((point.y - 0.5).abs() < 1e-6, "{point:?}");
        // A pane-sized box is only a region hint: the model's point wins.
        let (point, _) = parse(
            &json!({"point":[0.3,0.3],"bounds":[0.0,0.0,1.0,1.0],"space":"normalized"}),
            (100, 100),
            screen,
            None,
        )
        .unwrap()
        .unwrap();
        assert!((point.x - 0.3).abs() < 1e-6, "{point:?}");
    }

    #[test]
    fn a_missed_click_clears_the_cache_and_counts_a_retry() {
        let profile = crate::config::ProviderConfig {
            kind: "openai-grounding".into(),
            endpoint: Some("http://127.0.0.1:1/ground".into()),
            model: Some("grounder".into()),
            ..Default::default()
        }
        .profile();
        let client = Client {
            http: vision::Http::chat(&profile, None).unwrap(),
            cache: Mutex::new(GroundingCache::default()),
            retries: Mutex::new(Default::default()),
        };
        let key = GroundingCacheKey::new(b"frame", "1x1:Save", observation_bounds());
        client.cache.lock().unwrap().insert(
            key.clone(),
            b"frame",
            CachedGrounding {
                point: NormPoint { x: 0.5, y: 0.5 },
                bounds: None,
            },
        );
        assert!(
            client
                .cache
                .lock()
                .unwrap()
                .lookup(&key, b"frame")
                .is_some()
        );
        note_miss(&client, "Save");
        assert!(
            client
                .cache
                .lock()
                .unwrap()
                .lookup(&key, b"frame")
                .is_none()
        );
        assert_eq!(client.retries.lock().unwrap().get("Save").unwrap().0, 1);
        note_miss(&client, "Save");
        assert_eq!(client.retries.lock().unwrap().get("Save").unwrap().0, 2);
        note_hit(&client, "Save");
        assert!(client.retries.lock().unwrap().get("Save").is_none());
    }

    fn observation_bounds() -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: 10,
            height: 10,
        }
    }

    #[test]
    fn refinement_is_skipped_only_for_large_boxes_holding_the_point() {
        let screen = Rect {
            x: 0,
            y: 0,
            width: 1000,
            height: 800,
        };
        let point = NormPoint { x: 0.5, y: 0.5 };
        // A bare point has no size evidence: always refine.
        assert!(needs_refinement(
            &CachedGrounding {
                point,
                bounds: None
            },
            screen,
            screen
        ));
        // A large box that contains the point: the coarse answer is good
        // enough, skip the second API call.
        let large = Rect {
            x: 400,
            y: 350,
            width: 200,
            height: 100,
        };
        assert!(!needs_refinement(
            &CachedGrounding {
                point,
                bounds: Some(large)
            },
            screen,
            screen
        ));
        // A small box still gets the native-resolution refinement.
        let small = Rect {
            x: 490,
            y: 390,
            width: 20,
            height: 20,
        };
        assert!(needs_refinement(
            &CachedGrounding {
                point,
                bounds: Some(small)
            },
            screen,
            screen
        ));
        // A large box that does not contain the point is not trustworthy.
        let elsewhere = Rect {
            x: 0,
            y: 0,
            width: 500,
            height: 300,
        };
        assert!(needs_refinement(
            &CachedGrounding {
                point,
                bounds: Some(elsewhere)
            },
            screen,
            screen
        ));
    }

    #[tokio::test]
    async fn locate_candidates_inherits_top_level_coordinate_space() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut req = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = stream.read(&mut chunk).await.unwrap();
                if n == 0 {
                    break;
                }
                req.extend_from_slice(&chunk[..n]);
                if let Some(pos) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&req[..pos]);
                    let content_len = headers
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    if req.len() >= pos + 4 + content_len {
                        break;
                    }
                }
            }
            let body = json!({
                "coordinate_space": "norm1000",
                "candidates": [{"label": "Save", "x": 500, "y": 800}]
            })
            .to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        });

        let profile = crate::config::ProviderConfig {
            kind: "openai-grounding".into(),
            endpoint: Some(format!("http://{addr}/ground")),
            model: Some("grounder".into()),
            ..Default::default()
        }
        .profile();
        let client = Client {
            http: vision::Http::chat(&profile, None).unwrap(),
            cache: Mutex::new(GroundingCache::default()),
            retries: Mutex::new(Default::default()),
        };
        let bounds = Rect {
            x: 0,
            y: 0,
            width: 20,
            height: 10,
        };
        let obs = Observation {
            observation_id: 7,
            captured_at: tokio::time::Instant::now(),
            bounds,
            frame: Arc::new(RgbaImage::new(20, 10)),
            monitors: vec![],
            active_window: None,
            pointer: None,
        };
        let ctx = Ctx {
            budget: None,
            execution_mode: Default::default(),
            command_origin: None,
            memory: Default::default(),
            session_id: "grounding".into(),
            generation_id: 1,
            deadline: tokio::time::Instant::now() + std::time::Duration::from_secs(5),
            cancellation_token: Default::default(),

            query_preview: None,
        };

        let event = locate(&ctx, &client, &obs, "Save").await.unwrap().unwrap();
        match event {
            MotorEvent::Candidates {
                observation_id,
                candidates,
            } => {
                assert_eq!(observation_id, 7);
                assert_eq!(candidates.len(), 1);
                assert_eq!(candidates[0].label, "Save");
                assert_eq!(candidates[0].point, NormPoint { x: 0.5, y: 0.8 });
            }
            other => panic!("expected candidates, got {other:?}"),
        }
    }
}
