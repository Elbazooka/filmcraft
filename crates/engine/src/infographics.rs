//! Infographic generators (`graphics.infographic`, spec §13): counter, bar chart, timeline
//! and percentage ring built from data the user enters.
//!
//! Each generator emits an ordinary graphic clip — text/shape layers with entrance
//! keyframes — so the result stays fully manually editable and applies as one undo step.
//! Nothing is invented: the numbers and labels shown are exactly the entered data
//! (dialog defaults are marked as examples), and an optional `source` line is rendered
//! verbatim for attribution. Layout is Arabic RTL by default (bars grow right→left, the
//! ring sweeps counter-clockwise, timeline starts at the right) with Noto Sans Arabic;
//! `rtl: false` mirrors it. Portrait frames keep clear of the Shorts/Reels/TikTok action
//! rail and caption zone. `dryRun` builds and reports the layers/final texts without
//! placing anything (assisted-mode preview, spec §26).

use filmcraft_geom::Vec2;
use filmcraft_project::graphic::{new_shape_layer, new_text_layer};
use filmcraft_project::graphic_design::{GraphicMeta, LayerExtra};
use filmcraft_project::gtemplate::ARABIC_FONT;
use filmcraft_project::keyframe::{Interpolation, Keyframe, Param};
use filmcraft_project::{EffectInstance, ParamValue};
use filmcraft_time::{TICKS_PER_SECOND, Tick};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, bool_p, f64_p, has_seq, str_p};
use crate::graphic_templates::fold_undo;
use crate::graphics::{graphic_source, place_video_clip};
use crate::{Result, Session};

const NAVY: u32 = 0x0b1220;
const GOLD: u32 = 0xd4af37;
const GOLD_LIGHT: u32 = 0xe8d9a8;
const CREAM: u32 = 0xf7f1de;
const MUTED: u32 = 0xd8d2c0;
const TRACK: u32 = 0x33415e;
const MAX_BARS: usize = 6;
const MAX_MILESTONES: usize = 8;
/// Cap on count-up keyframe steps (one per displayed value change at most).
const MAX_COUNT_STEPS: usize = 30;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Digits {
    Western,
    ArabicIndic,
}

/// Format `value` with `decimals` places, optional thousands separators, in Western or
/// Arabic-Indic digits (٫ decimal separator, ٬ thousands separator). The value shown is
/// the entered value rounded to `decimals` — never adjusted beyond that rounding.
pub fn format_number(value: f64, decimals: u32, digits: Digits, separators: bool) -> String {
    let decimals = decimals.min(6) as usize;
    let raw = format!("{:.*}", decimals, value.abs());
    let (int, frac) = match raw.split_once('.') {
        Some((i, f)) => (i.to_string(), Some(f.to_string())),
        None => (raw, None),
    };
    let grouped = if separators && int.len() > 3 {
        let mut out = String::new();
        for (i, c) in int.chars().enumerate() {
            if i > 0 && (int.len() - i) % 3 == 0 {
                out.push(if digits == Digits::ArabicIndic { '\u{066c}' } else { ',' });
            }
            out.push(c);
        }
        out
    } else {
        int
    };
    let mut s = grouped;
    if let Some(f) = frac {
        s.push(if digits == Digits::ArabicIndic { '\u{066b}' } else { '.' });
        s.push_str(&f);
    }
    if digits == Digits::ArabicIndic {
        s = s.chars().map(|c| if c.is_ascii_digit() { char::from_u32(0x660 + c as u32 - '0' as u32).unwrap_or(c) } else { c }).collect();
    }
    if value < 0.0 {
        // U+2212 minus: an ASCII hyphen can jump to the wrong side in RTL text.
        format!("\u{2212}{s}")
    } else {
        s
    }
}

fn ease_out_cubic(t: f64) -> f64 {
    1.0 - (1.0 - t).powi(3)
}

/// Count-up text keyframes from `from` to `to` over `animate` seconds starting at
/// `delay`, eased out, ending on the exact final string. Consecutive duplicates are
/// dropped; the final value is always present exactly.
fn count_keys(from: f64, to: f64, delay: f64, animate: f64, render: impl Fn(f64) -> String) -> Vec<(f64, ParamValue, Interpolation)> {
    let steps = MAX_COUNT_STEPS;
    let mut keys: Vec<(f64, ParamValue, Interpolation)> = Vec::new();
    for i in 0..=steps {
        let t = i as f64 / steps as f64;
        let v = if i == steps { to } else { from + (to - from) * ease_out_cubic(t) };
        let text = ParamValue::Text(render(v));
        if keys.last().is_some_and(|k| k.1 == text) && i < steps {
            continue;
        }
        keys.push((delay + animate * t, text, Interpolation::Hold));
    }
    keys
}

// ------------------------------------------------------------------------------------------------
// Layer building helpers (same visual language as the Arabic RTL template pack)
// ------------------------------------------------------------------------------------------------

fn set(e: &mut EffectInstance, id: &str, v: ParamValue) {
    e.params.insert(id.to_string(), Param::new(v));
}

fn rgb(hex: u32) -> ParamValue {
    let c = |s: u32| ((hex >> s) & 0xff) as f32 / 255.0;
    ParamValue::Color([c(16), c(8), c(0), 1.0])
}

fn parse_hex(s: &str) -> Option<u32> {
    let h = s.trim().trim_start_matches('#');
    if h.len() == 6 && h.chars().all(|c| c.is_ascii_hexdigit()) { u32::from_str_radix(h, 16).ok() } else { None }
}

