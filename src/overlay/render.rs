//! Both native windows and the in-memory preview use premultiplied RGBA.

use cosmic_text::{
    Align, Attrs, Buffer, Color, Ellipsize, EllipsizeHeightLimit, FontSystem, Metrics, Shaping,
    SwashCache, Weight, Wrap,
};
use tiny_skia::{FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};

use super::*;
use crate::i18n::{I18nCatalog, MsgKey};

const INK: Color = Color::rgb(244, 241, 234);
const MUTED: Color = Color::rgb(194, 191, 184);
/// Vermilion: the single accent for active, recording and progress.
const ACCENT: Color = Color::rgb(217, 78, 40);
const GLASS_GLOW: Color = Color::rgb(125, 211, 252);
const GLASS_LINE: Color = Color::rgb(240, 249, 255);
const SOFT_SHADOW: Color = Color::rgb(15, 23, 42);
const DARK: Color = Color::rgba(20, 21, 24, 250);
const RIM: Color = Color::rgb(116, 116, 119);
const COAL: Color = Color::rgb(20, 21, 24);
const AMBER: Color = Color::rgb(255, 211, 148);
/// Orange of the voice-input glyph: the tall centre bar in every state.
pub(super) const VOICE_ORANGE: Color = Color::rgb(255, 149, 0);
/// Pure white for the Stop control, which must read as an icon on the dark pill.
const WHITE: Color = Color::rgb(255, 255, 255);

// Font discovery scans the whole system. Share that immutable inventory
// between offscreen previews and the owner, keeping shaping caches local.
pub(super) fn font_system() -> FontSystem {
    static FONTS: std::sync::OnceLock<(String, cosmic_text::fontdb::Database)> =
        std::sync::OnceLock::new();
    let (locale, db) = FONTS.get_or_init(|| {
        let (locale, mut db) = FontSystem::new().into_locale_and_db();
        let families = if cfg!(target_os = "windows") {
            ["Segoe UI", "Arial"]
        } else if cfg!(target_os = "macos") {
            [".AppleSystemUIFont", "Helvetica Neue"]
        } else {
            ["Noto Sans", "DejaVu Sans"]
        };
        for name in families {
            if db
                .faces()
                .any(|f| f.families.iter().any(|(family, _)| family == name))
            {
                db.set_sans_serif_family(name);
                break;
            }
        }
        (locale, db)
    });
    FontSystem::new_with_locale_and_db(locale.clone(), db.clone())
}

fn line_path(a: (f32, f32), b: (f32, f32)) -> Option<Path> {
    let mut p = PathBuilder::new();
    p.move_to(a.0, a.1);
    p.line_to(b.0, b.1);
    p.finish()
}

/// The shared voice-input glyph used by every platform: three rounded
/// vertical bars, a tall orange centre bar flanked by two shorter ink bars.
/// `unit` maps the 24-unit design grid to pixels; `phase` bounces the bars
/// while speech is arriving.
pub(super) fn voice_bars(p: &mut Pixmap, cx: f32, cy: f32, unit: f32, phase: Option<f32>) {
    let bar = |p: &mut Pixmap, dx: f32, half: f32, color: Color, width: f32| {
        if let Some(path) = line_path(
            (cx + dx * unit, cy - half * unit),
            (cx + dx * unit, cy + half * unit),
        ) {
            stroke(p, &path, color, width * unit);
        }
    };
    let (center, left, right) = match phase {
        Some(t) => (
            (7. * 1. + 2. * (t * 8.2).sin()).clamp(5., 9.),
            (4. + 1.4 * (t * 8.2 + 2.1).sin()).clamp(2.6, 5.4),
            (4. + 1.4 * (t * 8.2 - 2.1).sin()).clamp(2.6, 5.4),
        ),
        None => (7., 4., 4.),
    };
    bar(p, -5., left, INK, 2.4);
    bar(p, 5., right, INK, 2.4);
    bar(p, 0., center, VOICE_ORANGE, 3.2);
}

pub(super) fn face(pixels: &mut Pixmap, radius_px: u32, s: f32, opacity: u8) {
    let b = Rect {
        x: 0,
        y: 0,
        width: pixels.width(),
        height: pixels.height(),
    };
    let edge = (0.75 * s).round().max(1.) as u32;
    let Some(outer) = rounded(b, radius_px as f32) else {
        return;
    };
    let Some(inner) = rounded(inset(b, edge, edge), radius_px.saturating_sub(edge) as f32) else {
        return;
    };
    let mut rim = PathBuilder::new();
    rim.push_path(&outer);
    rim.push_path(&inner);
    pixels.fill_path(
        &rim.finish().unwrap(),
        &paint(RIM),
        FillRule::EvenOdd,
        Transform::identity(),
        None,
    );
    fill(pixels, &inner, Color::rgba(20, 21, 24, opacity));
}

pub(super) fn label_size(
    fonts: &mut FontSystem,
    text: &str,
    s: f32,
    area: Rect,
    index: bool,
) -> (u32, u32) {
    let px = |n: f32| (n * s).round() as u32;
    let (pad, min, weight) = if index {
        (px(8.), px(28.), Weight::BOLD)
    } else {
        (px(10.), px(32.), Weight::NORMAL)
    };
    let natural = if index {
        measure_text(fonts, text, None, s, weight).0
    } else {
        crate::i18n::measure_width(fonts, text, 14. * s).ceil() as u32
    };
    let w = (natural + pad * 2).max(min).min(px(320.)).min(area.width);
    let (_, h) = measure_text(
        fonts,
        text,
        Some(w.saturating_sub(pad * 2).max(1)),
        s,
        weight,
    );
    (w, (h + px(8.)).max(min).min(area.height))
}

pub struct RenderedScene {
    pub canvas: Pixmap,
    pub pill: Pixmap,
    pub layout: PillLayout,
}

pub(super) struct Renderer {
    pub(super) fonts: FontSystem,
    cache: SwashCache,
    pub(super) displays: Vec<crate::desktop::MonitorInfo>,
    /// Editor caret rect from the last `pill` render (pill-local pixels).
    pub(super) caret: Option<Rect>,
    /// Horizontal offset into the full editor text (pill-local pixels) that
    /// the last editor frame started drawing from; a long draft scrolls so
    /// the caret stays visible and clicks map back through this offset.
    pub(super) editor_scroll: f32,
    recording_type: Option<RecordingType>,
}

#[derive(Clone, Copy)]
struct RecordingType {
    scale: f32,
    label: &'static str,
    label_width: u32,
    digit: f32,
    colon: f32,
}

impl RecordingType {
    fn measure(fonts: &mut FontSystem, scale: f32, label: &'static str) -> Self {
        let size = scale * 12. / 14.;
        let label_width = measure_text(fonts, label, None, size, Weight::SEMIBOLD).0;
        // Reserve the 00:00 run once. Some system sans faces have proportional
        // figures, so give every digit the widest advance in that face.
        let sample = wrap_text(fonts, "00:00\n0123456789\n:", None, size, Weight::MEDIUM);
        let mut runs = sample.layout_runs();
        let width = runs.next().map_or(0., |run| run.line_w);
        let digits = runs.next().into_iter().flat_map(|run| run.glyphs);
        let colon = runs.next().map_or(0., |run| run.line_w);
        let digit = digits.fold((width - colon) / 4., |w, g| w.max(g.w));
        Self {
            scale,
            label,
            label_width,
            digit,
            colon,
        }
    }
}

fn paint(color: Color) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(color.r(), color.g(), color.b(), color.a());
    paint
}

pub(super) fn stroke(pixels: &mut Pixmap, path: &Path, color: Color, width: f32) {
    let stroke = Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    };
    pixels.stroke_path(path, &paint(color), &stroke, Transform::identity(), None);
}

/// The pen colour for an annotation shape; `Ink` keeps the classic white pen.
fn shape_color(color: ShapeColor) -> Color {
    match color {
        ShapeColor::Ink => INK,
        ShapeColor::Red => Color::rgb(235, 64, 52),
        ShapeColor::Orange => Color::rgb(255, 149, 0),
        ShapeColor::Yellow => Color::rgb(255, 214, 10),
        ShapeColor::Green => Color::rgb(52, 199, 89),
        ShapeColor::Blue => Color::rgb(64, 156, 255),
        ShapeColor::Purple => Color::rgb(191, 90, 242),
        ShapeColor::Pink => Color::rgb(255, 105, 180),
        ShapeColor::Brown => Color::rgb(150, 100, 60),
        ShapeColor::White => Color::rgb(255, 255, 255),
        ShapeColor::Black => Color::rgb(20, 21, 24),
        ShapeColor::Grey => Color::rgb(150, 150, 155),
        ShapeColor::Cyan => Color::rgb(64, 214, 224),
    }
}

/// A rotated ellipse as a path in canvas pixels.
fn ellipse_path(cx: f32, cy: f32, rx: f32, ry: f32, rotation_deg: f32) -> Option<Path> {
    if !(rx > 0.0 && ry > 0.0) {
        return None;
    }
    let oval = tiny_skia::Rect::from_xywh(cx - rx, cy - ry, rx * 2.0, ry * 2.0)?;
    let path = PathBuilder::from_oval(oval)?;
    if rotation_deg == 0.0 {
        return Some(path);
    }
    path.transform(Transform::from_rotate_at(rotation_deg, cx, cy))
}

/// A smooth Catmull-Rom spline through the points, emitted as cubic Béziers.
/// Two points make a straight segment; many points make a flowing outline.
fn curve_path(points: &[(f32, f32)], closed: bool) -> Option<Path> {
    let n = points.len();
    if n == 0 {
        return None;
    }
    let mut p = PathBuilder::new();
    if n == 1 {
        p.move_to(points[0].0, points[0].1);
        return p.finish();
    }
    if n == 2 {
        p.move_to(points[0].0, points[0].1);
        p.line_to(points[1].0, points[1].1);
        return p.finish();
    }
    // Catmull-Rom needs a neighbour on each side; endpoints mirror themselves.
    let at = |i: isize| -> (f32, f32) {
        if closed {
            let m = n as isize;
            points[(((i % m) + m) % m) as usize]
        } else if i < 0 {
            points[0]
        } else if i as usize >= n {
            points[n - 1]
        } else {
            points[i as usize]
        }
    };
    p.move_to(points[0].0, points[0].1);
    let segments = if closed { n } else { n - 1 };
    for i in 0..segments {
        let (p0x, p0y) = at(i as isize - 1);
        let (p1x, p1y) = at(i as isize);
        let (p2x, p2y) = at(i as isize + 1);
        let (p3x, p3y) = at(i as isize + 2);
        let c1x = p1x + (p2x - p0x) / 6.0;
        let c1y = p1y + (p2y - p0y) / 6.0;
        let c2x = p2x - (p3x - p1x) / 6.0;
        let c2y = p2y - (p3y - p1y) / 6.0;
        p.cubic_to(c1x, c1y, c2x, c2y, p2x, p2y);
    }
    if closed {
        p.close();
    }
    p.finish()
}

