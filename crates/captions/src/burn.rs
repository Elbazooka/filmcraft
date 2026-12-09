//! Caption layout and burn-in.
//!
//! [`overlay`] lays out the caption showing on a track at a time with the track's
//! [`CaptionStyle`] (font style, size relative to a 1080-line frame, colour, background box, outline,
//! alignment, anchor and margin; WebVTT `line:N%` and `align:` cue settings override the style)
//! and rasterises it into a small premultiplied linear-light RGBA [`Overlay`] positioned in the
//! frame. Renderers composite overlays over the finished picture.

use filmcraft_color::srgb_to_linear;
use filmcraft_project::{
    Caption, CaptionAlign, CaptionAnchor, CaptionSafeZone, CaptionStyle, CaptionTrack, KineticMode, Sequence,
};
use filmcraft_time::Tick;

use filmcraft_text::{ParagraphStyle, TextStyle, layout, render};

/// Caption overlays are transient render resources, not source images. Keep one cue from
/// materialising an unbounded mask or RGBA buffer.
const MAX_OVERLAY_PIXELS: usize = 16 << 20;
const MAX_CAPTION_SIZE_1080: f32 = 256.0;
const MAX_OUTLINE_RADIUS: f32 = 64.0;

/// A rendered caption: premultiplied linear-light RGBA f32 pixels at `(x, y)` in the frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Overlay {
    pub x: i32,
    pub y: i32,
    pub w: usize,
    pub h: usize,
    pub px: Vec<f32>,
}

impl Overlay {
    /// Composite over a premultiplied RGBA f32 canvas of `cw`×`ch` pixels.
    pub fn composite_onto(&self, canvas: &mut [f32], cw: usize, ch: usize) {
        for y in 0..self.h {
            let cy = self.y + y as i32;
            if cy < 0 || cy >= ch as i32 {
                continue;
            }
            for x in 0..self.w {
                let cx = self.x + x as i32;
                if cx < 0 || cx >= cw as i32 {
                    continue;
                }
                let s = &self.px[(y * self.w + x) * 4..(y * self.w + x) * 4 + 4];
                if s[3] <= 0.0 {
                    continue;
                }
                let i = (cy as usize * cw + cx as usize) * 4;
                let k = 1.0 - s[3];
                for c in 0..4 {
                    canvas[i + c] = s[c] + canvas[i + c] * k;
                }
            }
        }
    }
}

/// The caption face: the track's font family (Inter when empty or not installed) in the track's
/// font style (SemiBold when empty) at `px`.
fn caption_style(font: &str, font_style: &str, px: f32) -> TextStyle {
    let family = if font.trim().is_empty() { filmcraft_text::fonts::DEFAULT_FAMILY } else { font.trim() };
    let style = if font_style.trim().is_empty() { "SemiBold" } else { font_style.trim() };
    TextStyle { family: family.into(), style: style.into(), size: px, ..Default::default() }
}

fn lin(c: [u8; 4]) -> [f32; 4] {
    let a = c[3] as f32 / 255.0;
    [srgb_to_linear(c[0] as f32 / 255.0) * a, srgb_to_linear(c[1] as f32 / 255.0) * a, srgb_to_linear(c[2] as f32 / 255.0) * a, a]
}

/// Word-wrap one line to `max_w` pixels.
fn wrap(line: &str, ts: &TextStyle, max_w: f32) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for word in line.split(' ') {
        let cand = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
        if !cur.is_empty() && filmcraft_text::measure(&cand, ts) > max_w {
            out.push(std::mem::take(&mut cur));
            cur = word.to_string();
        } else {
            cur = cand;
        }
    }
    out.push(cur);
    out
}

/// Placement overrides from WebVTT cue settings.
fn vtt_overrides(settings: &str) -> (Option<f32>, Option<CaptionAlign>) {
    let mut line = None;
    let mut align = None;
    for kv in settings.split_whitespace() {
        let Some((k, v)) = kv.split_once(':') else { continue };
        match k {
            "line" => {
                let v = v.split(',').next().unwrap_or("");
                if let Some(p) = v.strip_suffix('%').and_then(|p| p.parse::<f32>().ok()) {
                    line = Some((p / 100.0).clamp(0.0, 1.0));
                }
            }
            "align" => {
                align = match v {
                    "start" | "left" => Some(CaptionAlign::Left),
                    "end" | "right" => Some(CaptionAlign::Right),
                    "center" | "middle" => Some(CaptionAlign::Center),
                    _ => None,
                }
            }
            _ => {}
        }
    }
    (line, align)
}

/// The frame area kinetic captions keep inside for a safe zone: `(left, right,
/// top_limit, bottom_limit)` in pixels. Shorts/Reels/TikTok overlay the bottom
/// description block and the right action rail, so the caption band sits above the
/// lower quarter and clear of the right edge.
pub fn safe_zone_area(zone: CaptionSafeZone, w: usize, h: usize) -> (f32, f32, f32, f32) {
    match zone {
        CaptionSafeZone::None => (0.0, w as f32, 0.0, h as f32),
        CaptionSafeZone::Shorts => (w as f32 * 0.03, w as f32 * 0.87, h as f32 * 0.10, h as f32 * 0.76),
    }
}

/// Lay out and rasterise one caption for a `w`×`h` frame (static: no word timing).
pub fn render_caption(c: &Caption, style: &CaptionStyle, w: usize, h: usize) -> Option<Overlay> {
    render_caption_at(c, style, w, h, None)
}

/// [`render_caption`] at timeline time `t`: when the style's kinetic mode is on and the
/// caption carries valid word timings, the word being spoken is highlighted / revealed /
/// popped over the fully shaped line. Anything else renders exactly as static.
pub fn render_caption_at(c: &Caption, style: &CaptionStyle, w: usize, h: usize, t: Option<Tick>) -> Option<Overlay> {
    if let Some(t) = t
        && style.kinetic.is_on()
        && !c.words.is_empty()
        && c.words_valid()
        && filmcraft_project::plain_text(&c.text) == c.text
    {
        return render_kinetic(c, style, w, h, t - c.start);
    }
    render_static(c, style, w, h)
}