struct Builder {
    uid: u64,
    font: String,
    dur: f64,
    outro: f64,
    layers: Vec<EffectInstance>,
}

impl Builder {
    fn next_uid(&mut self) -> u64 {
        self.uid += 1;
        self.uid
    }
    /// Text layer; `align` 0 left, 1 centre, 2 right (position is that anchor point).
    /// Tracking stays 0: letter-spacing would break Arabic joining.
    fn text(&mut self, name: &str, s: &str, pos: (f64, f64), size: f64, style: &str, align: u32, color: u32) -> EffectInstance {
        let uid = self.next_uid();
        let mut e = new_text_layer(s, Vec2::new(pos.0, pos.1), size);
        set(&mut e, "name", ParamValue::Text(name.into()));
        set(&mut e, "font", ParamValue::Text(self.font.clone()));
        set(&mut e, "font_style", ParamValue::Text(style.into()));
        set(&mut e, "align", ParamValue::Choice(align));
        set(&mut e, "fill_color", rgb(color));
        e.layer = Some(Box::new(LayerExtra { uid, ..Default::default() }));
        e
    }
    fn shape(&mut self, name: &str, kind: u32, pos: (f64, f64), size: (f64, f64), color: u32) -> EffectInstance {
        let uid = self.next_uid();
        let mut e = new_shape_layer(kind, Vec2::new(pos.0, pos.1), Vec2::new(size.0, size.1), vec![]);
        set(&mut e, "name", ParamValue::Text(name.into()));
        set(&mut e, "fill_color", rgb(color));
        e.layer = Some(Box::new(LayerExtra { uid, ..Default::default() }));
        e
    }
    fn push(&mut self, e: EffectInstance) {
        self.layers.push(e);
    }
}

/// Replace a parameter with keyframes at `keys` (seconds, value, interpolation of the
/// segment leaving the keyframe). The static value is the settled (last) keyframe's.
fn anim(e: &mut EffectInstance, param: &str, keys: &[(f64, ParamValue, Interpolation)]) {
    let settled = keys.last().map(|k| k.1.clone()).unwrap_or(ParamValue::Float(0.0));
    let mut p = Param::new(settled);
    for (sec, v, interp) in keys {
        let mut k = Keyframe::new(Tick((sec * TICKS_PER_SECOND as f64).round() as i64), v.clone());
        k.interp = *interp;
        p.keyframes.push(k);
    }
    e.params.insert(param.to_string(), p);
}

/// Fade in after `delay`, hold at `peak`, fade out over the outro.
fn fade(b: &Builder, e: &mut EffectInstance, delay: f64, intro: f64, peak: f64) {
    anim(
        e,
        "opacity",
        &[
            (delay, ParamValue::Float(0.0), Interpolation::EaseOut),
            (delay + intro, ParamValue::Float(peak), Interpolation::Linear),
            (b.dur - b.outro, ParamValue::Float(peak), Interpolation::EaseIn),
            (b.dur, ParamValue::Float(0.0), Interpolation::Linear),
        ],
    );
}

/// Rise gently into place.
fn rise(b: &Builder, e: &mut EffectInstance, pos: (f64, f64), dy: f64, delay: f64, intro: f64) {
    anim(
        e,
        "position",
        &[
            (delay, ParamValue::Vec2(Vec2::new(pos.0, pos.1 + dy)), Interpolation::EaseOut),
            (delay + intro, ParamValue::Vec2(Vec2::new(pos.0, pos.1)), Interpolation::Linear),
            (b.dur - b.outro, ParamValue::Vec2(Vec2::new(pos.0, pos.1)), Interpolation::EaseIn),
            (b.dur, ParamValue::Vec2(Vec2::new(pos.0, pos.1 + dy * 0.6)), Interpolation::Linear),
        ],
    );
}

/// Slide in from the reading-start side (right in RTL, left in LTR).
fn slide_in(b: &Builder, e: &mut EffectInstance, pos: (f64, f64), dx: f64, rtl: bool, delay: f64, intro: f64) {
    let from = if rtl { pos.0 + dx } else { pos.0 - dx };
    anim(
        e,
        "position",
        &[
            (delay, ParamValue::Vec2(Vec2::new(from, pos.1)), Interpolation::EaseOut),
            (delay + intro, ParamValue::Vec2(Vec2::new(pos.0, pos.1)), Interpolation::Linear),
            (b.dur - b.outro, ParamValue::Vec2(Vec2::new(pos.0, pos.1)), Interpolation::EaseIn),
            (b.dur, ParamValue::Vec2(Vec2::new(pos.0 + (from - pos.0) * 0.7, pos.1)), Interpolation::Linear),
        ],
    );
}

fn shadow(e: &mut EffectInstance) {
    set(e, "shadow", ParamValue::Bool(true));
    set(e, "shadow_distance", ParamValue::Float(3.0));
    set(e, "shadow_blur", ParamValue::Float(14.0));
    set(e, "shadow_opacity", ParamValue::Float(65.0));
}

// ------------------------------------------------------------------------------------------------
// Spec + layout
// ------------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Spec {
    pub kind: String,
    pub title: String,
    pub label: String,
    pub source: String,
    pub rtl: bool,
    pub digits: Digits,
    pub seconds: f64,
    pub animate: f64,
    pub accent: u32,
    pub font: String,
    // counter
    pub from: f64,
    pub to: f64,
    pub prefix: String,
    pub suffix: String,
    pub decimals: u32,
    pub separators: bool,
    // bars / timeline
    pub items: Vec<(String, f64)>,
    pub milestones: Vec<(String, String)>,
    pub orientation: String,
    // ring
    pub percent: f64,
}