/// Hairline pen default for outlines (pixels at scale 1).
const PEN_WIDTH: f32 = 1.5;

fn draw_annotation(
    canvas: &mut Pixmap,
    path: &Path,
    pen: Color,
    filled: bool,
    width_px: Option<f64>,
    scale: f32,
) {
    if filled {
        fill(canvas, path, alpha(pen, 0.28));
    }
    stroke(canvas, path, alpha(COAL, 0.9), 3.5);
    let w = width_px
        .filter(|w| w.is_finite() && *w > 0.0)
        .map_or(PEN_WIDTH * scale.max(1.0), |w| w as f32);
    stroke(canvas, path, pen, w);
}

pub(super) fn fill(pixels: &mut Pixmap, path: &Path, color: Color) {
    pixels.fill_path(
        path,
        &paint(color),
        FillRule::Winding,
        Transform::identity(),
        None,
    );
}

pub(super) fn rounded(b: Rect, radius: f32) -> Option<Path> {
    let (x, y, w, h) = (b.x as f32, b.y as f32, b.width as f32, b.height as f32);
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = radius.min(w.min(h) * 0.5);
    let mut p = PathBuilder::new();
    let d = r * 0.44771525;
    p.move_to(x + r, y);
    p.line_to(x + w - r, y);
    p.cubic_to(x + w - d, y, x + w, y + d, x + w, y + r);
    p.line_to(x + w, y + h - r);
    p.cubic_to(x + w, y + h - d, x + w - d, y + h, x + w - r, y + h);
    p.line_to(x + r, y + h);
    p.cubic_to(x + d, y + h, x, y + h - d, x, y + h - r);
    p.line_to(x, y + r);
    p.cubic_to(x, y + d, x + d, y, x + r, y);
    p.close();
    p.finish()
}

fn inset(b: Rect, dx: u32, dy: u32) -> Rect {
    Rect {
        x: b.x.saturating_add_unsigned(dx),
        y: b.y.saturating_add_unsigned(dy),
        width: b.width.saturating_sub(2 * dx),
        height: b.height.saturating_sub(2 * dy),
    }
}

fn raster(bounds: Rect) -> Result<Pixmap, OverlayError> {
    Pixmap::new(bounds.width, bounds.height)
        .ok_or_else(|| OverlayError::Backend(format!("pixmap {bounds:?}")))
}

fn arrow(a: (f32, f32), b: (f32, f32), scale: f32) -> Option<Path> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = dx.hypot(dy);
    if len < 1.0 {
        return PathBuilder::from_circle(a.0, a.1, 2.0);
    }
    let (ux, uy) = (dx / len, dy / len);
    let head = (0.42 * len).min(14.0 * scale);
    let mut p = PathBuilder::new();
    p.move_to(a.0, a.1);
    p.line_to(b.0, b.1);
    for side in [-0.55, 0.55] {
        p.move_to(b.0, b.1);
        p.line_to(b.0 - head * (ux + side * uy), b.1 - head * (uy - side * ux));
    }
    p.finish()
}

/// Source-over compositing into the premultiplied tiny-skia byte buffer.
pub(super) fn draw_text(
    (fonts, cache): (&mut FontSystem, &mut SwashCache),
    pixels: &mut Pixmap,
    b: Rect,
    text: &str,
    color: Color,
    style: (f32, Weight, Align),
    keep_end: bool,
) -> i32 {
    if b.width == 0 || b.height == 0 || text.is_empty() {
        return 0;
    }
    let (size, weight, align) = style;
    let mut buffer = Buffer::new_empty(Metrics::new(size, b.height as f32));
    buffer.set_size(Some(b.width as f32), Some(b.height as f32));
    buffer.set_wrap(Wrap::None);
    let limit = EllipsizeHeightLimit::Lines(1);
    buffer.set_ellipsize(if keep_end {
        Ellipsize::Start(limit)
    } else {
        Ellipsize::End(limit)
    });
    buffer.set_text(
        text.lines().next().unwrap_or_default(),
        &Attrs::new().weight(weight),
        Shaping::Advanced,
        Some(align),
    );
    buffer.shape_until_scroll(fonts, false);
    let width = buffer
        .layout_runs()
        .next()
        .map_or(0, |r| r.line_w.ceil() as i32);
    draw_buffer((fonts, cache), pixels, b, color, &mut buffer);
    width
}

/// Draw one line without truncating for an ellipsis: the caller already chose
/// the visible substring and clips it to `b`. Used by the editing field so a
/// long draft never drops its last character behind an ellipsis.
fn draw_text_clipped(
    (fonts, cache): (&mut FontSystem, &mut SwashCache),
    pixels: &mut Pixmap,
    b: Rect,
    text: &str,
    color: Color,
    style: (f32, Weight, Align),
) -> i32 {
    if b.width == 0 || b.height == 0 || text.is_empty() {
        return 0;
    }
    let (size, weight, align) = style;
    let mut buffer = Buffer::new_empty(Metrics::new(size, b.height as f32));
    buffer.set_size(Some(b.width as f32), Some(b.height as f32));
    buffer.set_wrap(Wrap::None);
    buffer.set_ellipsize(Ellipsize::None);
    buffer.set_text(
        text.lines().next().unwrap_or_default(),
        &Attrs::new().weight(weight),
        Shaping::Advanced,
        Some(align),
    );
    buffer.shape_until_scroll(fonts, false);
    let width = buffer
        .layout_runs()
        .next()
        .map_or(0, |r| r.line_w.ceil() as i32);
    draw_buffer((fonts, cache), pixels, b, color, &mut buffer);
    width
}

fn wrap_text(
    fonts: &mut FontSystem,
    text: &str,
    width: Option<u32>,
    scale: f32,
    weight: Weight,
) -> Buffer {
    let mut buffer = Buffer::new_empty(Metrics::new(14. * scale, 20. * scale));
    buffer.set_size(width.map(|value| value as f32), None);
    buffer.set_wrap(Wrap::WordOrGlyph);
    buffer.set_text(
        text,
        &Attrs::new().weight(weight),
        Shaping::Advanced,
        Some(Align::Left),
    );
    buffer.shape_until_scroll(fonts, false);
    buffer
}

pub(super) fn measure_text(
    fonts: &mut FontSystem,
    text: &str,
    width: Option<u32>,
    scale: f32,
    weight: Weight,
) -> (u32, u32) {
    wrap_text(fonts, text, width, scale, weight)
        .layout_runs()
        .fold((0, 0), |(w, _), r| {
            (
                w.max(r.line_w.ceil() as u32),
                (r.line_top + r.line_height).ceil() as u32,
            )
        })
}

/// One `(character index, x offset in pixels)` pair per caret boundary of
/// `text`, shaped like the pill editor at `size` pixels with normal weight.
/// The first entry is always `(0, 0.)`.
fn caret_boundaries(fonts: &mut FontSystem, text: &str, size: f32) -> Vec<(usize, f32)> {
    let mut out = vec![(0usize, 0.0f32)];
    if text.is_empty() {
        return out;
    }
    let mut buffer = Buffer::new_empty(Metrics::new(size, size * 1.4));
    buffer.set_size(None, None);
    buffer.set_wrap(Wrap::None);
    buffer.set_text(
        text,
        &Attrs::new().weight(Weight::NORMAL),
        Shaping::Advanced,
        Some(Align::Left),
    );
    buffer.shape_until_scroll(fonts, false);
    for run in buffer.layout_runs() {
        for glyph in run.glyphs {
            let end = glyph.end.min(text.len());
            if !text.is_char_boundary(end) {
                continue;
            }
            let chars = text[..end].chars().count();
            let x = glyph.x + glyph.w;
            match out.last_mut() {
                Some(last) if last.0 == chars => last.1 = last.1.max(x),
                _ => out.push((chars, x)),
            }
        }
    }
    out.sort_by_key(|b| b.0);
    out
}

/// The drawing window for the editing field: the first boundary at or after
/// `off` anchors the line so the tail always fits inside `width`, and the last
/// boundary that ends within that width is the exclusive end character.
fn visible_editor_window(bounds: &[(usize, f32)], off: f32, width: f32) -> (f32, usize, usize) {
    let start = bounds
        .iter()
        .position(|b| b.1 >= off - 0.01)
        .unwrap_or(bounds.len().saturating_sub(1));
    let base_x = bounds[start].1;
    let first_char = bounds[start].0;
    let end_char = bounds
        .iter()
        .rev()
        .find(|b| b.1 <= base_x + width + 0.01)
        .map_or(first_char, |b| b.0);
    (base_x, first_char, end_char.max(first_char))
}

/// X offset of the caret placed before character `index`.
fn boundary_x(bounds: &[(usize, f32)], index: usize) -> f32 {
    bounds
        .iter()
        .rev()
        .find(|b| b.0 <= index)
        .map_or(0., |b| b.1)
}

/// Character index of the boundary closest to `x`.
fn nearest_boundary(bounds: &[(usize, f32)], x: f32) -> usize {
    bounds
        .iter()
        .min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs()))
        .map_or(0, |b| b.0)
}

pub(super) fn draw_buffer(
    (fonts, cache): (&mut FontSystem, &mut SwashCache),
    pixels: &mut Pixmap,
    b: Rect,
    color: Color,
    buffer: &mut Buffer,
) {
    let (pw, ph) = (pixels.width() as i32, pixels.height() as i32);
    let dst = pixels.data_mut();
    buffer.draw(fonts, cache, color, |x, y, w, h, c| {
        for py in y..y + h as i32 {
            for px in x..x + w as i32 {
                let (dx, dy) = (b.x + px, b.y + py);
                if px < 0
                    || py < 0
                    || px >= b.width as i32
                    || py >= b.height as i32
                    || !(0..pw).contains(&dx)
                    || !(0..ph).contains(&dy)
                {
                    continue;
                }
                let i = 4 * (dy as usize * pw as usize + dx as usize);
                let alpha = u32::from(c.a());
                for (d, s) in dst[i..i + 4].iter_mut().zip([c.r(), c.g(), c.b(), 255]) {
                    *d = ((u32::from(s) * alpha + u32::from(*d) * (255 - alpha) + 127) / 255) as u8;
                }
            }
        }
    });
}

/// Typeset `latex` at `em` pixels with RaTeX and return an RGBA pixmap.
/// Returns None on a parse/layout/render failure (the caller logs and skips).
fn typeset_formula(latex: &str, em: f32, pen: Color) -> Option<Pixmap> {
    use ratex_layout::{LayoutOptions, layout, to_display_list, validate_layout};
    use ratex_parser::parse;
    use ratex_render::{RenderOptions, render_to_png};
    use ratex_types::color::Color as MathColor;
    use ratex_types::math_style::MathStyle;

    let ast = parse(latex).map_err(|e| e.to_string()).ok()?;
    let options = LayoutOptions::default()
        .with_style(MathStyle::Display)
        .with_color(MathColor::rgb(
            f32::from(pen.r()) / 255.0,
            f32::from(pen.g()) / 255.0,
            f32::from(pen.b()) / 255.0,
        ));
    let layout_box = layout(&ast, &options);
    validate_layout(&layout_box).ok()?;
    let display = to_display_list(&layout_box);
    let render = RenderOptions {
        font_size: em,
        padding: 2.0,
        background_color: MathColor::new(0.0, 0.0, 0.0, 0.0),
        font_dir: String::new(),
        device_pixel_ratio: 1.0,
    };
    let png = render_to_png(&display, &render).ok()?;
    Pixmap::decode_png(&png).ok()
}