fn render_static(c: &Caption, style: &CaptionStyle, w: usize, h: usize) -> Option<Overlay> {
    if w == 0 || h == 0 {
        return None;
    }
    let scale = h as f32 / 1080.0;
    let px = (style.size.clamp(4.0, MAX_CAPTION_SIZE_1080) * scale).clamp(4.0, h as f32);
    let max_w = w as f32 * 0.9;
    let ts = caption_style(&style.font, &style.font_style, px);
    let mut lines: Vec<String> = Vec::new();
    // (speaker names are metadata; like Premiere, they are not burned in)
    for l in c.plain_lines() {
        lines.extend(wrap(l.trim(), &ts, max_w));
    }
    lines.retain(|l| !l.is_empty());
    if lines.is_empty() {
        return None;
    }
    let vm = filmcraft_text::fonts::face(filmcraft_text::resolve(&ts.family, &ts.style).face).metrics(px);
    let (asc, desc) = (vm.ascent, vm.descent);
    let lh = px * style.line_spacing.clamp(0.8, 4.0);
    let pad_x = (px * 0.3).round();
    let block_h = lh * lines.len() as f32;
    let (line_override, align_override) = vtt_overrides(&c.settings);
    let align = align_override.unwrap_or(style.align);
    let margin = style.margin.clamp(0.0, 0.45) * h as f32;
    let top = match (line_override, style.anchor) {
        (Some(f), _) => (f * h as f32).min(h as f32 - block_h),
        (None, CaptionAnchor::Top) => margin,
        (None, CaptionAnchor::Middle) => (h as f32 - block_h) / 2.0,
        (None, CaptionAnchor::Bottom) => h as f32 - margin - block_h,
    }
    .max(0.0)
    .round();
    let side = w as f32 * 0.05;
    let widths: Vec<f32> = lines.iter().map(|l| filmcraft_text::measure(l, &ts)).collect();
    let xs: Vec<f32> = widths
        .iter()
        .map(|&lw| match align {
            CaptionAlign::Left => side + pad_x,
            CaptionAlign::Right => w as f32 - side - pad_x - lw,
            CaptionAlign::Center => (w as f32 - lw) / 2.0,
        })
        .collect();
    let outline = (style.outline * scale).clamp(0.0, MAX_OUTLINE_RADIUS);
    let grow = outline.ceil() + 1.0;
    let bx0 = xs.iter().zip(&widths).map(|(x, _)| x - pad_x - grow).fold(f32::MAX, f32::min).floor();
    let bx1 = xs.iter().zip(&widths).map(|(x, lw)| x + lw + pad_x + grow).fold(f32::MIN, f32::max).ceil();
    let by0 = (top - grow).floor();
    let by1 = (top + block_h + grow).ceil();
    // Text can be wider than the frame (an unbroken imported WebVTT word, for example). Raster
    // only the visible intersection; `draw` receives the original coordinates and clips into it.
    let (left, top) = (bx0.clamp(0.0, w as f32), by0.clamp(0.0, h as f32));
    let (right, bottom) = (bx1.clamp(0.0, w as f32), by1.clamp(0.0, h as f32));
    if right <= left || bottom <= top {
        return None;
    }
    let (ox, oy) = (left as i32, top as i32);
    let (ow, oh) = ((right - left) as usize, (bottom - top) as usize);
    if ow.checked_mul(oh).is_none_or(|pixels| pixels > MAX_OVERLAY_PIXELS) {
        return None;
    }
    let mut cover = vec![0.0f32; ow * oh];
    let mut bg = vec![0.0f32; ow * oh];
    for (i, line) in lines.iter().enumerate() {
        let lt = top + lh * i as f32;
        if style.background && style.background_color[3] > 0 {
            let (x0, x1) = (xs[i] - pad_x, xs[i] + widths[i] + pad_x);
            let (y0, y1) = (lt, lt + lh);
            for y in (y0.floor() as i32).max(oy)..(y1.ceil() as i32).min(oy + oh as i32) {
                let fy = ((y as f32 + 1.0).min(y1) - (y as f32).max(y0)).clamp(0.0, 1.0);
                for x in (x0.floor() as i32).max(ox)..(x1.ceil() as i32).min(ox + ow as i32) {
                    let fx = ((x as f32 + 1.0).min(x1) - (x as f32).max(x0)).clamp(0.0, 1.0);
                    let j = (y - oy) as usize * ow + (x - ox) as usize;
                    bg[j] = (bg[j] + fx * fy).min(1.0);
                }
            }
        }
        let baseline = lt + (lh - (asc + desc)) / 2.0 + asc;
        let l = layout(line, &ts, &ParagraphStyle::default());
        let mut m = filmcraft_text::Mask { w: ow, h: oh, a: std::mem::take(&mut cover) };
        render::draw(&l, &render::at(xs[i], baseline.round()), &mut m, (ox, oy));
        cover = m.a;
    }
    let stroke = if outline > 0.0 { dilate(&cover, ow, oh, outline) } else { Vec::new() };
    let (tc, bc, oc) = (lin(style.color), lin(style.background_color), lin(style.outline_color));
    let mut out = vec![0.0f32; ow * oh * 4];
    for j in 0..ow * oh {
        let mut p = [0.0f32; 4];
        let over = |p: &mut [f32; 4], c: [f32; 4], a: f32| {
            if a > 0.0 {
                for k in 0..4 {
                    p[k] = c[k] * a + p[k] * (1.0 - c[3] * a);
                }
            }
        };
        over(&mut p, bc, bg[j]);
        if !stroke.is_empty() {
            over(&mut p, oc, stroke[j]);
        }
        over(&mut p, tc, cover[j]);
        out[j * 4..j * 4 + 4].copy_from_slice(&p);
    }
    Some(Overlay { x: ox, y: oy, w: ow, h: oh, px: out })
}

/// Upper bound on outline work for one caption: covered source pixels times disc offsets.
/// Typical captions stay far below it (1080p text with a 3 px outline is a few million); a
/// huge outline over a frame-sized block of text gets a thinner outline instead of stalling.
const MAX_OUTLINE_WORK: usize = 1 << 28;

/// The disc of radius `r`: `(dx, dy, weight)` with anti-aliased weights at the rim.
fn disc(r: f32) -> Vec<(i32, i32, f32)> {
    let ri = r.ceil() as i32;
    let mut offs = Vec::new();
    for dy in -ri..=ri {
        for dx in -ri..=ri {
            let d = ((dx * dx + dy * dy) as f32).sqrt();
            if d <= r + 0.5 {
                offs.push((dx, dy, (r + 0.5 - d).clamp(0.0, 1.0)));
            }
        }
    }
    offs
}