fn bad_input(msg: impl Into<String>) -> crate::EngineError {
    bad("graphics.infographic", msg)
}

fn finite(p: &Value, key: &str) -> Option<f64> {
    f64_p(p, key).filter(|v| v.is_finite())
}

pub fn parse_spec(p: &Value) -> Result<Spec> {
    let kind = str_p(p, "kind").unwrap_or("").to_ascii_lowercase();
    if !["counter", "bars", "timeline", "ring"].contains(&kind.as_str()) {
        return Err(bad_input("need `kind`: \"counter\" | \"bars\" | \"timeline\" | \"ring\""));
    }
    let rtl = bool_p(p, "rtl").unwrap_or(true);
    let digits = match str_p(p, "digits").unwrap_or(if rtl { "arabic" } else { "western" }) {
        "arabic" | "arabicIndic" | "arabic-indic" => Digits::ArabicIndic,
        "western" => Digits::Western,
        other => return Err(bad_input(format!("unknown `digits` `{other}` (\"arabic\" | \"western\")"))),
    };
    let animate = finite(p, "animateSeconds").unwrap_or(1.6).clamp(0.2, 10.0);
    let seconds = finite(p, "seconds").unwrap_or(6.0).clamp(animate + 1.5, 60.0);
    let mut spec = Spec {
        kind,
        title: str_p(p, "title").unwrap_or_default().to_string(),
        label: str_p(p, "label").unwrap_or_default().to_string(),
        source: str_p(p, "source").unwrap_or_default().to_string(),
        rtl,
        digits,
        seconds,
        animate,
        accent: str_p(p, "accent").and_then(parse_hex).unwrap_or(GOLD),
        font: str_p(p, "font").map(str::to_string).unwrap_or_else(|| if rtl { ARABIC_FONT.into() } else { "Inter".into() }),
        from: finite(p, "from").unwrap_or(0.0),
        to: 0.0,
        prefix: str_p(p, "prefix").unwrap_or_default().to_string(),
        suffix: str_p(p, "suffix").unwrap_or_default().to_string(),
        decimals: f64_p(p, "decimals").map(|d| d.round().clamp(0.0, 4.0) as u32).unwrap_or(0),
        separators: bool_p(p, "separators").unwrap_or(true),
        items: Vec::new(),
        milestones: Vec::new(),
        orientation: str_p(p, "orientation").unwrap_or("auto").to_ascii_lowercase(),
        percent: 0.0,
    };
    match spec.kind.as_str() {
        "counter" => {
            spec.to = finite(p, "to").ok_or_else(|| bad_input("counter needs a finite `to` value"))?;
        }
        "ring" => {
            spec.percent = finite(p, "percent").ok_or_else(|| bad_input("ring needs a finite `percent` value"))?;
        }
        "bars" => {
            let arr = p.get("items").and_then(Value::as_array).ok_or_else(|| bad_input("bars needs `items`: [{label, value}, …]"))?;
            if arr.is_empty() || arr.len() > MAX_BARS {
                return Err(bad_input(format!("bars needs 1..={MAX_BARS} items, got {}", arr.len())));
            }
            for (i, it) in arr.iter().enumerate() {
                let label = it.get("label").and_then(Value::as_str).unwrap_or_default();
                if label.trim().is_empty() {
                    return Err(bad_input(format!("bars item {} has no label", i + 1)));
                }
                let value = it.get("value").and_then(Value::as_f64).filter(|v| v.is_finite());
                let Some(value) = value else {
                    return Err(bad_input(format!("bars item {} (`{label}`) needs a finite `value`", i + 1)));
                };
                spec.items.push((label.to_string(), value));
            }
        }
        "timeline" => {
            let arr = p.get("items").and_then(Value::as_array).ok_or_else(|| bad_input("timeline needs `items`: [{year, label}, …]"))?;
            if arr.is_empty() || arr.len() > MAX_MILESTONES {
                return Err(bad_input(format!("timeline needs 1..={MAX_MILESTONES} items, got {}", arr.len())));
            }
            if !["auto", "horizontal", "vertical"].contains(&spec.orientation.as_str()) {
                return Err(bad_input("`orientation` must be \"auto\" | \"horizontal\" | \"vertical\""));
            }
            for (i, it) in arr.iter().enumerate() {
                // A year given as text is shown verbatim (e.g. «٥٧١م»); a number is
                // formatted in the chosen digit system.
                let year = match it.get("year") {
                    Some(Value::String(s)) if !s.trim().is_empty() => s.clone(),
                    Some(Value::Number(n)) => match n.as_f64().filter(|v| v.is_finite()) {
                        Some(v) => format_number(v, 0, spec.digits, false),
                        None => return Err(bad_input(format!("timeline item {} has a non-finite `year`", i + 1))),
                    },
                    _ => return Err(bad_input(format!("timeline item {} needs a `year` (text or number)", i + 1))),
                };
                let label = it.get("label").and_then(Value::as_str).unwrap_or_default();
                if label.trim().is_empty() {
                    return Err(bad_input(format!("timeline item {} has no label", i + 1)));
                }
                spec.milestones.push((year, label.to_string()));
            }
        }
        _ => unreachable!(),
    }
    Ok(spec)
}

struct Layout {
    w: f64,
    h: f64,
    portrait: bool,
    /// Font/design scale relative to the 1920×1080 (or 1080-wide portrait) design.
    s: f64,
    margin: f64,
}