impl Renderer {
    pub(super) fn new() -> Self {
        Self {
            fonts: font_system(),
            cache: SwashCache::new(),
            displays: vec![],
            caret: None,
            editor_scroll: 0.,
            recording_type: None,
        }
    }

    fn text(
        &mut self,
        pixels: &mut Pixmap,
        b: Rect,
        text: &str,
        color: Color,
        style: (f32, Weight, Align),
        keep_end: bool,
    ) -> i32 {
        draw_text(
            (&mut self.fonts, &mut self.cache),
            pixels,
            b,
            text,
            color,
            style,
            keep_end,
        )
    }

    fn text_clipped(
        &mut self,
        pixels: &mut Pixmap,
        b: Rect,
        text: &str,
        color: Color,
        style: (f32, Weight, Align),
    ) -> i32 {
        draw_text_clipped(
            (&mut self.fonts, &mut self.cache),
            pixels,
            b,
            text,
            color,
            style,
        )
    }

    #[cfg(test)]
    pub(super) fn render(
        &mut self,
        scene: &Scene,
        workspace: Rect,
        dock: Rect,
        presentation: &HudPresentation,
        top_offset: u32,
    ) -> Result<RenderedScene, OverlayError> {
        let layout = PillLayout::live_with_fonts(
            scene,
            dock,
            HudOptions {
                top_offset,
                ..Default::default()
            },
            presentation,
            None,
            &mut self.fonts,
        );
        let canvas = self.annotations(scene, workspace, presentation, layout.scale)?;
        let pill = self.pill(&scene.pill, &layout, "", None)?;
        Ok(RenderedScene {
            canvas,
            pill,
            layout,
        })
    }

    fn scale_at(&self, (x, y): (i32, i32), fallback: f32) -> f32 {
        self.displays
            .iter()
            .find(|m| m.bounds.contains(x, y))
            .map_or(fallback, |m| (m.scale_factor as f32).clamp(0.5, 3.))
    }

    // Physical displays need not tile their bounding rectangle. Only clear
    // scanline spans in gaps that a new path could have crossed.
    fn clip_outputs(&self, pixels: &mut Pixmap, workspace: Rect, damage: &[Rect]) {
        if self.displays.len() < 2 {
            return;
        }
        let stride = pixels.width() as usize;
        for rect in damage {
            let end = rect.x as usize + rect.width as usize;
            for row in rect.y as usize..rect.y as usize + rect.height as usize {
                let y = workspace.y + row as i32;
                let mut x = rect.x as usize;
                for m in &self.displays {
                    if !m.bounds.contains(m.bounds.x, y) {
                        continue;
                    }
                    let left = (m.bounds.x - workspace.x).max(0) as usize;
                    if left > x {
                        pixels.pixels_mut()[row * stride + x..row * stride + left.min(end)]
                            .fill(tiny_skia::PremultipliedColorU8::TRANSPARENT);
                    }
                    x = x.max(left + m.bounds.width as usize);
                    if x >= end {
                        break;
                    }
                }
                if x < end {
                    pixels.pixels_mut()[row * stride + x..row * stride + end]
                        .fill(tiny_skia::PremultipliedColorU8::TRANSPARENT);
                }
            }
        }
    }

    fn area(&self, workspace: Rect, (x, y): (i32, i32)) -> Rect {
        let b = self
            .displays
            .iter()
            .find(|m| m.bounds.contains(x, y))
            .map_or(workspace, |m| m.bounds);
        let b = layout::intersection(b, workspace).unwrap_or(workspace);
        Rect {
            x: b.x - workspace.x,
            y: b.y - workspace.y,
            ..b
        }
    }

    fn marker(
        &mut self,
        marks: &mut Marks<'_>,
        workspace: Rect,
        point: (i32, i32),
        text: &str,
        color: Color,
        occupied: &mut Vec<Rect>,
    ) {
        let s = marks.scale;
        let area = self.area(workspace, point);
        let (width, height) = label_size(&mut self.fonts, text, s, area, true);
        let x = point.0 - workspace.x;
        let y = point.1 - workspace.y;
        let (w, h) = (width as i32, height as i32);
        let gap = (27. * s).round() as i32;
        let candidates = [
            (x - w / 2, y - h - gap),
            (x - w / 2, y + gap),
            (x + gap, y - h / 2),
            (x - w - gap, y - h / 2),
        ];
        let position = |(x, y): (i32, i32)| Rect {
            x: x.clamp(area.x, area.x + (area.width - width) as i32),
            y: y.clamp(area.y, area.y + (area.height - height) as i32),
            width,
            height,
        };
        let b = candidates
            .into_iter()
            .map(position)
            .find(|b| {
                !b.contains(x, y)
                    && !occupied
                        .iter()
                        .any(|r| layout::intersection(*b, *r).is_some())
            })
            .unwrap_or_else(|| position(candidates[0]));
        occupied.push(b);
        if let Some(path) = rounded(b, height as f32 * 0.5) {
            marks.mark(&path, 2.);
            fill(marks.pixels, &path, DARK);
            stroke(marks.pixels, &path, color, 1.5 * s);
            self.wrapped(
                marks.pixels,
                inset(b, (8. * s).round() as u32, 0),
                text,
                s,
                Weight::BOLD,
                Align::Center,
            );
        }
    }

    fn previews(
        &mut self,
        canvas: &mut Pixmap,
        workspace: Rect,
        steps: &[ConfirmPreview],
        scale: f32,
        numbered: bool,
    ) {
        let local = |(x, y): (i32, i32)| {
            (
                (x - workspace.x) as f32 + 0.5,
                (y - workspace.y) as f32 + 0.5,
            )
        };
        let ends = |step: &ConfirmPreview| match step.geometry {
            PreviewGeometry::Target(t) => (t.point, t.point),
            PreviewGeometry::Drag { from, to } => (from, to),
        };
        for pair in steps.windows(2) {
            let from = local(ends(&pair[0]).1);
            let to = local(ends(&pair[1]).0);
            if let Some(path) = line_path(from, to) {
                let mut style = Stroke {
                    dash: tiny_skia::StrokeDash::new(vec![5. * scale, 4. * scale], 0.),
                    ..Default::default()
                };
                for (width, color) in [(3.5, alpha(COAL, 0.9)), (1.5, ACCENT)] {
                    style.width = width * scale;
                    canvas.stroke_path(&path, &paint(color), &style, Transform::identity(), None);
                }
            }
        }
        let mut marks = Marks {
            pixels: canvas,
            damage: vec![],
            scale,
        };
        let mut occupied = Vec::new();
        for step in steps {
            let scale = self.scale_at(ends(step).1, scale);
            marks.scale = scale;
            let mut draw = |path: Option<Path>, width: f32| {
                if let Some(path) = path {
                    stroke(marks.pixels, &path, alpha(COAL, 0.9), (width + 2.) * scale);
                    stroke(marks.pixels, &path, ACCENT, width * scale);
                }
            };
            match step.geometry {
                PreviewGeometry::Target(HudTarget {
                    bounds: Some(b), ..
                }) => {
                    draw(
                        rounded(
                            Rect {
                                x: b.x - workspace.x,
                                y: b.y - workspace.y,
                                ..b
                            },
                            4. * scale,
                        ),
                        2.,
                    );
                }
                PreviewGeometry::Drag { from, to } => {
                    let (x, y) = local(from);
                    let (u, v) = local(to);
                    let len = (u - x).hypot(v - y);
                    if len > 5. * scale {
                        let t = 5. * scale / len;
                        draw(
                            arrow((x + t * (u - x), y + t * (v - y)), (u, v), scale),
                            2.5,
                        );
                    }
                    draw(PathBuilder::from_circle(x, y, 5. * scale), 2.5);
                }
                _ => {}
            }
            let point = ends(step).1;
            let (x, y) = local(point);
            draw(PathBuilder::from_circle(x, y, 21. * scale), 2.5);
            if numbered && let Some(index) = step.step_index {
                let label = match step.label.as_deref().filter(|t| !t.trim().is_empty()) {
                    Some(t) => format!("{index}  {t}"),
                    None => index.to_string(),
                };
                self.marker(&mut marks, workspace, point, &label, ACCENT, &mut occupied);
            }
        }
    }
    pub(super) fn annotations(
        &mut self,
        scene: &Scene,
        workspace: Rect,
        presentation: &HudPresentation,
        scale: f32,
    ) -> Result<Pixmap, OverlayError> {
        let mut canvas = raster(workspace)?;
        if let HudPresentation::Trusted(TrustedPresentation::DesktopReview {
            preview: Some(preview),
            ..
        }) = presentation
        {
            self.previews(
                &mut canvas,
                workspace,
                std::slice::from_ref(preview),
                scale,
                false,
            );
        }
        if let HudPresentation::DryRun(steps) = presentation {
            self.previews(&mut canvas, workspace, steps, scale, true);
        }
        if !matches!(presentation, HudPresentation::None)
            || matches!(scene.pill, PillState::Reviewing(_))
        {
            self.clip_outputs(
                &mut canvas,
                workspace,
                &[Rect {
                    x: 0,
                    y: 0,
                    ..workspace
                }],
            );
            return Ok(canvas);
        }
        // Annotation sizes and coordinates are physical desktop pixels.
        let pos = |p: NormPoint| -> Result<_, OverlayError> {
            let (x, y) = p
                .to_pixel(scene.bounds)
                .map_err(|e| OverlayError::Backend(e.to_string()))?;
            Ok((
                (i64::from(x) - i64::from(workspace.x)) as f32 + 0.5,
                (i64::from(y) - i64::from(workspace.y)) as f32 + 0.5,
            ))
        };
        for shape in &scene.shapes {
            let (path, color, fill_it, width_px) = match shape {
                OverlayShape::Circle {
                    center,
                    radius_px,
                    color,
                    fill: filled,
                } => {
                    let (x, y) = pos(*center)?;
                    if !radius_px.is_finite() || *radius_px <= 0.0 {
                        return Err(OverlayError::Backend(format!("radius_px {radius_px}")));
                    }
                    (
                        PathBuilder::from_circle(x, y, *radius_px as f32),
                        color.unwrap_or_default(),
                        *filled,
                        None,
                    )
                }
                OverlayShape::Ellipse {
                    center,
                    radius_x_px,
                    radius_y_px,
                    rotation_deg,
                    color,
                    fill: filled,
                } => {
                    let (x, y) = pos(*center)?;
                    if !(radius_x_px.is_finite()
                        && radius_y_px.is_finite()
                        && *radius_x_px > 0.0
                        && *radius_y_px > 0.0)
                    {
                        return Err(OverlayError::Backend(format!(
                            "ellipse radii {radius_x_px} x {radius_y_px}"
                        )));
                    }
                    let rot = if rotation_deg.is_finite() {
                        *rotation_deg as f32
                    } else {
                        0.0
                    };
                    (
                        ellipse_path(x, y, *radius_x_px as f32, *radius_y_px as f32, rot),
                        color.unwrap_or_default(),
                        *filled,
                        None,
                    )
                }
                OverlayShape::Box {
                    bounds,
                    color,
                    fill: filled,
                } => (
                    rounded(
                        Rect {
                            x: bounds.x.saturating_sub(workspace.x),
                            y: bounds.y.saturating_sub(workspace.y),
                            ..*bounds
                        },
                        6.0,
                    ),
                    color.unwrap_or_default(),
                    *filled,
                    None,
                ),
                OverlayShape::Arrow { from, to, color } => (
                    arrow(pos(*from)?, pos(*to)?, 1.),
                    color.unwrap_or_default(),
                    false,
                    None,
                ),
                OverlayShape::Line {
                    from,
                    to,
                    width_px,
                    color,
                } => {
                    let a = pos(*from)?;
                    let b = pos(*to)?;
                    (line_path(a, b), color.unwrap_or_default(), false, *width_px)
                }
                OverlayShape::Curve(curve) => {
                    if curve.points.len() < 2 {
                        return Err(OverlayError::Backend(
                            "curve needs at least two points".into(),
                        ));
                    }
                    let mut pts = Vec::with_capacity(curve.points.len());
                    for point in &curve.points {
                        pts.push(pos(*point)?);
                    }
                    (
                        curve_path(&pts, curve.closed),
                        curve.color.unwrap_or_default(),
                        curve.fill,
                        None,
                    )
                }
                OverlayShape::Label { at, text, color } => {
                    let (x, y) = pos(*at)?;
                    let anchor = (workspace.x + x as i32, workspace.y + y as i32);
                    let scale = self.scale_at(anchor, scale);
                    let area = self.area(workspace, anchor);
                    let (width, height) = label_size(&mut self.fonts, text, scale, area, false);
                    let b = Rect {
                        x: (x as i32).clamp(area.x, area.x + (area.width - width) as i32),
                        y: (y as i32).clamp(area.y, area.y + (area.height - height) as i32),
                        width,
                        height,
                    };
                    if let Some(bg) = rounded(b, 9. * scale) {
                        let pen = shape_color(color.unwrap_or_default());
                        fill(&mut canvas, &bg, DARK);
                        stroke(&mut canvas, &bg, pen, scale);
                        self.wrapped_colored(
                            &mut canvas,
                            inset(b, (10. * scale).round() as u32, 0),
                            text,
                            scale,
                            Weight::NORMAL,
                            Align::Center,
                            pen,
                        );
                    }
                    continue;
                }
                OverlayShape::Formula {
                    at,
                    latex,
                    size_px,
                    color,
                } => {
                    let (x, y) = pos(*at)?;
                    let anchor = (workspace.x + x as i32, workspace.y + y as i32);
                    let scale = self.scale_at(anchor, scale);
                    let area = self.area(workspace, anchor);
                    let em = size_px.unwrap_or(22.0) as f32 * scale;
                    let pen = shape_color(color.unwrap_or_default());
                    self.formula(
                        &mut canvas,
                        latex,
                        em,
                        (x as i32, y as i32),
                        area,
                        pen,
                        scale,
                    );
                    continue;
                }
            };
            let path = path.ok_or_else(|| OverlayError::Backend("annotation path".into()))?;
            draw_annotation(
                &mut canvas,
                &path,
                shape_color(color),
                fill_it,
                width_px,
                scale,
            );
        }
        Ok(canvas)
    }