/// Max-filter a coverage mask with a disc of radius `r`.
///
/// Only covered pixels contribute (the disc is symmetric, so spreading each covered pixel over
/// it gives the same maximum as gathering it at every output pixel), and the radius shrinks
/// until covered pixels times disc offsets fit [`MAX_OUTLINE_WORK`].
fn dilate(m: &[f32], w: usize, h: usize, r: f32) -> Vec<f32> {
    let covered = m.iter().filter(|&&v| v > 0.0).count();
    let mut r = r;
    let mut offs = disc(r);
    while r > 0.0 && covered.saturating_mul(offs.len()) > MAX_OUTLINE_WORK {
        r = (r - 1.0).max(0.0);
        offs = disc(r);
    }
    let mut out = vec![0.0f32; w * h];
    for sy in 0..h as i32 {
        for sx in 0..w as i32 {
            let v = m[sy as usize * w + sx as usize];
            if v <= 0.0 {
                continue;
            }
            for &(dx, dy, wgt) in &offs {
                let (x, y) = (sx + dx, sy + dy);
                if x >= 0 && y >= 0 && x < w as i32 && y < h as i32 {
                    let o = &mut out[y as usize * w + x as usize];
                    *o = o.max(v * wgt);
                }
            }
        }
    }
    out
}