impl Layout {
    fn new(canvas: (u32, u32)) -> Layout {
        let (w, h) = (canvas.0 as f64, canvas.1 as f64);
        let portrait = h > w;
        let s = if portrait { w / 1080.0 } else { (w / 1920.0).min(h / 1080.0) };
        Layout { w, h, portrait, s, margin: w * 0.07 }
    }
    /// Content must stay above this y (caption/UI zone on portrait, title-safe landscape).
    fn bottom(&self) -> f64 {
        if self.portrait { self.h * 0.74 } else { self.h * 0.9 }
    }
    fn top(&self) -> f64 {
        if self.portrait { self.h * 0.1 } else { self.h * 0.1 }
    }
}

pub struct Built {
    pub name: String,
    pub layers: Vec<EffectInstance>,
    pub intro: f64,
    pub outro: f64,
}

fn default_name(spec: &Spec) -> String {
    if !spec.title.trim().is_empty() {
        return spec.title.clone();
    }
    match (spec.kind.as_str(), spec.rtl) {
        ("counter", true) => "عدّاد".into(),
        ("bars", true) => "رسم أعمدة".into(),
        ("timeline", true) => "خط زمني".into(),
        ("ring", true) => "نسبة مئوية".into(),
        ("counter", false) => "Counter".into(),
        ("bars", false) => "Bar Chart".into(),
        ("timeline", false) => "Timeline".into(),
        _ => "Percentage Ring".into(),
    }
}

fn title_layer(b: &mut Builder, spec: &Spec, l: &Layout, y: f64) {
    if spec.title.trim().is_empty() {
        return;
    }
    let (x, align) = if spec.rtl { (l.w - l.margin, 2) } else { (l.margin, 0) };
    let mut t = b.text("Title", &spec.title, (x, y), 58.0 * l.s, "Bold", align, CREAM);
    shadow(&mut t);
    slide_in(b, &mut t, (x, y), 70.0 * l.s, spec.rtl, 0.0, 0.6);
    fade(b, &mut t, 0.0, 0.6, 100.0);
    b.push(t);
    // gold rule under the title, anchored at the reading-start side
    let rule_w = 180.0 * l.s;
    let rx = if spec.rtl { l.w - l.margin - rule_w / 2.0 } else { l.margin + rule_w / 2.0 };
    let mut rule = b.shape("Title Rule", 0, (rx, y + 52.0 * l.s), (rule_w, 5.0 * l.s), spec.accent);
    fade(b, &mut rule, 0.15, 0.5, 100.0);
    b.push(rule);
}

fn source_layer(b: &mut Builder, spec: &Spec, l: &Layout) {
    if spec.source.trim().is_empty() {
        return;
    }
    let (x, align) = if spec.rtl { (l.w - l.margin, 2) } else { (l.margin, 0) };
    let y = l.bottom() + 44.0 * l.s;
    let text = if spec.rtl { format!("المصدر: {}", spec.source) } else { format!("Source: {}", spec.source) };
    let mut t = b.text("Source", &text, (x, y), 30.0 * l.s, "Medium", align, MUTED);
    fade(b, &mut t, 0.5, 0.6, 100.0);
    b.push(t);
}

fn card(b: &mut Builder, l: &Layout, centre: (f64, f64), size: (f64, f64), accent: u32) {
    let mut c = b.shape("Card", 0, centre, size, NAVY);
    set(&mut c, "corner_radius", ParamValue::Float(28.0 * l.s));
    set(&mut c, "stroke", ParamValue::Bool(true));
    set(&mut c, "stroke_color", rgb(accent));
    set(&mut c, "stroke_width", ParamValue::Float(3.0 * l.s));
    rise(b, &mut c, centre, 30.0 * l.s, 0.0, 0.7);
    fade(b, &mut c, 0.0, 0.7, 94.0);
    b.push(c);
}

fn build_counter(spec: &Spec, l: &Layout) -> Built {
    let mut b = Builder { uid: 0, font: spec.font.clone(), dur: spec.seconds, outro: 0.5, layers: Vec::new() };
    let cy = if l.portrait { l.h * 0.4 } else { l.h * 0.5 };
    let card_w = if l.portrait { l.w * 0.86 } else { (1240.0 * l.s).min(l.w * 0.8) };
    let card_h = 540.0 * l.s;
    card(&mut b, l, (l.w / 2.0, cy), (card_w, card_h), spec.accent);
    if !spec.title.trim().is_empty() {
        let y = cy - card_h / 2.0 + 92.0 * l.s;
        let mut t = b.text("Title", &spec.title, (l.w / 2.0, y), 46.0 * l.s, "SemiBold", 1, GOLD_LIGHT);
        fade(&b, &mut t, 0.1, 0.6, 100.0);
        b.push(t);
    }
    let render = |v: f64| {
        let n = format_number(v, spec.decimals, spec.digits, spec.separators);
        match (spec.prefix.is_empty(), spec.suffix.is_empty()) {
            (true, true) => n,
            (false, true) => format!("{} {n}", spec.prefix),
            (true, false) => format!("{n} {}", spec.suffix),
            (false, false) => format!("{} {n} {}", spec.prefix, spec.suffix),
        }
    };
    // Shrink the number to fit the card (rough glyph advance; centre-anchored, so the
    // count-up stays centred instead of jittering sideways).
    let final_text = render(spec.to);
    let mut size = 190.0 * l.s;
    let est_w = final_text.chars().count() as f64 * 0.56 * size;
    if est_w > card_w * 0.88 {
        size *= card_w * 0.88 / est_w;
    }
    let ny = cy + 30.0 * l.s;
    let mut num = b.text("Counter", &final_text, (l.w / 2.0, ny), size, "Bold", 1, spec.accent);
    shadow(&mut num);
    anim(&mut num, "text", &count_keys(spec.from, spec.to, 0.25, spec.animate, render));
    fade(&b, &mut num, 0.1, 0.5, 100.0);
    b.push(num);
    if !spec.label.trim().is_empty() {
        let y = cy + card_h / 2.0 - 84.0 * l.s;
        let mut t = b.text("Label", &spec.label, (l.w / 2.0, y), 44.0 * l.s, "Medium", 1, CREAM);
        fade(&b, &mut t, 0.35, 0.6, 100.0);
        b.push(t);
    }
    source_layer(&mut b, spec, l);
    Built { name: default_name(spec), layers: b.layers, intro: 0.25 + spec.animate + 0.2, outro: 0.5 }
}