    /// Typeset a LaTeX formula with RaTeX and composite it onto the canvas
    /// inside a dark rounded card. A parse or layout error is logged and
    /// skipped: a broken formula never takes the whole overlay down.
    #[allow(clippy::too_many_arguments)]
    fn formula(
        &mut self,
        canvas: &mut Pixmap,
        latex: &str,
        em: f32,
        anchor: (i32, i32),
        area: Rect,
        pen: Color,
        scale: f32,
    ) {
        let Some(bitmap) = typeset_formula(latex, em, pen) else {
            return;
        };
        let pad = (10.0 * scale).round() as u32;
        let card_w = bitmap.width().saturating_add(pad * 2).min(area.width);
        let card_h = bitmap.height().saturating_add(pad * 2).min(area.height);
        let b = Rect {
            x: anchor
                .0
                .clamp(area.x, area.x + (area.width - card_w) as i32),
            y: anchor
                .1
                .clamp(area.y, area.y + (area.height - card_h) as i32),
            width: card_w,
            height: card_h,
        };
        if let Some(bg) = rounded(b, 9. * scale) {
            fill(canvas, &bg, DARK);
            stroke(canvas, &bg, pen, scale);
        }
        let inner = inset(b, pad, pad);
        canvas.draw_pixmap(
            inner.x,
            inner.y,
            bitmap.as_ref(),
            &tiny_skia::PixmapPaint::default(),
            Transform::identity(),
            None,
        );
    }

    fn recording_mark(
        &mut self,
        p: &mut Pixmap,
        layout: &PillLayout,
        mark: &layout::RecordingMark,
    ) {
        let s = layout.scale;
        let px = |n: f32| (n * s).round() as u32;
        let label = I18nCatalog::new(layout.locale)
            .text(MsgKey::RecActive)
            .trim_end_matches("{elapsed}")
            .trim_end();
        let metrics = match self.recording_type {
            Some(m) if m.scale == s && m.label == label => m,
            _ => {
                let m = RecordingType::measure(&mut self.fonts, s, label);
                self.recording_type = Some(m);
                m
            }
        };
        let (x, y) = if let Some(card) = &layout.card {
            let summary = card.summary;
            let bottom = summary.y as f32 + summary.height as f32 - card.overflow as f32;
            (
                summary.x as f32 + summary.width as f32 + 12. * s,
                (summary.y as f32 + 10. * s).min(bottom - 8. * s),
            )
        } else {
            (21. * s, p.height() as f32 - 13. * s)
        };
        if mark.paused {
            for dx in [-2., 2.] {
                let x = x + dx * s;
                stroke(
                    p,
                    &line_path((x, y - 3. * s), (x, y + 3. * s)).unwrap(),
                    WHITE,
                    2. * s,
                );
            }
        } else {
            fill(p, &PathBuilder::from_circle(x, y, 4. * s).unwrap(), ACCENT);
        }
        let mut cell = Rect {
            x: if layout.card.is_some() {
                (x + 10. * s).round() as i32
            } else {
                layout.status.x
            },
            y: (y - 8. * s).round() as i32,
            width: metrics.label_width,
            height: px(16.),
        };
        let mut left = cell.x as f32;
        if layout.card.is_none() {
            self.text(
                p,
                cell,
                label,
                INK,
                (12. * s, Weight::SEMIBOLD, Align::Left),
                false,
            );
            left += cell.width as f32 + 4. * s;
        }
        for (i, byte) in mark.elapsed.bytes().enumerate() {
            let advance = if byte == b':' {
                metrics.colon
            } else {
                metrics.digit
            };
            cell.x = left.round() as i32;
            cell.width = advance.ceil() as u32;
            self.text(
                p,
                cell,
                &mark.elapsed[i..i + 1],
                MUTED,
                (12. * s, Weight::MEDIUM, Align::Center),
                false,
            );
            left += advance;
        }
    }

    #[cfg(test)]
    pub(super) fn pill(
        &mut self,
        state: &PillState,
        layout: &PillLayout,
        command: &str,
        phase: Option<HudPhase>,
    ) -> Result<Pixmap, OverlayError> {
        let reason = layout.reason.clone();
        self.pill_with_reason(
            state,
            layout,
            command,
            phase,
            reason.as_deref(),
            None,
            false,
            command.chars().count(),
            None,
        )
    }

    /// Character index under a click at pill-local `local_x` inside the
    /// editing field. Uses the same shaping and horizontal scroll as the last
    /// editor frame, so clicking a glyph puts the caret at its boundary.
    pub(super) fn editor_index(
        &mut self,
        editor: Rect,
        scale: f32,
        text: &str,
        local_x: i32,
    ) -> usize {
        let size = 14. * scale;
        let bounds = caret_boundaries(&mut self.fonts, text, size);
        let x = local_x as f32 - editor.x as f32 + self.editor_scroll;
        nearest_boundary(&bounds, x)
    }