/// Kinetic rendering: the caption's own lines (already broken by Create Captions) are
/// shaped once each; word treatment restyles shaped-glyph subsets by cluster byte range,
/// so Arabic joining and line layout never change as words light up. A line too wide for
/// the safe area shrinks the font instead of re-wrapping (re-wrapping would move words).
fn render_kinetic(c: &Caption, style: &CaptionStyle, w: usize, h: usize, offset: Tick) -> Option<Overlay> {
    if w == 0 || h == 0 {
        return None;
    }
    let kin = style.kinetic.clone().normalized();
    let scale = h as f32 / 1080.0;
    let mut px = (style.size.clamp(4.0, MAX_CAPTION_SIZE_1080) * scale).clamp(4.0, h as f32);
    let (safe_l, safe_r, safe_top, safe_bottom) = safe_zone_area(kin.safe_zone, w, h);
    // lines with their byte offset in the caption text
    let mut lines: Vec<(&str, usize)> = Vec::new();
    let mut byte = 0usize;
    for l in c.text.split('\n') {
        if !l.trim().is_empty() {
            lines.push((l, byte));
        }
        byte += l.len() + 1;
    }
    if lines.is_empty() {
        return None;
    }
    // shrink to fit the safe area including the background-box padding (twice: the
    // padding shrinks with the font, and measure is not perfectly linear)
    let mut ts = caption_style(&style.font, &style.font_style, px);
    for _ in 0..2 {
        let max_w = (safe_r - safe_l) - 2.0 * (px * 0.3).round() - 4.0;
        let widest = lines.iter().map(|(l, _)| filmcraft_text::measure(l, &ts)).fold(0.0f32, f32::max);
        if widest <= max_w || widest <= 0.0 {
            break;
        }
        px = (px * max_w / widest).max(4.0);
        ts = caption_style(&style.font, &style.font_style, px);
    }
    let vm = filmcraft_text::fonts::face(filmcraft_text::resolve(&ts.family, &ts.style).face).metrics(px);
    let (asc, desc) = (vm.ascent, vm.descent);
    let lh = px * style.line_spacing.clamp(0.8, 4.0);
    let pad_x = (px * 0.3).round();
    let block_h = lh * lines.len() as f32;
    let align = style.align;
    let margin = style.margin.clamp(0.0, 0.45) * h as f32;
    let mut top = match style.anchor {
        CaptionAnchor::Top => margin.max(safe_top),
        CaptionAnchor::Middle => (h as f32 - block_h) / 2.0,
        CaptionAnchor::Bottom => h as f32 - margin - block_h,
    };
    // keep the whole block inside the safe band, ink and underline included
    let ink_bottom_rel = (lh - (asc + desc)) / 2.0 + asc + lh * (lines.len() - 1) as f32 + desc + px * 0.16;
    top = top.min(safe_bottom - ink_bottom_rel).max(safe_top.min(safe_bottom - ink_bottom_rel)).max(0.0).round();
    let widths: Vec<f32> = lines.iter().map(|(l, _)| filmcraft_text::measure(l, &ts)).collect();
    let xs: Vec<f32> = widths
        .iter()
        .map(|&lw| {
            let x = match align {
                CaptionAlign::Left => safe_l + pad_x,
                CaptionAlign::Right => safe_r - pad_x - lw,
                CaptionAlign::Center => (safe_l + safe_r - lw) / 2.0,
            };
            x.clamp(safe_l + pad_x, (safe_r - pad_x - lw).max(safe_l + pad_x))
        })
        .collect();
    let outline = (style.outline * scale).clamp(0.0, MAX_OUTLINE_RADIUS);
    let pop_grow = if kin.mode == KineticMode::Pop { px * (kin.pop_scale - 1.0) * 0.8 } else { 0.0 };
    let grow = outline.ceil() + 1.0 + pop_grow;
    let bx0 = xs.iter().map(|x| x - pad_x - grow).fold(f32::MAX, f32::min).floor();
    let bx1 = xs.iter().zip(&widths).map(|(x, lw)| x + lw + pad_x + grow).fold(f32::MIN, f32::max).ceil();
    // Arabic faces carry large ascent/descent: bounds must cover the ink (and the
    // uncertain underline below it), not just the line box
    let first_baseline = top + (lh - (asc + desc)) / 2.0 + asc;
    let last_baseline = first_baseline + lh * (lines.len() - 1) as f32;
    let by0 = (top - grow).min(first_baseline - asc - grow).floor();
    let by1 = (top + block_h + grow).max(last_baseline + desc + px * 0.16 + grow).ceil();
    let (left, top_c) = (bx0.clamp(0.0, w as f32), by0.clamp(0.0, h as f32));
    let (right, bottom) = (bx1.clamp(0.0, w as f32), by1.clamp(0.0, h as f32));
    if right <= left || bottom <= top_c {
        return None;
    }
    let (ox, oy) = (left as i32, top_c as i32);
    let (ow, oh) = ((right - left) as usize, (bottom - top_c) as usize);
    if ow.checked_mul(oh).is_none_or(|pixels| pixels > MAX_OVERLAY_PIXELS) {
        return None;
    }
    let active = c.active_word(offset);
    let mut bg = vec![0.0f32; ow * oh];
    let mut pill = vec![0.0f32; ow * oh];
    let mut cover_inactive = vec![0.0f32; ow * oh];
    let mut cover_active = vec![0.0f32; ow * oh];
    let mut uncertain = vec![0.0f32; ow * oh];
    let fill_rect = |mask: &mut [f32], x0: f32, y0: f32, x1: f32, y1: f32, radius: f32| {
        for y in (y0.floor() as i32).max(oy)..(y1.ceil() as i32).min(oy + oh as i32) {
            for x in (x0.floor() as i32).max(ox)..(x1.ceil() as i32).min(ox + ow as i32) {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                // rounded-rect signed distance (negative inside), feathered at the rim
                let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
                let (hx, hy) = ((x1 - x0) / 2.0 - radius, (y1 - y0) / 2.0 - radius);
                let (qx, qy) = ((fx - cx).abs() - hx, (fy - cy).abs() - hy);
                let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - radius;
                let a = (0.5 - d).clamp(0.0, 1.0);
                if a > 0.0 {
                    let j = (y - oy) as usize * ow + (x - ox) as usize;
                    mask[j] = mask[j].max(a);
                }
            }
        }
    };
    for (i, (line, line_byte)) in lines.iter().enumerate() {
        let lt = top + lh * i as f32;
        if style.background && style.background_color[3] > 0 {
            fill_rect(&mut bg, xs[i] - pad_x, lt, xs[i] + widths[i] + pad_x, lt + lh, 0.0);
        }
        let baseline = lt + (lh - (asc + desc)) / 2.0 + asc;
        let l = layout(line, &ts, &ParagraphStyle::default());
        let at = render::at(xs[i], baseline.round());
        // word byte ranges local to this line
        let line_words: Vec<(usize, usize, usize)> = c
            .words
            .iter()
            .enumerate()
            .filter(|(_, wd)| wd.byte_start >= *line_byte && wd.byte_end <= line_byte + line.len())
            .map(|(wi, wd)| (wi, wd.byte_start - line_byte, wd.byte_end - line_byte))
            .collect();
        let draw_into = |cover: &mut Vec<f32>, range: std::ops::Range<usize>, scaled: Option<(f32, (f32, f32))>| {
            let mut m = filmcraft_text::Mask { w: ow, h: oh, a: std::mem::take(cover) };
            match scaled {
                Some((s, center)) => render::draw_clusters_scaled(&l, &at, &mut m, (ox, oy), range, s, center),
                None => render::draw_clusters(&l, &at, &mut m, (ox, oy), range, false),
            }
            *cover = m.a;
        };
        match kin.mode {
            KineticMode::Reveal => {
                // spoken words in the base colour, the active one in accent; the rest
                // are not drawn yet (the box keeps the layout stable)
                for &(wi, a, b) in &line_words {
                    if c.words[wi].start > offset {
                        continue;
                    }
                    if Some(wi) == active {
                        draw_into(&mut cover_active, a..b, None);
                    } else {
                        draw_into(&mut cover_inactive, a..b, None);
                    }
                }
            }
            KineticMode::Highlight | KineticMode::Pop => {
                // everything except the active word, dimmed at composite time
                let mut cursor = 0usize;
                for &(wi, a, b) in &line_words {
                    if Some(wi) == active {
                        if cursor < a {
                            draw_into(&mut cover_inactive, cursor..a, None);
                        }
                        cursor = b;
                    }
                }
                if cursor < line.len() {
                    draw_into(&mut cover_inactive, cursor..line.len(), None);
                }
                if let Some(&(wi, a, b)) = line_words.iter().find(|&&(wi, _, _)| Some(wi) == active) {
                    let _ = wi;
                    let rects = l.selection_rects(a, b);
                    if kin.pill {
                        for r in &rects {
                            let pad = px * 0.16;
                            // tighter than the font's ascent/descent box: around the ink
                            fill_rect(
                                &mut pill,
                                xs[i] + r[0] - pad,
                                baseline.round() - px * 0.82,
                                xs[i] + r[2] + pad,
                                baseline.round() + px * 0.30,
                                px * 0.22,
                            );
                        }
                    }
                    let scaled = (kin.mode == KineticMode::Pop).then(|| {
                        let center = rects
                            .first()
                            .map(|r| ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0))
                            .unwrap_or((widths[i] / 2.0, -asc / 2.0));
                        (kin.pop_scale, center)
                    });
                    draw_into(&mut cover_active, a..b, scaled);
                }
            }
            KineticMode::Off => unreachable!("kinetic render only runs when on"),
        }
        if kin.flag_uncertain {
            for &(wi, a, b) in &line_words {
                let wd = &c.words[wi];
                if !wd.is_uncertain() || (kin.mode == KineticMode::Reveal && wd.start > offset) {
                    continue;
                }
                for r in l.selection_rects(a, b) {
                    let y = baseline.round() + px * 0.36;
                    fill_rect(&mut uncertain, xs[i] + r[0], y, xs[i] + r[2], y + (px * 0.055).max(2.0), 0.0);
                }
            }
        }
    }
    let union: Vec<f32> = cover_inactive.iter().zip(&cover_active).map(|(a, b)| a.max(*b)).collect();
    let stroke = if outline > 0.0 { dilate(&union, ow, oh, outline) } else { Vec::new() };
    let (tc, bc, oc) = (lin(style.color), lin(style.background_color), lin(style.outline_color));
    let accent = lin(kin.accent);
    let pill_c = lin(kin.pill_color);
    let amber = lin([255, 176, 0, 235]);
    let inactive_a = if kin.mode == KineticMode::Reveal { 1.0 } else { kin.inactive_opacity };
    let mut out = vec![0.0f32; ow * oh * 4];
    for j in 0..ow * oh {
        let mut p = [0.0f32; 4];
        let over = |p: &mut [f32; 4], col: [f32; 4], a: f32| {
            if a > 0.0 {
                for k in 0..4 {
                    p[k] = col[k] * a + p[k] * (1.0 - col[3] * a);
                }
            }
        };
        over(&mut p, bc, bg[j]);
        over(&mut p, pill_c, pill[j]);
        if !stroke.is_empty() {
            over(&mut p, oc, stroke[j]);
        }
        over(&mut p, tc, cover_inactive[j] * inactive_a);
        over(&mut p, accent, cover_active[j]);
        over(&mut p, amber, uncertain[j]);
        out[j * 4..j * 4 + 4].copy_from_slice(&p);
    }
    Some(Overlay { x: ox, y: oy, w: ow, h: oh, px: out })
}

/// The overlay for a caption track at timeline time `t` (None when nothing shows).
pub fn track_overlay(track: &CaptionTrack, t: Tick, w: usize, h: usize) -> Option<Overlay> {
    if !track.enabled {
        return None;
    }
    let c = track.caption_at(t)?;
    render_caption_at(c, &track.style, w, h, Some(t))
}