fn build_bars(spec: &Spec, l: &Layout) -> Built {
    let mut b = Builder { uid: 0, font: spec.font.clone(), dur: spec.seconds, outro: 0.5, layers: Vec::new() };
    let title_y = l.top() + 40.0 * l.s;
    title_layer(&mut b, spec, l, title_y);
    let n = spec.items.len();
    let area_top = title_y + 130.0 * l.s;
    let area_h = (l.bottom() - area_top).max(120.0 * l.s);
    let row_h = (area_h / n as f64).min(150.0 * l.s);
    let bar_h = (row_h * 0.42).clamp(18.0 * l.s, 56.0 * l.s);
    let label_w = l.w * if l.portrait { 0.3 } else { 0.22 };
    let value_w = l.w * 0.13;
    // Plot area between the value labels (outer side) and the category labels.
    let (plot_x0, plot_x1) =
        if spec.rtl { (l.margin + value_w, l.w - l.margin - label_w - 30.0 * l.s) } else { (l.margin + label_w + 30.0 * l.s, l.w - l.margin - value_w) };
    let plot_w = (plot_x1 - plot_x0).max(50.0);
    let lo = spec.items.iter().map(|i| i.1).fold(0.0f64, f64::min);
    let hi = spec.items.iter().map(|i| i.1).fold(0.0f64, f64::max);
    let span = (hi - lo).max(f64::EPSILON);
    // Zero baseline inside the plot; RTL positive values grow leftwards from it.
    let zero_x = if spec.rtl { plot_x1 - (0.0 - lo) / span * plot_w } else { plot_x0 + (0.0 - lo) / span * plot_w };
    if lo < 0.0 {
        let mut base = b.shape("Zero Line", 0, (zero_x, area_top + area_h / 2.0), (3.0 * l.s, area_h), MUTED);
        fade(&b, &mut base, 0.1, 0.5, 60.0);
        b.push(base);
    }
    for (i, (label, value)) in spec.items.iter().enumerate() {
        let cy = area_top + row_h * (i as f64 + 0.5);
        let delay = 0.25 + i as f64 * 0.12;
        // Category label at the reading-start side.
        let (lx, align) = if spec.rtl { (l.w - l.margin, 2) } else { (l.margin, 0) };
        let mut lab = b.text(&format!("Label {}", i + 1), label, (lx, cy + 14.0 * l.s), 42.0 * l.s, "SemiBold", align, CREAM);
        set(&mut lab, "box_width", ParamValue::Float(label_w));
        slide_in(&b, &mut lab, (lx, cy + 14.0 * l.s), 60.0 * l.s, spec.rtl, delay, 0.55);
        fade(&b, &mut lab, delay, 0.55, 100.0);
        b.push(lab);
        // Track (full plot width) then the fill growing from the zero baseline.
        let mut track = b.shape(&format!("Track {}", i + 1), 0, ((plot_x0 + plot_x1) / 2.0, cy), (plot_w, bar_h), TRACK);
        set(&mut track, "corner_radius", ParamValue::Float(bar_h / 2.0));
        fade(&b, &mut track, delay, 0.5, 55.0);
        b.push(track);
        let frac = (value - 0.0).abs() / span;
        let fill_w = (frac * plot_w).max(2.0);
        let grows_left = spec.rtl == (*value >= 0.0);
        let end_x = if grows_left { zero_x - fill_w } else { zero_x + fill_w };
        let centre_x = (zero_x + end_x) / 2.0;
        let mut fill = b.shape(&format!("Bar {}", i + 1), 0, (centre_x, cy), (fill_w, bar_h), spec.accent);
        set(&mut fill, "corner_radius", ParamValue::Float(bar_h / 2.0));
        set(&mut fill, "fill_kind", ParamValue::Choice(1));
        set(&mut fill, "gradient_start", rgb(GOLD_LIGHT));
        set(&mut fill, "gradient_end", rgb(spec.accent));
        set(&mut fill, "gradient_angle", ParamValue::Float(if grows_left { 180.0 } else { 0.0 }));
        // Grow: size and centre keyframed together so the baseline edge never moves.
        let start_centre = zero_x + if grows_left { -1.0 } else { 1.0 };
        anim(
            &mut fill,
            "size",
            &[
                (delay, ParamValue::Vec2(Vec2::new(2.0, bar_h)), Interpolation::EaseOut),
                (delay + spec.animate, ParamValue::Vec2(Vec2::new(fill_w, bar_h)), Interpolation::Linear),
                (b.dur - b.outro, ParamValue::Vec2(Vec2::new(fill_w, bar_h)), Interpolation::Linear),
                (b.dur, ParamValue::Vec2(Vec2::new(fill_w, bar_h)), Interpolation::Linear),
            ],
        );
        anim(
            &mut fill,
            "position",
            &[
                (delay, ParamValue::Vec2(Vec2::new(start_centre, cy)), Interpolation::EaseOut),
                (delay + spec.animate, ParamValue::Vec2(Vec2::new(centre_x, cy)), Interpolation::Linear),
                (b.dur - b.outro, ParamValue::Vec2(Vec2::new(centre_x, cy)), Interpolation::Linear),
                (b.dur, ParamValue::Vec2(Vec2::new(centre_x, cy)), Interpolation::Linear),
            ],
        );
        fade(&b, &mut fill, delay, 0.3, 100.0);
        b.push(fill);
        // Value label just past the bar's end, counting in sync with the growth.
        let (vx, valign) = if grows_left { (end_x - 16.0 * l.s, 2) } else { (end_x + 16.0 * l.s, 0) };
        let render = |v: f64| {
            let n = format_number(v, spec.decimals, spec.digits, spec.separators);
            if spec.suffix.is_empty() { n } else { format!("{n} {}", spec.suffix) }
        };
        let mut val = b.text(&format!("Value {}", i + 1), &render(*value), (vx, cy + 15.0 * l.s), 44.0 * l.s, "Bold", valign, GOLD_LIGHT);
        anim(&mut val, "text", &count_keys(0.0, *value, delay, spec.animate, render));
        fade(&b, &mut val, delay, 0.4, 100.0);
        b.push(val);
    }
    source_layer(&mut b, spec, l);
    Built { name: default_name(spec), layers: b.layers, intro: 0.25 + (n - 1) as f64 * 0.12 + spec.animate + 0.2, outro: 0.5 }
}