    /// Seconds since the speaking stretch began, when the pill is in its
    /// speaking presentation (bouncing bars + held transcript). None keeps
    /// the static bars.
    pub(super) fn pill_with_reason(
        &mut self,
        state: &PillState,
        layout: &PillLayout,
        command: &str,
        phase: Option<HudPhase>,
        reason: Option<&str>,
        speaking: Option<f32>,
        voice: bool,
        caret: usize,
        selection: Option<(usize, usize)>,
    ) -> Result<Pixmap, OverlayError> {
        use MsgKey::*;
        self.caret = None;
        if *state != PillState::Editing {
            self.editor_scroll = 0.;
        }
        let s = layout.scale;
        let px = |n: f32| (s * n).round() as u32;
        let c = I18nCatalog::new(layout.locale);
        let mut p = raster(layout.bounds)?;
        let radius = layout.radius();
        face(
            &mut p,
            radius,
            s,
            if layout.card.is_some() { 250 } else { 240 },
        );
        if let Some(card) = &layout.card {
            let b = Rect {
                x: 0,
                y: 0,
                ..layout.bounds
            };
            let pad = px(2.) + px(0.75).max(1);
            if let Some(path) = rounded(inset(b, pad, pad), radius.saturating_sub(pad) as f32) {
                stroke(&mut p, &path, ACCENT, 2. * s);
            }
            let bottom =
                (card.summary.y as u32 + card.summary.height).saturating_sub(card.overflow);
            let pinned = card.summary.y as u32 + px(20.) <= bottom;
            let mut write = |b: Rect, text: &str, color, weight, size| {
                let mut buffer = wrap_text(&mut self.fonts, text, Some(b.width), size, weight);
                let mut viewport = b;
                if !pinned || b == card.summary {
                    viewport.y -= card.scroll as i32;
                }
                let top = if pinned && b == card.summary {
                    card.summary.y
                } else {
                    px(14.) as i32
                };
                let start = viewport.y.max(top);
                let end = (viewport.y + viewport.height as i32).min(bottom as i32);
                if end <= start {
                    return;
                }
                let mut scroll = buffer.scroll();
                scroll.vertical = (start - viewport.y) as f32;
                viewport.y = start;
                viewport.height = (end - start) as u32;
                buffer.set_size(Some(b.width as f32), Some(viewport.height as f32));
                buffer.set_scroll(scroll);
                buffer.shape_until_scroll(&mut self.fonts, false);
                draw_buffer(
                    (&mut self.fonts, &mut self.cache),
                    &mut p,
                    viewport,
                    color,
                    &mut buffer,
                );
            };
            write(
                layout.status,
                &card.title,
                INK,
                Weight::SEMIBOLD,
                s * 16. / 14.,
            );
            write(card.summary, &card.detail, MUTED, Weight::NORMAL, s);
            if card.overflow > 0 {
                let top = px(54.);
                let height = (card.summary.y as u32 + card.summary.height)
                    .saturating_sub(card.overflow + top);
                let thumb = height as f32 * height as f32 / (height + card.overflow) as f32;
                let y = top as f32
                    + (height as f32 - thumb) * card.scroll as f32 / card.overflow as f32;
                if let Some(r) =
                    tiny_skia::Rect::from_xywh((b.width - px(9.)) as f32, y, 2. * s, thumb)
                {
                    p.fill_rect(r, &paint(MUTED), Transform::identity(), None);
                }
            }
            if let Some(timer) = card.timer
                && let Some(secs) = state.review_seconds(Instant::now())
            {
                self.text(
                    &mut p,
                    timer,
                    &c.format_auto_cancel(secs),
                    AMBER,
                    (13. * s, Weight::MEDIUM, Align::Left),
                    false,
                );
            }
            for (r, label, bg, fg) in [
                (layout.cancel, card.decline, Color::rgb(53, 53, 57), INK),
                (layout.confirm, card.accept, INK, COAL),
            ] {
                if let Some(r) = r
                    && let Some(path) = rounded(r, 10. * s)
                {
                    fill(&mut p, &path, bg);
                    self.text(
                        &mut p,
                        r,
                        label,
                        fg,
                        (14. * s, Weight::SEMIBOLD, Align::Center),
                        false,
                    );
                }
            }
        } else {
            let (x, y) = (21. * s, layout.status.height as f32 / 2.);
            let center = p.height() as f32 / 2.;
            let segment = |p: &mut Pixmap, a, b, color, width| {
                if let Some(path) = line_path(a, b) {
                    stroke(p, &path, color, width * s);
                }
            };
            let pencil = |p: &mut Pixmap, x: f32, y: f32| {
                segment(
                    p,
                    (x - 5. * s, y + 5. * s),
                    (x + 4. * s, y - 4. * s),
                    INK,
                    3.,
                );
                segment(
                    p,
                    (x + 6. * s, y - 6. * s),
                    (x + 6.2 * s, y - 6.2 * s),
                    INK,
                    3.,
                );
            };
            if let Some(r) = layout.editor {
                if *state == PillState::Editing {
                    pencil(&mut p, x, y);
                    let size = 14. * s;
                    let pending = command.is_empty();
                    let caret_x;
                    if pending {
                        self.text(
                            &mut p,
                            r,
                            c.text(PlaceholderInput),
                            MUTED,
                            (size, Weight::NORMAL, Align::Left),
                            true,
                        );
                        self.editor_scroll = 0.;
                        caret_x = r.x as f32;
                    } else {
                        let bounds = caret_boundaries(&mut self.fonts, command, size);
                        let caret_char = caret.min(command.chars().count());
                        let caret_abs = boundary_x(&bounds, caret_char);
                        let total = bounds.last().map_or(0., |b| b.1);
                        let width = r.width as f32;
                        let margin = size;
                        let max_off = (total - width).max(0.);
                        let mut off = self.editor_scroll.clamp(0., max_off);
                        if caret_abs < off + margin {
                            off = (caret_abs - margin).max(0.);
                        }
                        if caret_abs > off + width - margin {
                            off = (caret_abs - width + margin).min(max_off);
                        }
                        if total <= width {
                            off = 0.;
                        }
                        // Start drawing at the FIRST boundary at or after the
                        // scroll offset (ceil, not floor): flooring would shift
                        // the line left by up to one glyph and push the last
                        // character past the right edge, where it was dropped.
                        let (base_x, first_char, end_char) =
                            visible_editor_window(&bounds, off, width);
                        let chars: Vec<char> = command.chars().collect();
                        let shown: String = chars
                            [first_char.min(chars.len())..end_char.min(chars.len())]
                            .iter()
                            .collect();
                        if let Some((sel_start, sel_end)) = selection
                            && sel_end > sel_start
                        {
                            let x0 = boundary_x(&bounds, sel_start).max(base_x);
                            let x1 = boundary_x(&bounds, sel_end).min(base_x + width);
                            if x1 > x0 {
                                let left = r.x as f32 + (x0 - base_x);
                                let right = r.x as f32 + (x1 - base_x);
                                let top = r.y as f32;
                                let height = r.height as f32;
                                if let Some(rect) =
                                    tiny_skia::Rect::from_ltrb(left, top, right, top + height)
                                {
                                    p.fill_rect(
                                        rect,
                                        &paint(alpha(ACCENT, 0.38)),
                                        Transform::identity(),
                                        None,
                                    );
                                }
                            }
                        }
                        self.editor_scroll = base_x;
                        self.text_clipped(
                            &mut p,
                            r,
                            &shown,
                            INK,
                            (size, Weight::NORMAL, Align::Left),
                        );
                        caret_x = (r.x as f32 + (caret_abs - base_x))
                            .clamp(r.x as f32, (r.x + r.width as i32 - 1).max(r.x) as f32);
                    }
                    let caret_x = caret_x.round() as i32;
                    if let Some(cursor) =
                        tiny_skia::Rect::from_xywh(caret_x as f32, y - 9. * s, 1.5 * s, 18. * s)
                    {
                        p.fill_rect(cursor, &paint(INK), Transform::identity(), None);
                    }
                    self.caret = Some(Rect {
                        x: caret_x,
                        y: (y - 9. * s).round() as i32,
                        width: (1.5 * s).round().max(1.) as u32,
                        height: (18. * s).round() as u32,
                    });
                } else {
                    pencil(&mut p, r.x as f32 + r.width as f32 / 2., center);
                }
            }
            let key = match state {
                PillState::Listening if layout.muted && layout.wake.is_none() => {
                    segment(&mut p, (x, y - 6. * s), (x, y + 1. * s), MUTED, 4.);
                    segment(&mut p, (x, y + 4. * s), (x, y + 7. * s), INK, 1.6);
                    segment(
                        &mut p,
                        (x - 6. * s, y - 6. * s),
                        (x + 6. * s, y + 6. * s),
                        COAL,
                        4.,
                    );
                    segment(
                        &mut p,
                        (x - 6. * s, y - 6. * s),
                        (x + 6. * s, y + 6. * s),
                        INK,
                        1.6,
                    );
                    StatusMicMuted
                }
                PillState::Listening if layout.wake.is_some() => {
                    // Armed for a wake word (acoustic gate waiting): the
                    // ordinary listening bars would claim the microphone is
                    // already recording an instruction.
                    stroke(
                        &mut p,
                        &PathBuilder::from_circle(x, y, 5. * s).unwrap(),
                        INK,
                        1.8 * s,
                    );
                    StatusReady
                }
                PillState::Listening | PillState::Paused => {
                    // Shared cross-platform voice-input glyph: three rounded
                    // vertical bars with a tall orange centre; while speech
                    // is arriving the bars bounce in place.
                    voice_bars(&mut p, x, y, s, speaking);
                    if *state == PillState::Paused {
                        StatusPausedShort
                    } else {
                        StatusListening
                    }
                }
                // A voice-committed turn keeps the listening presentation —
                // bouncing bars and the spoken words — never Thinking/Running
                // status labels; once no speech arrives for the speaking
                // window it settles to "Listening".
                PillState::Running if voice => {
                    voice_bars(&mut p, x, y, s, speaking);
                    StatusListening
                }
                PillState::Running => {
                    fill(
                        &mut p,
                        &PathBuilder::from_circle(x, y, 6. * s).unwrap(),
                        ACCENT,
                    );
                    stroke(
                        &mut p,
                        &line_path((x - 2. * s, y), (x + 2. * s, y)).unwrap(),
                        INK,
                        2. * s,
                    );
                    match phase {
                        Some(HudPhase::Thinking) => PhaseThinking,
                        Some(HudPhase::Locating) => PhaseLocating,
                        Some(HudPhase::Moving) => PhaseMoving,
                        Some(HudPhase::Clicking) => PhaseClicking,
                        Some(HudPhase::Dragging) => PhaseDragging,
                        Some(HudPhase::Scrolling) => PhaseScrolling,
                        Some(HudPhase::Typing) => PhaseTyping,
                        Some(HudPhase::Checking) => PhaseChecking,
                        None => StatusRunning,
                    }
                }
                PillState::Ready | PillState::Terminated => {
                    let path = PathBuilder::from_circle(x, y, 5. * s).unwrap();
                    if *state == PillState::Terminated {
                        fill(&mut p, &path, MUTED);
                        StatusStopped
                    } else if layout.muted {
                        // No speech profile: say so instead of a bare "Ready",
                        // which reads as "your voice was ignored".
                        stroke(&mut p, &path, MUTED, 1.8 * s);
                        StatusVoiceOff
                    } else {
                        stroke(&mut p, &path, INK, 1.8 * s);
                        StatusReady
                    }
                }
                PillState::Editing | PillState::Reviewing(_) => StatusEditing,
            };
            // The live transcript wins in every state, so a running or paused
            // turn still shows what the microphone heard; otherwise the paused
            // reason, then the plain status label.
            if *state != PillState::Editing && !layout.muted && !command.is_empty() {
                // The recognised sentence sits at the leading edge of the
                // status area, just after the voice glyph, so the first words
                // of what was heard read naturally from the left; a line too
                // long for the pill drops its tail (ellipsize end).
                self.text(
                    &mut p,
                    layout.status,
                    command,
                    INK,
                    (14. * s, Weight::SEMIBOLD, Align::Left),
                    false,
                );
            } else if *state != PillState::Editing {
                if let (PillState::Paused, Some(reason)) =
                    (state, reason.map(str::trim).filter(|r| !r.is_empty()))
                {
                    let text = format!("{} {} {}", c.text(StatusPausedShort), "·", reason);
                    let line = Rect {
                        height: (20. * s).round() as u32,
                        y: layout.status.y
                            + (layout
                                .status
                                .height
                                .saturating_sub((20. * s).round() as u32)
                                / 2) as i32,
                        ..layout.status
                    };
                    self.text(
                        &mut p,
                        line,
                        &text,
                        AMBER,
                        (14. * s, Weight::SEMIBOLD, Align::Left),
                        false,
                    );
                } else if matches!(state, PillState::Ready | PillState::Listening)
                    && layout.wake.is_some()
                {
                    // Armed for a wake word: the ordinary "Ready" would not
                    // tell the operator which word to say. Kept on one line
                    // with the pill's own truncation.
                    self.text(
                        &mut p,
                        layout.status,
                        layout.wake.as_deref().unwrap_or(""),
                        INK,
                        (14. * s, Weight::SEMIBOLD, Align::Left),
                        false,
                    );
                } else {
                    self.wrapped(
                        &mut p,
                        layout.status,
                        c.text(key),
                        s,
                        Weight::SEMIBOLD,
                        Align::Left,
                    );
                }
            }
        }
        if let Some(b) = layout.voice {
            // Voice-input button: same place as Stop and the same shared
            // three-bar glyph, so leaving the editor is a click on the
            // control the user already has.
            let cx = b.x as f32 + b.width as f32 / 2.;
            let cy = b.y as f32 + b.height as f32 / 2.;
            voice_bars(&mut p, cx, cy, s, None);
        }
        if let Some(mark) = &layout.recording {
            self.recording_mark(&mut p, layout, mark);
        }
        if let Some(b) = layout.toggle {
            // One square trailing button: Pause while active, Play (resume)
            // while paused. Icon only — the glyph swaps inside the same box.
            let paused = *state == PillState::Paused;
            let cy = b.y as f32 + b.height as f32 / 2.;
            let cx = b.x as f32 + b.width as f32 / 2.;
            if paused {
                let mut play = PathBuilder::new();
                play.move_to(cx - 4. * s, cy - 6. * s);
                play.line_to(cx + 6. * s, cy);
                play.line_to(cx - 4. * s, cy + 6. * s);
                play.close();
                if let Some(path) = play.finish() {
                    fill(&mut p, &path, WHITE);
                }
            } else {
                for dx in [-3.5_f32, 3.5] {
                    let bar = Rect {
                        x: (cx + dx * s - 1.6 * s).round() as i32,
                        y: (cy - 5. * s).round() as i32,
                        width: px(3.2).max(2),
                        height: px(10.).max(4),
                    };
                    if let Some(path) = rounded(bar, 1. * s) {
                        fill(&mut p, &path, WHITE);
                    }
                }
            }
        }
        Ok(p)
    }