/// Overlays of every visible caption track of a sequence at `t`, bottom track first.
pub fn sequence_overlays(seq: &Sequence, t: Tick, w: usize, h: usize) -> Vec<Overlay> {
    seq.caption_tracks.iter().rev().filter_map(|tr| track_overlay(tr, t, w, h)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use filmcraft_project::{CaptionFormat, ClipId, TrackId};

    fn cap(text: &str) -> Caption {
        Caption { id: ClipId(1), start: Tick(0), duration: Tick(100), text: text.into(), speaker: None, cue_id: None, settings: String::new(), words: Vec::new() }
    }

    #[test]
    fn bottom_centre_with_box() {
        let st = CaptionStyle::default();
        let o = render_caption(&cap("Hello world"), &st, 1920, 1080).unwrap();
        // centred horizontally, in the lower part of the frame
        let cx = o.x as f32 + o.w as f32 / 2.0;
        assert!((cx - 960.0).abs() < 4.0, "centre {cx}");
        assert!(o.y > 800 && (o.y as usize + o.h) < 1080, "y {} h {}", o.y, o.h);
        // white text pixels exist and the box is dark translucent
        let mut white = 0;
        let mut boxy = 0;
        for p in o.px.chunks(4) {
            if p[3] > 0.99 && p[0] > 0.9 {
                white += 1;
            } else if p[3] > 0.7 && p[0] < 0.01 {
                boxy += 1;
            }
        }
        assert!(white > 500, "{white}");
        assert!(boxy > 1000, "{boxy}");
    }

    #[test]
    fn top_anchor_and_vtt_line() {
        let st = CaptionStyle { anchor: CaptionAnchor::Top, ..Default::default() };
        let o = render_caption(&cap("Top"), &st, 1280, 720).unwrap();
        assert!(o.y < 100);
        let mut c = cap("Line");
        c.settings = "line:50% align:start".into();
        let o = render_caption(&c, &CaptionStyle::default(), 1280, 720).unwrap();
        assert!((o.y - 360).abs() < 4, "{}", o.y);
        assert!(o.x < 120, "{}", o.x);
    }

    #[test]
    fn margin_is_a_fraction_of_frame_height() {
        // #1542: on a portrait sequence, a bottom-anchored caption with margin 0.31 sits with
        // its bottom edge 0.31 of the frame height above the bottom; the top anchor mirrors it.
        let st = CaptionStyle { anchor: CaptionAnchor::Bottom, margin: 0.31, size: 78.0, ..Default::default() };
        let o = render_caption(&cap("Hello world"), &st, 1080, 1920).unwrap();
        // the overlay pads the content by the outline grow (the default outline is 0, so by 1 px)
        let bottom = (o.y as usize + o.h) as f32;
        let expected = 1920.0 - 0.31 * 1920.0;
        assert!((bottom - expected).abs() <= 2.0, "bottom edge {bottom}, expected {expected}");
        let st = CaptionStyle { anchor: CaptionAnchor::Top, margin: 0.31, size: 78.0, ..Default::default() };
        let o = render_caption(&cap("Hello world"), &st, 1080, 1920).unwrap();
        assert!((o.y as f32 - 0.31 * 1920.0).abs() <= 2.0, "top edge {}, expected {}", o.y, 0.31 * 1920.0);
        // margin 0 and the 0.45 clamp stay inside the frame
        for margin in [0.0, 0.31, 0.45, 9.0] {
            let st = CaptionStyle { anchor: CaptionAnchor::Bottom, margin, size: 78.0, ..Default::default() };
            let o = render_caption(&cap("Hello world"), &st, 1080, 1920).unwrap();
            // the outline-grow padding plus ceil rounding may reach 2 px past the edge; the
            // composite clips it
            assert!(o.y >= 0 && o.y as usize + o.h <= 1922, "margin {margin}: y {} h {}", o.y, o.h);
        }
    }

    #[test]
    fn wraps_and_composites() {
        let long = "word ".repeat(60);
        let o = render_caption(&cap(&long), &CaptionStyle::default(), 640, 360).unwrap();
        assert!(o.w <= 640 && o.h > 40, "{}x{}", o.w, o.h);
        let mut canvas = vec![0.0f32; 640 * 360 * 4];
        o.composite_onto(&mut canvas, 640, 360);
        assert!(canvas.chunks(4).any(|p| p[0] > 0.9));
    }

    #[test]
    fn overlay_is_clipped_to_the_frame_for_an_unbroken_word() {
        let o = render_caption(&cap(&"W".repeat(10_000)), &CaptionStyle::default(), 640, 360).unwrap();
        assert!(o.x >= 0 && o.y >= 0);
        assert!(o.w <= 640 && o.h <= 360, "{}x{}", o.w, o.h);
        assert!(o.w.checked_mul(o.h).unwrap() <= MAX_OVERLAY_PIXELS);
    }

    #[test]
    fn hostile_outline_is_bounded() {
        let st = CaptionStyle { outline: 1_000_000.0, ..Default::default() };
        let o = render_caption(&cap("Safe"), &st, 640, 360).unwrap();
        assert!(o.w <= 640 && o.h <= 360, "{}x{}", o.w, o.h);
    }

    /// The disc max-filter `dilate` used to be: every output pixel gathers every disc offset.
    fn reference_dilate(m: &[f32], w: usize, h: usize, r: f32) -> Vec<f32> {
        let offs = disc(r);
        let mut out = vec![0.0f32; w * h];
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let mut v = 0.0f32;
                for &(dx, dy, wgt) in &offs {
                    let (sx, sy) = (x + dx, y + dy);
                    if sx >= 0 && sy >= 0 && sx < w as i32 && sy < h as i32 {
                        v = v.max(m[sy as usize * w + sx as usize] * wgt);
                    }
                }
                out[y as usize * w + x as usize] = v;
            }
        }
        out
    }

    #[test]
    fn dilate_matches_the_gathering_max_filter() {
        let (w, h) = (37, 23);
        let m: Vec<f32> = (0..w * h).map(|i| if (i * 7919) % 11 < 3 { ((i % 5) as f32 + 1.0) / 5.0 } else { 0.0 }).collect();
        for r in [0.5, 1.0, 2.3, 4.0, 9.7] {
            assert_eq!(dilate(&m, w, h, r), reference_dilate(&m, w, h, r), "radius {r}");
        }
    }

    #[test]
    fn outline_work_is_bounded() {
        // A fully covered 4K-sized mask with the largest radius would be ~10^11 disc visits.
        let (w, h) = (3840, 2160);
        let m = vec![1.0f32; w * h];
        let started = std::time::Instant::now();
        let out = dilate(&m, w, h, MAX_OUTLINE_RADIUS);
        assert!(out.iter().all(|&v| v == 1.0));
        assert!(started.elapsed() < std::time::Duration::from_secs(60), "{:?}", started.elapsed());
    }

    #[test]
    fn outline_work_reduces_radius_for_a_mixed_mask() {
        // 55,536 covered pixels times the r=64 disc exceeds the work cap, so the radius shrinks
        // to roughly 39: the hole's center (50 px from its edge) stays clear, its rim does not.
        let (w, h) = (256, 256);
        let mut m = vec![1.0f32; w * h];
        for y in 78..178 {
            for x in 78..178 {
                m[y * w + x] = 0.0;
            }
        }
        let out = dilate(&m, w, h, MAX_OUTLINE_RADIUS);
        assert_eq!(out[128 * w + 128], 0.0);
        assert!(out[128 * w + 108] > 0.0);
    }

    #[test]
    fn outline_draws_around_text() {
        let st = CaptionStyle { background: false, outline: 4.0, outline_color: [255, 0, 0, 255], ..Default::default() };
        let o = render_caption(&cap("O"), &st, 1920, 1080).unwrap();
        assert!(o.px.chunks(4).any(|p| p[0] > 0.9 && p[1] < 0.05 && p[3] > 0.9), "red outline pixels");
    }

    #[test]
    fn track_font_is_used() {
        // the style's font used to be ignored (always Inter)
        let inter = render_caption(&cap("Hello world"), &CaptionStyle::default(), 1920, 1080).unwrap();
        let serif = CaptionStyle { font: "Noto Serif".into(), ..Default::default() };
        let serif = render_caption(&cap("Hello world"), &serif, 1920, 1080).unwrap();
        assert_ne!((inter.w, &inter.px), (serif.w, &serif.px), "Noto Serif renders like Inter");
        let mono = CaptionStyle { font: "jetbrains mono".into(), ..Default::default() };
        let mono = render_caption(&cap("Hello world"), &mono, 1920, 1080).unwrap();
        assert_ne!((inter.w, &inter.px), (mono.w, &mono.px), "JetBrains Mono renders like Inter");
    }

    #[test]
    fn unknown_or_empty_font_falls_back_to_inter() {
        let inter = render_caption(&cap("Hello"), &CaptionStyle::default(), 1280, 720).unwrap();
        for font in ["", "  ", "No Such Font 123"] {
            let st = CaptionStyle { font: font.into(), ..Default::default() };
            assert_eq!(render_caption(&cap("Hello"), &st, 1280, 720), Some(inter.clone()), "font {font:?}");
        }
    }

    /// `render_caption` as it was before the caption box settings (#3354-#3358), kept verbatim
    /// (with the SemiBold face inlined) so every new style field can prove its default leaves
    /// existing projects pixel-identical.
    #[allow(clippy::needless_range_loop)]
    fn reference_render_caption(c: &Caption, style: &CaptionStyle, w: usize, h: usize) -> Option<Overlay> {
        if w == 0 || h == 0 {
            return None;
        }
        let scale = h as f32 / 1080.0;
        let px = (style.size.clamp(4.0, MAX_CAPTION_SIZE_1080) * scale).clamp(4.0, h as f32);
        let max_w = w as f32 * 0.9;
        let family = if style.font.trim().is_empty() { filmcraft_text::fonts::DEFAULT_FAMILY } else { style.font.trim() };
        let ts = TextStyle { family: family.into(), style: "SemiBold".into(), size: px, ..Default::default() };
        let mut lines: Vec<String> = Vec::new();
        // (speaker names are metadata; like Premiere, they are not burned in)
        for l in c.plain_lines() {
            lines.extend(wrap(l.trim(), &ts, max_w));
        }
        lines.retain(|l| !l.is_empty());
        if lines.is_empty() {
            return None;
        }
        let vm = filmcraft_text::fonts::face(filmcraft_text::resolve(&ts.family, &ts.style).face).metrics(px);
        let (asc, desc) = (vm.ascent, vm.descent);
        let lh = px * style.line_spacing.clamp(0.8, 4.0);
        let pad_x = (px * 0.3).round();
        let block_h = lh * lines.len() as f32;
        let (line_override, align_override) = vtt_overrides(&c.settings);
        let align = align_override.unwrap_or(style.align);
        let margin = style.margin.clamp(0.0, 0.45) * h as f32;
        let top = match (line_override, style.anchor) {
            (Some(f), _) => (f * h as f32).min(h as f32 - block_h),
            (None, CaptionAnchor::Top) => margin,
            (None, CaptionAnchor::Middle) => (h as f32 - block_h) / 2.0,
            (None, CaptionAnchor::Bottom) => h as f32 - margin - block_h,
        }
        .max(0.0)
        .round();
        let side = w as f32 * 0.05;
        let widths: Vec<f32> = lines.iter().map(|l| filmcraft_text::measure(l, &ts)).collect();
        let xs: Vec<f32> = widths
            .iter()
            .map(|&lw| match align {
                CaptionAlign::Left => side + pad_x,
                CaptionAlign::Right => w as f32 - side - pad_x - lw,
                CaptionAlign::Center => (w as f32 - lw) / 2.0,
            })
            .collect();
        let outline = (style.outline * scale).clamp(0.0, MAX_OUTLINE_RADIUS);
        let grow = outline.ceil() + 1.0;
        let bx0 = xs.iter().zip(&widths).map(|(x, _)| x - pad_x - grow).fold(f32::MAX, f32::min).floor();
        let bx1 = xs.iter().zip(&widths).map(|(x, lw)| x + lw + pad_x + grow).fold(f32::MIN, f32::max).ceil();
        let by0 = (top - grow).floor();
        let by1 = (top + block_h + grow).ceil();
        // Text can be wider than the frame (an unbroken imported WebVTT word, for example). Raster
        // only the visible intersection; `draw` receives the original coordinates and clips into it.
        let (left, top) = (bx0.clamp(0.0, w as f32), by0.clamp(0.0, h as f32));
        let (right, bottom) = (bx1.clamp(0.0, w as f32), by1.clamp(0.0, h as f32));
        if right <= left || bottom <= top {
            return None;
        }
        let (ox, oy) = (left as i32, top as i32);
        let (ow, oh) = ((right - left) as usize, (bottom - top) as usize);
        if ow.checked_mul(oh).is_none_or(|pixels| pixels > MAX_OVERLAY_PIXELS) {
            return None;
        }
        let mut cover = vec![0.0f32; ow * oh];
        let mut bg = vec![0.0f32; ow * oh];
        for (i, line) in lines.iter().enumerate() {
            let lt = top + lh * i as f32;
            if style.background && style.background_color[3] > 0 {
                let (x0, x1) = (xs[i] - pad_x, xs[i] + widths[i] + pad_x);
                let (y0, y1) = (lt, lt + lh);
                for y in (y0.floor() as i32).max(oy)..(y1.ceil() as i32).min(oy + oh as i32) {
                    let fy = ((y as f32 + 1.0).min(y1) - (y as f32).max(y0)).clamp(0.0, 1.0);
                    for x in (x0.floor() as i32).max(ox)..(x1.ceil() as i32).min(ox + ow as i32) {
                        let fx = ((x as f32 + 1.0).min(x1) - (x as f32).max(x0)).clamp(0.0, 1.0);
                        let j = (y - oy) as usize * ow + (x - ox) as usize;
                        bg[j] = (bg[j] + fx * fy).min(1.0);
                    }
                }
            }
            let baseline = lt + (lh - (asc + desc)) / 2.0 + asc;
            let l = layout(line, &ts, &ParagraphStyle::default());
            let mut m = filmcraft_text::Mask { w: ow, h: oh, a: std::mem::take(&mut cover) };
            render::draw(&l, &render::at(xs[i], baseline.round()), &mut m, (ox, oy));
            cover = m.a;
        }
        let stroke = if outline > 0.0 { dilate(&cover, ow, oh, outline) } else { Vec::new() };
        let (tc, bc, oc) = (lin(style.color), lin(style.background_color), lin(style.outline_color));
        let mut out = vec![0.0f32; ow * oh * 4];
        for j in 0..ow * oh {
            let mut p = [0.0f32; 4];
            let over = |p: &mut [f32; 4], c: [f32; 4], a: f32| {
                if a > 0.0 {
                    for k in 0..4 {
                        p[k] = c[k] * a + p[k] * (1.0 - c[3] * a);
                    }
                }
            };
            over(&mut p, bc, bg[j]);
            if !stroke.is_empty() {
                over(&mut p, oc, stroke[j]);
            }
            over(&mut p, tc, cover[j]);
            out[j * 4..j * 4 + 4].copy_from_slice(&p);
        }
        Some(Overlay { x: ox, y: oy, w: ow, h: oh, px: out })
    }

    /// Styles and captions existing projects use, at the frame sizes they are drawn at.
    fn reference_cases() -> Vec<(Caption, CaptionStyle, usize, usize)> {
        let (long, unbroken) = ("word ".repeat(40), "x".repeat(300));
        let texts = ["Hello world", "Two\nlines here", long.as_str(), unbroken.as_str(), "<i>Styled</i> &amp; done"];
        let styles = [
            CaptionStyle::default(),
            CaptionStyle { anchor: CaptionAnchor::Top, align: CaptionAlign::Left, size: 40.0, ..Default::default() },
            CaptionStyle { anchor: CaptionAnchor::Middle, align: CaptionAlign::Right, line_spacing: 1.6, ..Default::default() },
            CaptionStyle { outline: 3.0, background_color: [20, 40, 200, 128], margin: 0.31, ..Default::default() },
            CaptionStyle { background: false, font: "Noto Serif".into(), ..Default::default() },
            CaptionStyle { size: 200.0, margin: 0.0, anchor: CaptionAnchor::Top, ..Default::default() },
        ];
        let mut out = Vec::new();
        for (w, h) in [(1920, 1080), (1280, 720), (1080, 1920), (640, 360)] {
            for st in &styles {
                for t in texts {
                    let mut c = cap(t);
                    out.push((c.clone(), st.clone(), w, h));
                    c.settings = "line:30% align:end".into();
                    out.push((c, st.clone(), w, h));
                }
            }
        }
        out
    }

    #[test]
    fn default_style_renders_like_the_reference() {
        for (c, st, w, h) in reference_cases() {
            assert_eq!(render_caption(&c, &st, w, h), reference_render_caption(&c, &st, w, h), "{:?} {w}x{h} {st:?}", c.text);
        }
    }

    #[test]
    fn font_style_is_used() {
        // two styles of one family differ; an empty style is the default SemiBold
        let semi = render_caption(&cap("Hello world"), &CaptionStyle::default(), 1920, 1080).unwrap();
        for style in ["Regular", "Bold"] {
            let st = CaptionStyle { font_style: style.into(), ..Default::default() };
            let o = render_caption(&cap("Hello world"), &st, 1920, 1080).unwrap();
            assert_ne!((o.w, &o.px), (semi.w, &semi.px), "{style} renders like SemiBold");
        }
        let empty = CaptionStyle { font_style: " ".into(), ..Default::default() };
        assert_eq!(render_caption(&cap("Hello world"), &empty, 1920, 1080), Some(semi.clone()));
        // a style the family lacks falls back to the nearest weight, like graphic text
        let missing = CaptionStyle { font_style: "No Such Style".into(), ..Default::default() };
        assert!(render_caption(&cap("Hello world"), &missing, 1920, 1080).is_some());
    }

    #[test]
    fn hidden_track_draws_nothing() {
        let mut t = CaptionTrack::new(TrackId(1), "S".into(), CaptionFormat::Subtitle);
        t.captions.push(cap("x"));
        assert!(track_overlay(&t, Tick(5), 100, 100).is_some());
        t.enabled = false;
        assert!(track_overlay(&t, Tick(5), 100, 100).is_none());
    }
    fn kinetic_cap() -> Caption {
        let text = "أهلا بيكم عاملين إيه؟";
        let mut byte = 0;
        let words = text
            .split(' ')
            .enumerate()
            .map(|(i, w)| {
                let cw = filmcraft_project::CaptionWord {
                    start: Tick(i as i64 * 1000),
                    end: Tick(i as i64 * 1000 + 800),
                    byte_start: byte,
                    byte_end: byte + w.len(),
                    confidence: if i == 2 { 0.4 } else { 0.92 },
                };
                byte += w.len() + 1;
                cw
            })
            .collect();
        Caption {
            id: ClipId(7),
            start: Tick(0),
            duration: Tick(4000),
            text: text.into(),
            speaker: None,
            cue_id: None,
            settings: String::new(),
            words,
        }
    }

    fn kinetic_style(mode: filmcraft_project::KineticMode) -> CaptionStyle {
        CaptionStyle {
            font: "Noto Sans Arabic".into(),
            kinetic: filmcraft_project::KineticStyle { mode, ..Default::default() },
            ..Default::default()
        }
    }

    fn count_px(o: &Overlay, pred: impl Fn(&[f32]) -> bool) -> usize {
        o.px.chunks(4).filter(|p| pred(p)).count()
    }

    fn accent_px(o: &Overlay) -> usize {
        // gold accent (255,209,102) in linear light, fully covered
        count_px(o, |p| p[3] > 0.9 && p[0] > 0.7 && p[1] > 0.3 && p[1] < 0.85 && p[2] < 0.25)
    }

    #[test]
    fn kinetic_highlight_lights_the_spoken_arabic_word() {
        let c = kinetic_cap();
        let st = kinetic_style(filmcraft_project::KineticMode::Highlight);
        let first = render_caption_at(&c, &st, 1920, 1080, Some(Tick(400))).unwrap();
        let last = render_caption_at(&c, &st, 1920, 1080, Some(Tick(3400))).unwrap();
        assert!(accent_px(&first) > 200, "accent on first word: {}", accent_px(&first));
        assert!(accent_px(&last) > 200, "accent on last word: {}", accent_px(&last));
        assert_ne!(first.px, last.px, "the lit word moves with time");
        // RTL: the first spoken word is the rightmost, so its accent sits right of the last word's
        let centroid_x = |o: &Overlay| {
            let (mut sx, mut n) = (0f64, 0f64);
            for (i, p) in o.px.chunks(4).enumerate() {
                if p[3] > 0.9 && p[0] > 0.7 && p[1] > 0.3 && p[1] < 0.85 && p[2] < 0.25 {
                    sx += (o.x + (i % o.w) as i32) as f64;
                    n += 1.0;
                }
            }
            sx / n.max(1.0)
        };
        assert!(centroid_x(&first) > centroid_x(&last), "Arabic reads right to left: {} vs {}", centroid_x(&first), centroid_x(&last));
    }

    #[test]
    fn shaped_line_spans_partition_glyphs_without_resplitting_words() {
        // The highlight restyles glyph subsets of ONE shaped layout: every glyph belongs
        // to exactly one word range, and word glyphs keep their in-line (joined) forms.
        let c = kinetic_cap();
        let ts = caption_style("Noto Sans Arabic", "SemiBold", 64.0);
        let l = layout(&c.text, &ts, &ParagraphStyle::default());
        assert!(!l.glyphs.is_empty());
        for g in &l.glyphs {
            let owners = c.words.iter().filter(|w| g.cluster >= w.byte_start && g.cluster < w.byte_end).count();
            assert!(owners <= 1, "glyph cluster {} owned by {owners} words", g.cluster);
        }
        // joined forms: a middle word's glyphs in the line are the word shaped as one
        // unit (same as the word alone, since spaces break joining) and NOT the isolated
        // forms per-letter splitting would produce
        let mid = &c.words[1];
        let in_line: Vec<u32> = l.glyphs.iter().filter(|g| g.cluster >= mid.byte_start && g.cluster < mid.byte_end).map(|g| g.id).collect();
        let word = &c.text[mid.byte_start..mid.byte_end];
        let alone = layout(word, &ts, &ParagraphStyle::default());
        let alone_ids: Vec<u32> = alone.glyphs.iter().map(|g| g.id).collect();
        let per_letter: Vec<u32> = word
            .chars()
            .flat_map(|ch| layout(&ch.to_string(), &ts, &ParagraphStyle::default()).glyphs.iter().map(|g| g.id).collect::<Vec<_>>())
            .collect();
        if in_line.iter().chain(&alone_ids).chain(&per_letter).all(|&id| id != 0) {
            assert_eq!(in_line, alone_ids, "word shaped as one unit in the line");
            assert_ne!(in_line, per_letter, "joined forms, not isolated per-letter forms");
        }
    }

    #[test]
    fn kinetic_reveal_pop_and_uncertain_flag() {
        let c = kinetic_cap();
        let reveal = kinetic_style(filmcraft_project::KineticMode::Reveal);
        let early = render_caption_at(&c, &reveal, 1920, 1080, Some(Tick(400))).unwrap();
        let late = render_caption_at(&c, &reveal, 1920, 1080, Some(Tick(3400))).unwrap();
        let ink = |o: &Overlay| count_px(o, |p| p[3] > 0.9 && p[0] > 0.5);
        assert!(ink(&late) > ink(&early) * 2, "words appear as spoken: {} -> {}", ink(&early), ink(&late));

        let pop = kinetic_style(filmcraft_project::KineticMode::Pop);
        let popped = render_caption_at(&c, &pop, 1920, 1080, Some(Tick(1400))).unwrap();
        let flat = render_caption_at(&c, &kinetic_style(filmcraft_project::KineticMode::Highlight), 1920, 1080, Some(Tick(1400))).unwrap();
        assert!(accent_px(&popped) > accent_px(&flat), "pop grows the active word: {} vs {}", accent_px(&popped), accent_px(&flat));

        // uncertain word (index 2, confidence 0.4) is underlined amber when flagged
        let amber = |o: &Overlay| count_px(o, |p| p[3] > 0.85 && p[0] > 0.8 && p[1] > 0.25 && p[1] < 0.6 && p[2] < 0.08);
assert!(amber(&flat) > 50, "uncertain underline: {}", amber(&flat));
        let mut unflagged = kinetic_style(filmcraft_project::KineticMode::Highlight);
        unflagged.kinetic.flag_uncertain = false;
        let clean = render_caption_at(&c, &unflagged, 1920, 1080, Some(Tick(1400))).unwrap();
        assert_eq!(amber(&clean), 0, "flag off = clean final render");
    }

    #[test]
    fn kinetic_shorts_safe_zone_keeps_clear_of_platform_ui() {
        let c = kinetic_cap();
        let preset = filmcraft_project::kinetic_preset("shorts-highlight").unwrap();
        let st = CaptionStyle { font: "Noto Sans Arabic".into(), size: preset.size.unwrap(), kinetic: preset.kinetic, ..Default::default() };
        let o = render_caption_at(&c, &st, 1080, 1920, Some(Tick(400))).unwrap();
        assert!((o.y as usize + o.h) as f32 <= 1920.0 * 0.76 + 2.0, "bottom {} above description block", o.y as usize + o.h);
        assert!((o.x as usize + o.w) as f32 <= 1080.0 * 0.87 + 2.0, "right {} clear of action rail", o.x as usize + o.w);
        let (l, r, top, bottom) = safe_zone_area(filmcraft_project::CaptionSafeZone::Shorts, 1080, 1920);
        assert!(l < r && top < bottom);
    }

    #[test]
    fn kinetic_without_word_timings_falls_back_to_static() {
        let mut c = kinetic_cap();
        c.words.clear();
        let st = kinetic_style(filmcraft_project::KineticMode::Highlight);
        assert_eq!(render_caption_at(&c, &st, 1280, 720, Some(Tick(400))), render_caption(&c, &st, 1280, 720));
    }
}