fn build_timeline(spec: &Spec, l: &Layout) -> Built {
    let mut b = Builder { uid: 0, font: spec.font.clone(), dur: spec.seconds, outro: 0.5, layers: Vec::new() };
    let vertical = match spec.orientation.as_str() {
        "vertical" => true,
        "horizontal" => false,
        _ => l.portrait,
    };
    let title_y = l.top() + 40.0 * l.s;
    title_layer(&mut b, spec, l, title_y);
    let n = spec.milestones.len();
    let frac = |i: usize| if n == 1 { 0.5 } else { i as f64 / (n - 1) as f64 };
    if vertical {
        let line_x = if spec.rtl { l.w * 0.8 } else { l.w * 0.2 };
        let y0 = title_y + 170.0 * l.s;
        let y1 = l.bottom() - 40.0 * l.s;
        let mut line = b.shape("Timeline Line", 0, (line_x, (y0 + y1) / 2.0), (5.0 * l.s, y1 - y0), spec.accent);
        anim(
            &mut line,
            "size",
            &[
                (0.2, ParamValue::Vec2(Vec2::new(5.0 * l.s, 2.0)), Interpolation::EaseOut),
                (0.2 + spec.animate, ParamValue::Vec2(Vec2::new(5.0 * l.s, y1 - y0)), Interpolation::Linear),
                (b.dur - b.outro, ParamValue::Vec2(Vec2::new(5.0 * l.s, y1 - y0)), Interpolation::Linear),
                (b.dur, ParamValue::Vec2(Vec2::new(5.0 * l.s, y1 - y0)), Interpolation::Linear),
            ],
        );
        anim(
            &mut line,
            "position",
            &[
                (0.2, ParamValue::Vec2(Vec2::new(line_x, y0 + 1.0)), Interpolation::EaseOut),
                (0.2 + spec.animate, ParamValue::Vec2(Vec2::new(line_x, (y0 + y1) / 2.0)), Interpolation::Linear),
                (b.dur - b.outro, ParamValue::Vec2(Vec2::new(line_x, (y0 + y1) / 2.0)), Interpolation::Linear),
                (b.dur, ParamValue::Vec2(Vec2::new(line_x, (y0 + y1) / 2.0)), Interpolation::Linear),
            ],
        );
        fade(&b, &mut line, 0.2, 0.4, 90.0);
        b.push(line);
        for (i, (year, label)) in spec.milestones.iter().enumerate() {
            let y = y0 + (y1 - y0) * frac(i);
            let delay = 0.2 + spec.animate * frac(i) * 0.9;
            milestone_node(&mut b, spec, l, (line_x, y), delay);
            let (tx, align) = if spec.rtl { (line_x - 56.0 * l.s, 2) } else { (line_x + 56.0 * l.s, 0) };
            let box_w = if spec.rtl { tx - l.margin } else { l.w - l.margin - tx };
            let mut yr = b.text(&format!("Year {}", i + 1), year, (tx, y - 6.0 * l.s), 48.0 * l.s, "Bold", align, spec.accent);
            set(&mut yr, "box_width", ParamValue::Float(box_w.max(80.0)));
            slide_in(&b, &mut yr, (tx, y - 6.0 * l.s), 50.0 * l.s, spec.rtl, delay, 0.5);
            fade(&b, &mut yr, delay, 0.5, 100.0);
            b.push(yr);
            let mut lab = b.text(&format!("Milestone {}", i + 1), label, (tx, y + 52.0 * l.s), 40.0 * l.s, "Medium", align, CREAM);
            set(&mut lab, "box_width", ParamValue::Float(box_w.max(80.0)));
            slide_in(&b, &mut lab, (tx, y + 52.0 * l.s), 50.0 * l.s, spec.rtl, delay + 0.08, 0.5);
            fade(&b, &mut lab, delay + 0.08, 0.5, 100.0);
            b.push(lab);
        }
    } else {
        let line_y = l.h * 0.54;
        let (x0, x1) = (l.margin + 60.0 * l.s, l.w - l.margin - 60.0 * l.s);
        // RTL: first milestone at the right, line draws right→left.
        let x_at = |i: usize| if spec.rtl { x1 - (x1 - x0) * frac(i) } else { x0 + (x1 - x0) * frac(i) };
        let start_x = x_at(0);
        let mut line = b.shape("Timeline Line", 0, ((x0 + x1) / 2.0, line_y), (x1 - x0, 5.0 * l.s), spec.accent);
        anim(
            &mut line,
            "size",
            &[
                (0.2, ParamValue::Vec2(Vec2::new(2.0, 5.0 * l.s)), Interpolation::EaseOut),
                (0.2 + spec.animate, ParamValue::Vec2(Vec2::new(x1 - x0, 5.0 * l.s)), Interpolation::Linear),
                (b.dur - b.outro, ParamValue::Vec2(Vec2::new(x1 - x0, 5.0 * l.s)), Interpolation::Linear),
                (b.dur, ParamValue::Vec2(Vec2::new(x1 - x0, 5.0 * l.s)), Interpolation::Linear),
            ],
        );
        anim(
            &mut line,
            "position",
            &[
                (0.2, ParamValue::Vec2(Vec2::new(start_x, line_y)), Interpolation::EaseOut),
                (0.2 + spec.animate, ParamValue::Vec2(Vec2::new((x0 + x1) / 2.0, line_y)), Interpolation::Linear),
                (b.dur - b.outro, ParamValue::Vec2(Vec2::new((x0 + x1) / 2.0, line_y)), Interpolation::Linear),
                (b.dur, ParamValue::Vec2(Vec2::new((x0 + x1) / 2.0, line_y)), Interpolation::Linear),
            ],
        );
        fade(&b, &mut line, 0.2, 0.4, 90.0);
        b.push(line);
        let spacing = if n > 1 { (x1 - x0) / (n - 1) as f64 } else { x1 - x0 };
        for (i, (year, label)) in spec.milestones.iter().enumerate() {
            let x = x_at(i);
            let delay = 0.2 + spec.animate * frac(i) * 0.9;
            milestone_node(&mut b, spec, l, (x, line_y), delay);
            let mut yr = b.text(&format!("Year {}", i + 1), year, (x, line_y - 64.0 * l.s), 50.0 * l.s, "Bold", 1, spec.accent);
            rise(&b, &mut yr, (x, line_y - 64.0 * l.s), -24.0 * l.s, delay, 0.5);
            fade(&b, &mut yr, delay, 0.5, 100.0);
            b.push(yr);
            let mut lab = b.text(&format!("Milestone {}", i + 1), label, (x, line_y + 92.0 * l.s), 40.0 * l.s, "Medium", 1, CREAM);
            set(&mut lab, "box_width", ParamValue::Float((spacing * 0.94).max(160.0 * l.s)));
            set(&mut lab, "leading", ParamValue::Float(10.0 * l.s));
            rise(&b, &mut lab, (x, line_y + 92.0 * l.s), 24.0 * l.s, delay + 0.08, 0.5);
            fade(&b, &mut lab, delay + 0.08, 0.5, 100.0);
            b.push(lab);
        }
    }
    source_layer(&mut b, spec, l);
    Built { name: default_name(spec), layers: b.layers, intro: 0.2 + spec.animate + 0.3, outro: 0.5 }
}