    fn wrapped(
        &mut self,
        pixels: &mut Pixmap,
        b: Rect,
        text: &str,
        s: f32,
        weight: Weight,
        align: Align,
    ) {
        self.wrapped_colored(pixels, b, text, s, weight, align, INK);
    }

    #[allow(clippy::too_many_arguments)]
    fn wrapped_colored(
        &mut self,
        pixels: &mut Pixmap,
        mut b: Rect,
        text: &str,
        s: f32,
        weight: Weight,
        align: Align,
        color: Color,
    ) {
        let mut buffer = wrap_text(&mut self.fonts, text, Some(b.width), s, weight);
        if align == Align::Center {
            for line in &mut buffer.lines {
                line.set_align(Some(align));
            }
            buffer.shape_until_scroll(&mut self.fonts, false);
        }
        let h = buffer
            .layout_runs()
            .last()
            .map_or(0, |r| (r.line_top + r.line_height).ceil() as u32);
        let inset = b.height.saturating_sub(h) / 2;
        b.y += inset as i32;
        b.height -= inset;
        draw_buffer(
            (&mut self.fonts, &mut self.cache),
            pixels,
            b,
            color,
            &mut buffer,
        );
    }
}

fn alpha(c: Color, opacity: f32) -> Color {
    Color::rgba(c.r(), c.g(), c.b(), (c.a() as f32 * opacity) as u8)
}

struct Marks<'a> {
    pixels: &'a mut Pixmap,
    damage: Vec<Rect>,
    scale: f32,
}

impl Marks<'_> {
    fn mark(&mut self, path: &Path, padding: f32) {
        let b = path.bounds();
        let pad = padding * self.scale + 1.;
        let x = (b.left() - pad).floor().max(0.) as i32;
        let y = (b.top() - pad).floor().max(0.) as i32;
        let right = ((b.right() + pad).ceil() as u32).min(self.pixels.width());
        let bottom = ((b.bottom() + pad).ceil() as u32).min(self.pixels.height());
        if right > x as u32 && bottom > y as u32 {
            self.damage.push(Rect {
                x,
                y,
                width: right - x as u32,
                height: bottom - y as u32,
            });
        }
    }

    fn ring(&mut self, (x, y): (f32, f32), radius: f32, opacity: f32) {
        let s = self.scale;
        if let Some(path) = PathBuilder::from_circle(x, y, radius * s) {
            self.mark(&path, 3.);
            stroke(self.pixels, &path, alpha(COAL, opacity), 3.5 * s);
            stroke(self.pixels, &path, alpha(INK, opacity), 1.5 * s);
        }
    }

    fn target(&mut self, b: Option<Rect>, (x, y): (f32, f32), opacity: f32) {
        let s = self.scale;
        if let Some(rect) = b {
            if let Some(path) = rounded(rect, 8. * s) {
                self.mark(&path, 3.);
                fill(self.pixels, &path, alpha(GLASS_GLOW, opacity * 0.08));
                stroke(
                    self.pixels,
                    &path,
                    alpha(SOFT_SHADOW, opacity * 0.18),
                    2.6 * s,
                );
                stroke(
                    self.pixels,
                    &path,
                    alpha(GLASS_LINE, opacity * 0.85),
                    1.4 * s,
                );
            }
        } else if let Some(path) = PathBuilder::from_circle(x, y, 21.0 * s) {
            self.mark(&path, 4.);
            stroke(
                self.pixels,
                &path,
                alpha(GLASS_GLOW, opacity * 0.22),
                4. * s,
            );
            stroke(
                self.pixels,
                &path,
                alpha(SOFT_SHADOW, opacity * 0.18),
                2.4 * s,
            );
            stroke(
                self.pixels,
                &path,
                alpha(GLASS_LINE, opacity * 0.78),
                1.35 * s,
            );
        }
    }
}