fn milestone_node(b: &mut Builder, spec: &Spec, l: &Layout, pos: (f64, f64), delay: f64) {
    let d = 34.0 * l.s;
    let mut node = b.shape("Milestone Node", 1, pos, (d, d), spec.accent);
    set(&mut node, "stroke", ParamValue::Bool(true));
    set(&mut node, "stroke_color", rgb(CREAM));
    set(&mut node, "stroke_width", ParamValue::Float(4.0 * l.s));
    anim(
        &mut node,
        "scale",
        &[
            (delay, ParamValue::Float(0.0), Interpolation::EaseOut),
            (delay + 0.45, ParamValue::Float(100.0), Interpolation::Linear),
            (b.dur - b.outro, ParamValue::Float(100.0), Interpolation::Linear),
            (b.dur, ParamValue::Float(100.0), Interpolation::Linear),
        ],
    );
    fade(b, &mut node, delay, 0.3, 100.0);
    b.push(node);
}

fn build_ring(spec: &Spec, l: &Layout) -> Built {
    let mut b = Builder { uid: 0, font: spec.font.clone(), dur: spec.seconds, outro: 0.5, layers: Vec::new() };
    let title_y = l.top() + 40.0 * l.s;
    title_layer(&mut b, spec, l, title_y);
    let cy = if l.portrait { l.h * 0.42 } else { l.h * 0.56 };
    let diameter = if l.portrait { l.w * 0.7 } else { (l.h * 0.6).min(l.w * 0.55) };
    // Track: the full ring, faint. Progress: gold arc sweeping from the top —
    // counter-clockwise in RTL, clockwise in LTR. Sweep clamps at one turn; the
    // centre counter always shows the entered percent exactly.
    let mut track = b.shape("Ring Track", 1, (l.w / 2.0, cy), (diameter, diameter), TRACK);
    set(&mut track, "arc_inner", ParamValue::Float(76.0));
    fade(&b, &mut track, 0.1, 0.6, 70.0);
    b.push(track);
    let sweep = spec.percent.clamp(0.0, 100.0) * 3.6 * if spec.rtl { -1.0 } else { 1.0 };
    let mut arc = b.shape("Ring Progress", 1, (l.w / 2.0, cy), (diameter, diameter), spec.accent);
    set(&mut arc, "arc_inner", ParamValue::Float(76.0));
    set(&mut arc, "arc_start", ParamValue::Float(0.0));
    anim(
        &mut arc,
        "arc_end",
        &[
            (0.25, ParamValue::Float(0.0), Interpolation::EaseOut),
            (0.25 + spec.animate, ParamValue::Float(sweep), Interpolation::Linear),
            (b.dur - b.outro, ParamValue::Float(sweep), Interpolation::Linear),
            (b.dur, ParamValue::Float(sweep), Interpolation::Linear),
        ],
    );
    fade(&b, &mut arc, 0.15, 0.4, 100.0);
    b.push(arc);
    let pct_sign = if spec.digits == Digits::ArabicIndic { "\u{066a}" } else { "%" };
    let render = |v: f64| format!("{}{}", format_number(v, spec.decimals, spec.digits, false), pct_sign);
    let mut num = b.text("Percent", &render(spec.percent), (l.w / 2.0, cy + 36.0 * l.s), 150.0 * l.s, "Bold", 1, CREAM);
    shadow(&mut num);
    anim(&mut num, "text", &count_keys(0.0, spec.percent, 0.25, spec.animate, render));
    fade(&b, &mut num, 0.15, 0.5, 100.0);
    b.push(num);
    if !spec.label.trim().is_empty() {
        let y = cy + diameter / 2.0 + 84.0 * l.s;
        let mut t = b.text("Label", &spec.label, (l.w / 2.0, y), 46.0 * l.s, "SemiBold", 1, GOLD_LIGHT);
        set(&mut t, "box_width", ParamValue::Float(l.w * 0.8));
        fade(&b, &mut t, 0.4, 0.6, 100.0);
        b.push(t);
    }
    source_layer(&mut b, spec, l);
    Built { name: default_name(spec), layers: b.layers, intro: 0.25 + spec.animate + 0.2, outro: 0.5 }
}

pub fn build(spec: &Spec, canvas: (u32, u32)) -> Built {
    let l = Layout::new(canvas);
    match spec.kind.as_str() {
        "counter" => build_counter(spec, &l),
        "bars" => build_bars(spec, &l),
        "timeline" => build_timeline(spec, &l),
        _ => build_ring(spec, &l),
    }
}

/// Settled (final) text of each text layer — what the graphic ends up showing.
fn final_texts(layers: &[EffectInstance]) -> Vec<String> {
    layers
        .iter()
        .filter(|e| e.effect == filmcraft_project::graphic::TEXT_LAYER)
        .filter_map(|e| match e.params.get("text").map(|p| &p.value) {
            Some(ParamValue::Text(t)) => Some(t.clone()),
            _ => None,
        })
        .collect()
}

fn infographic(s: &mut Session, p: &Value) -> Result<Value> {
    let spec = parse_spec(p)?;
    let (w, h) = s.active_sequence().map(|q| (q.settings.width, q.settings.height)).ok_or(crate::EngineError::NoSequence)?;
    let built = build(&spec, (w, h));
    if bool_p(p, "dryRun").unwrap_or(false) {
        return Ok(json!({
            "dryRun": true, "kind": spec.kind, "name": built.name,
            "layers": built.layers.len(), "finalTexts": final_texts(&built.layers),
            "seconds": spec.seconds,
        }));
    }
    let before = s.history.undo.len();
    let dur = Tick::from_seconds_f64(spec.seconds);
    let name = built.name.clone();
    let n_layers = built.layers.len();
    let clip = place_video_clip(s, "graphics.infographic", &name, p, "Add Infographic", built.layers, move |pr, (w, h, rate)| {
        let src = graphic_source(pr, w, h, rate);
        (src, rate.snap_nearest(dur))
    })?;
    let meta = GraphicMeta {
        intro: Tick::from_seconds_f64(built.intro.min(spec.seconds - 0.6)),
        outro: Tick::from_seconds_f64(built.outro),
        design_duration: dur,
        ..Default::default()
    };
    s.edit_sequence("Add Infographic", move |q, _, _| {
        let (_, it) = q.find_item_mut(clip).ok_or(filmcraft_edit::EditError::NoItem(clip))?;
        it.graphic = Some(Box::new(meta));
        Ok(())
    })?;
    fold_undo(s, before, "Add Infographic");
    s.state.graphic_layers.clear();
    Ok(json!({"clip": clip.0, "kind": spec.kind, "name": name, "layers": n_layers}))
}

pub fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: "graphics.infographic",
        label: "Infographic…",
        menu: &["Graphics"],
        shortcut: None,
        params: r##"{"kind":"counter|bars|timeline|ring","title":str?,"label":str?,"source":str? (attribution line shown verbatim),"rtl":bool=true,"digits":"arabic|western"?,"seconds":f64=6,"animateSeconds":f64=1.6,"accent":"#rrggbb"?,"font":str?,"dryRun":bool? (build and report layers/finalTexts and place nothing),"time":ticks?,"track":index?,
 counter: "from":f64=0,"to":f64,"prefix":str?,"suffix":str? (e.g. «مشترك» / "%"),"decimals":0..4=0,"separators":bool=true;
 bars: "items":[{"label":str,"value":f64}] (1..6, negatives grow the other way),"suffix":str?,"decimals":0..4;
 timeline: "items":[{"year":str|f64,"label":str}] (1..8; text years verbatim),"orientation":"auto|horizontal|vertical";
 ring: "percent":f64 (sweep clamps at 100, counter shows the entered value),"decimals":0..4}"##,
        enabled: has_seq,
        run: infographic,
        journal: true,
        named: crate::commands::NamedKeys::NONE,
    }]
}

#[cfg(test)]
mod tests;