impl Renderer {
    pub(super) fn cues(
        &mut self,
        pixels: &mut Pixmap,
        cues: &native::Cues,
        workspace: Rect,
        layout: &PillLayout,
    ) -> Vec<Rect> {
        let s = layout.scale;
        let point = |(x, y): (i32, i32)| {
            (
                x.saturating_sub(workspace.x) as f32 + 0.5,
                y.saturating_sub(workspace.y) as f32 + 0.5,
            )
        };
        let mut marks = Marks {
            pixels,
            damage: vec![],
            scale: s,
        };
        // #7DD3FC. Taper by sample order even for a single burst of equal timestamps.
        for (i, pair) in cues.trail.windows(2).enumerate() {
            let (x, y) = point(pair[0].0);
            let (u, v) = point(pair[1].0);
            let weight = (i + 1) as f32 / (cues.trail.len() - 1) as f32;
            let mut line = PathBuilder::new();
            line.move_to(x, y);
            line.line_to(u, v);
            if let Some(path) = line.finish() {
                marks.mark(&path, 3.);
                stroke(
                    marks.pixels,
                    &path,
                    alpha(GLASS_GLOW, (0.2 + 0.6 * weight) * pair[0].1),
                    (1. + 4. * weight) * s,
                );
            }
        }
        if let Some(&(p, opacity)) = cues.trail.last() {
            let (x, y) = point(p);
            if let Some(dot) = PathBuilder::from_circle(x, y, 3. * s) {
                marks.mark(&dot, 1.);
                fill(marks.pixels, &dot, alpha(GLASS_GLOW, opacity));
            }
        }
        for &(from, to) in &cues.paths {
            let s = self.scale_at(to, s);
            marks.scale = s;
            if let Some(path) = arrow(point(from), point(to), s) {
                marks.mark(&path, 3.);
                stroke(marks.pixels, &path, alpha(COAL, 0.9), 4.5 * s);
                stroke(marks.pixels, &path, alpha(GLASS_GLOW, 0.9), 2.5 * s);
            }
        }
        if let Some((p, t)) = cues.landing {
            let s = self.scale_at(p, s);
            marks.scale = s;
            let (x, y) = point(p);
            if let Some(ring) = PathBuilder::from_circle(x, y, (8. + 24. * t) * s) {
                marks.mark(&ring, 2.);
                stroke(marks.pixels, &ring, alpha(GLASS_GLOW, 1. - t), 2. * s);
            }
        }
        let mut occupied = Vec::new();
        for &(p, index) in &cues.badges {
            marks.scale = self.scale_at(p, s);
            marks.ring(point(p), 12., 1.);
            self.marker(
                &mut marks,
                workspace,
                p,
                &index.to_string(),
                GLASS_GLOW,
                &mut occupied,
            );
        }
        marks.scale = s;
        if let Some((target, opacity)) = cues.target {
            let b = target.bounds.map(|r| Rect {
                x: r.x.saturating_sub(workspace.x),
                y: r.y.saturating_sub(workspace.y),
                ..r
            });
            marks.target(b, point(target.point), opacity);
        }
        if let Some((from, to)) = cues.drag {
            let (x, y) = point(from);
            let (u, v) = point(to);
            let mut path = PathBuilder::new();
            path.move_to(x, y);
            path.line_to(u, v);
            if let Some(path) = path.finish() {
                marks.mark(&path, 2.);
                stroke(marks.pixels, &path, alpha(SOFT_SHADOW, 0.22), 2.4 * s);
                stroke(marks.pixels, &path, alpha(GLASS_GLOW, 0.85), 1.5 * s);
            }
            marks.ring((u, v), 8., 1.);
        }
        if let Some((p, t)) = cues.ripple {
            marks.ring(point(p), 28. - 20. * (1. - t).powi(3), 1. - t);
        }
        if let Some(text) = &cues.shortcut {
            let mut badge = layout.badge(&mut self.fonts, text);
            badge.x -= workspace.x;
            badge.y -= workspace.y;
            if let Some(path) = rounded(badge, 10. * s) {
                marks.mark(&path, 2.);
                fill(marks.pixels, &path, DARK);
                stroke(marks.pixels, &path, RIM, 1.5 * s);
                self.wrapped(
                    marks.pixels,
                    inset(badge, (10. * s).round() as u32, 0),
                    text,
                    s,
                    Weight::NORMAL,
                    Align::Center,
                );
            }
        }
        if !cues.paths.is_empty() {
            self.clip_outputs(marks.pixels, workspace, &marks.damage);
        }
        marks.damage
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::{AgentPermissionRequest, JobRef};

    fn cards(summary: &str) -> [(PillState, HudPresentation); 2] {
        let prompt = ReviewPrompt {
            review_id: 1,
            presentation_id: 12,
            details: ReviewDetails::from_summary(summary),
            deadline: Instant::now() + std::time::Duration::from_secs(30),
        };
        [
            (
                PillState::Reviewing(prompt.clone()),
                HudPresentation::Trusted(TrustedPresentation::DesktopReview {
                    prompt,
                    preview: None,
                }),
            ),
            (
                PillState::Running,
                HudPresentation::Trusted(TrustedPresentation::AgentPermission {
                    presentation_id: 13,
                    uplink_name: "codex".into(),
                    request: AgentPermissionRequest {
                        job_ref: JobRef(uuid::Uuid::nil()),
                        request_id: "request".into(),
                        title: summary.into(),
                        allow_once: Some("once".into()),
                        reject_once: None,
                    },
                }),
            ),
        ]
    }

    #[test]
    fn typeset_formula_returns_ink_for_latex_and_none_for_garbage() {
        let bitmap = typeset_formula(r"\frac{-b \pm \sqrt{b^2-4ac}}{2a}", 22., INK)
            .expect("a standard quadratic formula typesets");
        assert!(bitmap.width() > 20 && bitmap.height() > 10);
        assert!(
            bitmap.pixels().iter().any(|p| p.alpha() > 0),
            "the formula bitmap must carry ink"
        );
        assert!(
            typeset_formula(r"\definitelynotacommand{", 22., INK).is_none(),
            "a broken formula is skipped instead of panicking"
        );
    }

    #[test]
    fn annotations_draw_a_formula_and_multiline_labels_without_failing() {
        let mut renderer = Renderer::new();
        let host = Rect {
            x: 0,
            y: 0,
            width: 900,
            height: 600,
        };
        let at = |x: f64, y: f64| NormPoint { x, y };
        let scene = Scene {
            revision: 1,
            bounds: host,
            shapes: vec![
                OverlayShape::Label {
                    at: at(0.05, 0.05),
                    text: "line one\nline two".into(),
                    color: None,
                },
                OverlayShape::Formula {
                    at: at(0.4, 0.3),
                    latex: r"x = \frac{1}{2}".into(),
                    size_px: Some(28.0),
                    color: Some(ShapeColor::Cyan),
                },
                // A broken formula is skipped, the rest of the scene still draws.
                OverlayShape::Formula {
                    at: at(0.4, 0.6),
                    latex: r"\frac{".into(),
                    size_px: None,
                    color: None,
                },
            ],
            pill: PillState::Ready,
        };
        let canvas = renderer
            .annotations(&scene, host, &HudPresentation::None, 1.)
            .unwrap();
        // Something drew near the formula's anchor (the dark card + cyan glyphs).
        let ink = (340..560)
            .flat_map(|x| (170..300).map(move |y| (x, y)))
            .filter_map(|(x, y)| canvas.pixel(x, y))
            .filter(|p| p.alpha() > 0)
            .count();
        assert!(
            ink > 200,
            "expected the formula card to be painted, got {ink}"
        );
        let cyan = (340..560)
            .flat_map(|x| (170..300).map(move |y| (x, y)))
            .filter_map(|(x, y)| canvas.pixel(x, y))
            .any(|p| p.blue() > 150 && p.green() > 120 && p.red() < 120);
        assert!(cyan, "expected cyan formula ink");
        // The multiline label is taller than a single line's 32 px box.
        let (_, single) = label_size(&mut renderer.fonts, "one line", 1., host, false);
        let (_, double) = label_size(&mut renderer.fonts, "line one\nline two", 1., host, false);
        assert!(
            double > single,
            "two lines {double} must exceed one line {single}"
        );
    }

    #[test]
    fn speech_preview_keeps_pause_and_starts_the_spoken_text_at_the_leading_edge() {
        let mut renderer = Renderer::new();
        for (width, scale) in [(1200, 1.), (1200, 1.5), (320, 1.), (220, 1.)] {
            let host = Rect {
                x: -800,
                y: 22,
                width,
                height: 600,
            };
            let scene = Scene {
                revision: 0,
                bounds: host,
                shapes: vec![],
                pill: PillState::Listening,
            };
            let mut layout = PillLayout::live_with_fonts(
                &scene,
                host,
                HudOptions {
                    scale: Some(scale),
                    ..Default::default()
                },
                &HudPresentation::None,
                None,
                &mut renderer.fonts,
            );
            let rest = layout.clone();
            let anchor = rest.bounds.x + rest.toggle.unwrap().x;
            let mut previous = rest.bounds.width;
            for t in [0.25, 0.5, 0.75, 1.] {
                layout.speech_width(t);
                let b = layout.bounds;
                assert_eq!((b.y, b.height), (rest.bounds.y, rest.bounds.height));
                if width >= 320 {
                    assert_eq!(b.height, (44. * scale).round() as u32);
                }
                assert!(b.x >= host.x && b.width >= previous);
                assert_eq!(b.x + layout.toggle.unwrap().x, anchor);
                assert_eq!(
                    b.y + layout.toggle.unwrap().y,
                    rest.bounds.y + rest.toggle.unwrap().y
                );
                previous = b.width;
            }
            assert_eq!(
                previous,
                ((448. * scale) as u32).min((width + rest.bounds.width) / 2)
            );
            if width == 1200 && scale == 1. {
                let mut paint =
                    |text: &str| renderer.pill(&scene.pill, &layout, text, None).unwrap();
                let short = paint("last");
                let mic = short.pixel(21, 22).unwrap();
                assert_eq!(
                    [mic.red(), mic.green(), mic.blue()],
                    [255, 149, 0],
                    "centre bar of the voice glyph is orange"
                );
                let text = layout.status;
                let right = (text.x as u32) + text.width;
                let has_ink = |x| (3..41).any(|y| short.pixel(x, y).unwrap().red() > 140);
                // The recognised sentence starts at the leading edge of the
                // status area (right after the voice glyph) and leaves the
                // trailing side empty when it is short.
                let start = text.x as u32;
                assert!((start + 1..start + 48).any(has_ink));
                assert!(!(start + 96..right).any(has_ink));
                let long = "speech ".repeat(40);
                let a = paint(&format!("A {long}today"));
                let b = paint(&format!("B {long}today"));
                let c = paint(&format!("A {long}later"));
                // Overflow is cut at the tail, so the leading words decide
                // what is shown and a later tail difference is not visible.
                assert!(a.data() != b.data());
                assert!(a.data() == c.data());
            }
            layout.speech_width(0.);
            assert_eq!(layout.bounds, rest.bounds);
            assert_eq!(layout.status, rest.status);
            assert_eq!(layout.editor, rest.editor);
            assert_eq!(layout.toggle, rest.toggle);
        }
    }

    #[test]
    fn hud_sans_shapes_russian_letters_at_body_and_control_weights() {
        let mut fonts = font_system();
        for weight in [Weight::NORMAL, Weight::MEDIUM, Weight::SEMIBOLD] {
            let text = "ЁёЙйЩщЪъЫы";
            let buffer = wrap_text(&mut fonts, text, None, 1., weight);
            let glyphs = buffer.layout_runs().flat_map(|run| run.glyphs);
            assert_eq!(
                glyphs.filter(|g| g.glyph_id != 0).count(),
                text.chars().count()
            );
        }
    }

    #[test]
    fn trusted_cards_start_with_text_inside_a_perimeter_halo() {
        let mut renderer = Renderer::new();
        let host = Rect {
            x: -800,
            y: 40,
            width: 800,
            height: 600,
        };
        for (pill, presentation) in cards("Send report") {
            let scene = Scene {
                revision: 1,
                bounds: host,
                shapes: vec![],
                pill,
            };
            let frame = renderer
                .render(&scene, host, host, &presentation, 0)
                .unwrap();
            let color = |x, y| frame.pill.pixel(x, y).unwrap();
            let vermilion = |x, y| {
                let c = color(x, y);
                (c.red(), c.green(), c.blue()) == (217, 78, 40)
            };
            assert!((0..12).any(|x| vermilion(x, 38)));
            let (w, h) = (frame.pill.width(), frame.pill.height());
            assert!((w - 8..w).any(|x| vermilion(x, 38)));
            assert!((h - 8..h).any(|y| vermilion(40, y)));
            assert!((14..46).any(|y| (18..60).any(|x| color(x, y).green() > 190)));
            assert_eq!(frame.layout.status.x, 18);
        }
    }

    #[test]
    fn localized_card_controls_fit_and_pause_stays_put() {
        use crate::{desktop::InputSource, i18n::Locale};
        let mut renderer = Renderer::new();
        for scale in [1., 1.5, 2.] {
            for logical_width in [280, 640, 800] {
                let host = Rect {
                    x: -2048,
                    y: 10,
                    width: (logical_width as f32 * scale) as u32,
                    height: 1080,
                };

                for locale in Locale::ALL {
                    for (pill, presentation) in
                        cards("Enviar informe | 送信前に内容を確認してください")
                    {
                        let scene = Scene {
                            revision: 1,
                            bounds: host,
                            shapes: vec![],
                            pill,
                        };
                        let layout = PillLayout::live_with_fonts(
                            &scene,
                            host,
                            HudOptions {
                                locale,
                                scale: Some(scale),
                                ..Default::default()
                            },
                            &presentation,
                            None,
                            &mut renderer.fonts,
                        );
                        let card = layout.card.as_ref().unwrap();

                        let toggle = layout.toggle.unwrap();
                        assert_eq!(
                            toggle.x as u32 + toggle.width + (18. * scale).round() as u32,
                            layout.bounds.width
                        );
                        let buttons = [
                            (layout.confirm.unwrap(), Some(card.accept)),
                            (layout.cancel.unwrap(), Some(card.decline)),
                            (toggle, None),
                        ];
                        for (r, label) in buttons {
                            assert!(r.x >= 0 && r.x as u32 + r.width <= layout.bounds.width);
                            assert!(r.y >= 0 && r.y as u32 + r.height <= layout.bounds.height);
                            if let Some(label) = label {
                                let mut sample =
                                    Buffer::new_empty(Metrics::new(14. * scale, 36. * scale));
                                sample.set_text(
                                    label,
                                    &Attrs::new().weight(Weight::BOLD),
                                    Shaping::Advanced,
                                    None,
                                );
                                sample.shape_until_scroll(&mut renderer.fonts, false);
                                assert!(
                                    sample.layout_runs().all(|run| run.line_w <= r.width as f32),
                                    "{label:?} {r:?}"
                                );
                            }
                            for b in [
                                Some(layout.status),
                                card.timer,
                                Some(card.summary),
                                layout.confirm,
                                layout.cancel,
                                layout.toggle,
                            ]
                            .into_iter()
                            .flatten()
                            .filter(|b| *b != r)
                            {
                                assert!(
                                    r.x + r.width as i32 <= b.x
                                        || b.x + b.width as i32 <= r.x
                                        || r.y + r.height as i32 <= b.y
                                        || b.y + b.height as i32 <= r.y,
                                    "{locale:?} {r:?} overlaps {b:?}"
                                );
                            }
                        }
                        assert_eq!(
                            layout.hit_test(
                                &scene.pill,
                                toggle.x + 5,
                                toggle.y + 5,
                                Instant::now(),
                                InputSource::Physical
                            ),
                            Some(OverlayEvent::PauseClicked)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn narrow_cards_display_the_end_of_a_wrapped_summary() {
        let mut renderer = Renderer::new();
        let host = Rect {
            x: -280,
            y: 50,
            width: 280,
            height: 600,
        };
        let a = cards("Enviar el informe del proyecto al equipo de revisión A");
        let b = cards("Enviar el informe del proyecto al equipo de revisión B");
        for (first, second) in a.into_iter().zip(b) {
            let mut paint = |(pill, presentation)| {
                let scene = Scene {
                    revision: 1,
                    bounds: host,
                    shapes: vec![],
                    pill,
                };
                let layout = PillLayout::live_with_fonts(
                    &scene,
                    host,
                    HudOptions {
                        locale: crate::i18n::Locale::Es,
                        ..Default::default()
                    },
                    &presentation,
                    None,
                    &mut renderer.fonts,
                );
                renderer.pill(&scene.pill, &layout, "", None).unwrap()
            };
            assert!(paint(first).data() != paint(second).data());
        }
    }

    #[test]
    fn ready_without_speech_says_voice_off_instead_of_ready() {
        let mut renderer = Renderer::new();
        let host = Rect {
            x: 0,
            y: 0,
            width: 900,
            height: 160,
        };
        let scene = Scene {
            revision: 1,
            bounds: host,
            shapes: vec![],
            pill: PillState::Ready,
        };
        let render = |renderer: &mut Renderer, muted: bool| {
            let mut options = HudOptions::default();
            options.scale = Some(2.);
            let mut layout = PillLayout::live_with_fonts(
                &scene,
                host,
                options,
                &HudPresentation::None,
                None,
                &mut renderer.fonts,
            );
            // The native HUD copies the mic setting onto the layout after layout.
            layout.muted = muted;
            renderer
                .pill_with_reason(&scene.pill, &layout, "", None, None, None, false, 0, None)
                .unwrap()
        };
        // A muted pill reports the missing speech profile; an enabled one keeps Ready.
        let off = render(&mut renderer, true);
        let on = render(&mut renderer, false);
        assert_ne!(off.data(), on.data());
        assert_eq!(
            I18nCatalog::new(crate::i18n::Locale::En).text(MsgKey::StatusVoiceOff),
            "Voice off"
        );
    }

    #[test]
    fn paused_reason_is_painted_and_clears_with_the_state() {
        let mut renderer = Renderer::new();
        let host = Rect {
            x: 0,
            y: 0,
            width: 640,
            height: 480,
        };
        let mut scene = Scene {
            revision: 1,
            bounds: host,
            shapes: vec![],
            pill: PillState::Paused,
        };
        let plain = PillLayout::live_with_fonts(
            &scene,
            host,
            HudOptions::default(),
            &HudPresentation::None,
            None,
            &mut renderer.fonts,
        );
        let plain_pixels = renderer
            .pill_with_reason(&scene.pill, &plain, "", None, None, None, false, 0, None)
            .unwrap();
        let reason = "Model transport failed: HTTP request failed (timed out)";
        let detailed = PillLayout::live_with_fonts(
            &scene,
            host,
            HudOptions::default(),
            &HudPresentation::None,
            Some(reason),
            &mut renderer.fonts,
        );
        let detailed_pixels = renderer
            .pill_with_reason(
                &scene.pill,
                &detailed,
                "",
                None,
                Some(reason),
                None,
                false,
                0,
                None,
            )
            .unwrap();
        assert_ne!(plain_pixels.data(), detailed_pixels.data());
        assert_eq!(
            (detailed_pixels.width(), detailed_pixels.height()),
            (detailed.bounds.width, detailed.bounds.height)
        );
        scene.pill = PillState::Running;
        let running = PillLayout::live_with_fonts(
            &scene,
            host,
            HudOptions::default(),
            &HudPresentation::None,
            None,
            &mut renderer.fonts,
        );
        let running_pixels = renderer
            .pill_with_reason(&scene.pill, &running, "", None, None, None, false, 0, None)
            .unwrap();
        assert_eq!(running.reason, None);
        assert_eq!(running_pixels.width(), running.bounds.width);
        let _ = plain;
    }

    #[test]
    fn visible_editor_window_keeps_the_last_character_inside_the_field() {
        // Boundaries for 6 glyphs, 10 px each, then a wider tail.
        let bounds = vec![
            (0, 0.),
            (1, 10.),
            (2, 20.),
            (3, 30.),
            (4, 40.),
            (5, 50.),
            (6, 60.),
        ];
        // Offset 0: everything fits.
        assert_eq!(visible_editor_window(&bounds, 0., 60.), (0., 0, 6));
        // Offset 25: first boundary at or after 25 is 30 (glyph 3), so the
        // window starts at 30 and the tail (30..60) still fits exactly.
        let (base, first, end) = visible_editor_window(&bounds, 25., 30.);
        assert_eq!((base, first, end), (30., 3, 6));
        // Flooring to 20 would have produced a 30px window that ends at 50 and
        // dropped character 6 (60): the original bug. Ceiling avoids it.
        assert!(60. - base <= 30. + 0.01);
    }

    #[test]
    fn editor_selection_draws_over_the_text_without_moving_the_caret() {
        let mut renderer = Renderer::new();
        let host = Rect {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        };
        let scene = Scene {
            revision: 1,
            bounds: host,
            shapes: vec![],
            pill: PillState::Editing,
        };
        let layout = PillLayout::live_with_fonts(
            &scene,
            host,
            HudOptions::default(),
            &HudPresentation::None,
            None,
            &mut renderer.fonts,
        );
        let editor = layout.editor.unwrap();
        let plain = renderer
            .pill_with_reason(
                &PillState::Editing,
                &layout,
                "hello",
                None,
                None,
                None,
                false,
                5,
                None,
            )
            .unwrap();
        let selected = renderer
            .pill_with_reason(
                &PillState::Editing,
                &layout,
                "hello",
                None,
                None,
                None,
                false,
                5,
                Some((0, 5)),
            )
            .unwrap();
        assert_ne!(
            plain.data(),
            selected.data(),
            "selection paints a highlight"
        );
        // The caret stays at the end of the draft in both frames.
        let caret = renderer.caret.unwrap();
        assert!(caret.x >= editor.x && caret.x <= editor.x + editor.width as i32);
    }

    #[test]
    fn editor_caret_follows_the_draft_and_stays_inside_the_editor() {
        let mut renderer = Renderer::new();
        let host = Rect {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        };
        let scene = Scene {
            revision: 1,
            bounds: host,
            shapes: vec![],
            pill: PillState::Editing,
        };
        let layout = PillLayout::live_with_fonts(
            &scene,
            host,
            HudOptions::default(),
            &HudPresentation::None,
            None,
            &mut renderer.fonts,
        );
        let editor = layout.editor.unwrap();
        renderer
            .pill(&PillState::Editing, &layout, "", None)
            .unwrap();
        let empty = renderer.caret.unwrap();
        assert_eq!(empty.x, editor.x);
        renderer
            .pill(&PillState::Editing, &layout, "你好", None)
            .unwrap();
        let typed = renderer.caret.unwrap();
        assert!(typed.x > empty.x);
        assert!(typed.x <= editor.x + editor.width as i32);
        assert!(typed.y >= editor.y);
        assert!(typed.y + typed.height as i32 <= editor.y + editor.height as i32);
    }

    #[test]
    fn voice_running_keeps_the_listening_waveform_and_bounces_with_speech() {
        let mut renderer = Renderer::new();
        let host = Rect {
            x: 0,
            y: 0,
            width: 900,
            height: 200,
        };
        let layout_of = |renderer: &mut Renderer, pill: PillState| {
            let scene = Scene {
                revision: 1,
                bounds: host,
                shapes: vec![],
                pill,
            };
            PillLayout::live_with_fonts(
                &scene,
                host,
                HudOptions::default(),
                &HudPresentation::None,
                None,
                &mut renderer.fonts,
            )
        };
        let listing = layout_of(&mut renderer, PillState::Listening);
        let running = layout_of(&mut renderer, PillState::Running);
        let mut shooting = |speaking, voice| {
            renderer
                .pill_with_reason(
                    &PillState::Running,
                    &running,
                    "open inbox",
                    None,
                    None,
                    speaking,
                    voice,
                    0,
                    None,
                )
                .unwrap()
        };
        let still = shooting(None, true);
        let bouncing = shooting(Some(0.19), true);
        let later = shooting(Some(0.38), true);
        assert!(
            bouncing.data() != later.data(),
            "bars should move while speaking"
        );
        let typed = shooting(None, false);
        let listen = renderer
            .pill_with_reason(
                &PillState::Listening,
                &listing,
                "open inbox",
                None,
                None,
                Some(0.19),
                false,
                0,
                None,
            )
            .unwrap();
        // A voice running turn draws the three bars (never the filled vermilion
        // status disc), while a typed/model turn keeps its own status look.
        let rgb = |p: &Pixmap, x, y| {
            let c = p.pixel(x, y).unwrap();
            [c.red(), c.green(), c.blue()]
        };
        let cy = bouncing.height() / 2;
        // The three-bar voice glyph: tall orange centre between two shorter
        // ink bars, with no filled status disc while speaking/voice-turned.
        for p in [&still, &bouncing, &later, &listen] {
            assert_eq!(rgb(p, 21, cy), [255, 149, 0], "center bar is orange");
            assert_eq!(rgb(p, 16, cy), [244, 241, 234], "left bar is ink");
            assert_eq!(rgb(p, 26, cy), [244, 241, 234], "right bar is ink");
            assert_ne!(
                rgb(p, 24, cy - 4),
                [217, 78, 40],
                "no status disc while speaking/voice-turned"
            );
        }
        assert_eq!(
            rgb(&typed, 24, cy - 4),
            [217, 78, 40],
            "typed/model turns keep the status disc"
        );
    }

    #[test]
    fn paused_leading_icon_matches_the_listening_waveform() {
        let mut renderer = Renderer::new();
        let host = Rect {
            x: 0,
            y: 0,
            width: 640,
            height: 480,
        };
        let render = |renderer: &mut Renderer, pill: PillState| {
            let scene = Scene {
                revision: 1,
                bounds: host,
                shapes: vec![],
                pill: pill.clone(),
            };
            let layout = PillLayout::live_with_fonts(
                &scene,
                host,
                HudOptions::default(),
                &HudPresentation::None,
                None,
                &mut renderer.fonts,
            );
            (renderer.pill(&pill, &layout, "", None).unwrap(), layout.orb)
        };
        let (paused, orb) = render(&mut renderer, PillState::Paused);
        let (listening, _) = render(&mut renderer, PillState::Listening);
        // Only the waveform columns: the status label starts at px(36) and
        // differs between the two states.
        let region = |p: &Pixmap| {
            (orb.y as u32..orb.y as u32 + orb.height)
                .flat_map(|y| (orb.x as u32..orb.x as u32 + 28).map(move |x| (x, y)))
                .map(|(x, y)| {
                    let c = p.pixel(x, y).unwrap();
                    [c.red(), c.green(), c.blue(), c.alpha()]
                })
                .collect::<Vec<_>>()
        };
        let (a, b) = (region(&paused), region(&listening));
        assert_eq!(a, b, "paused leading icon differs from listening waveform");
        // The shared icon is three vertical bars: ink sides and an orange centre.
        assert!(a.iter().any(|c| c[..3] == [244, 241, 234]));
        assert!(a.iter().any(|c| c[..3] == [255, 149, 0]));
    }
}
