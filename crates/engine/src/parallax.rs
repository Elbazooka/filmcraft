//! Clip ▸ Parallax Layers… / Graphics ▸ Link Callout to Track… (AI Video Editing Studio,
//! spec §13 Slice F: parallax + tracking links, consuming §14-style track data).
//!
//! `clip.parallax {clips?, direction="panRight"|"panLeft"|"panUp"|"panDown", strength=50,
//! zoomPercent=4, dryRun}` turns 2–4 overlapping still/image layers (background → foreground
//! by track order, V1 at the back) into a layered parallax move: one shared camera travel,
//! each layer moving at its own depth rate (foreground most), written as ordinary Motion
//! Position/Scale keyframes — one undo step, preview before applying (§26), confidence
//! never 100% (§29), no audio touched (no music, ever; §32). Overscan math reuses Camera
//! Drift's coverage logic: an opaque layer's scale is raised until the frame stays covered
//! at both travel extremes (and, sharing one easing curve, everywhere between), and the
//! preview says when that reframing happens. A layer with transparency (a cutout) is never
//! force-scaled to fill — its edges are supposed to show — and the preview warns instead.
//!
//! Honest limit: this is **layered-input parallax only**. Single-image parallax needs a
//! monocular depth-estimation model; that is a future external/GPU decision with its cost
//! stated before use, and nothing here fakes it from one flat picture.
//!
//! `graphics.trackLink {sourceClip?, calloutClip?, label?, mask?, effect?, offsetX=160,
//! offsetY=-120, smoothing=50, dryRun}` pins a callout to a tracked mask: it reads the Mask
//! Path keyframes `masks.track` wrote on the source clip, takes each path's centroid, maps
//! it from source pixels to sequence pixels through the clip's Motion transform, smooths
//! and decimates the path, then either moves an existing graphic clip's layers along it
//! (delta keyframes, preserving the layout the user placed) or creates a new callout —
//! pin + leader line + Arabic label — that follows the point. Lost-track gaps (keyframe
//! gaps over a second) are flagged as segments and lower the confidence; the callout holds
//! its last position across a gap rather than jumping. Face-track output (Smart Reframe)
//! is **not** consumed yet: it stores crop keyframes, not a subject point, so to follow a
//! face today, mask it and track the mask — the preview and docs say so plainly.

use filmcraft_geom::Vec2;
use filmcraft_media::MediaKind;
use filmcraft_project::graphic::{new_shape_layer, new_text_layer};
use filmcraft_project::graphic_design::{GraphicMeta, LayerExtra};
use filmcraft_project::gtemplate::ARABIC_FONT;
use filmcraft_project::mask::MaskPath;
use filmcraft_project::{ClipId, EffectInstance, Interpolation, Keyframe, Param, ParamValue, TrackKind};
use filmcraft_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, bool_p, f64_p, has_seq, str_p, u64_p};
use crate::graphic_templates::fold_undo;
use crate::graphics::{graphic_source, place_video_clip};
use crate::motion_auto::{Target, apply_keys, clamp_to, collect, cover_interval, has_video_selection, keyed, refuse, secs, tick};
use crate::{EngineError, Result, Session};

const PARALLAX_CMD: &str = "clip.parallax";
const LINK_CMD: &str = "graphics.trackLink";

/// Depth rate of the back layer; the front layer always moves at rate 1.
const BACK_RATE: f64 = 0.3;
/// Foreground travel at strength 100, as a share of the frame dimension along the pan axis.
const MAX_TRAVEL_SHARE: f64 = 0.36;
/// A mask-keyframe gap longer than this (seconds) is a lost-track segment.
const LOST_GAP_SECONDS: f64 = 1.0;
/// Cap on callout position keyframes after decimation.
const MAX_LINK_KEYS: usize = 300;

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: PARALLAX_CMD,
            label: "Parallax Layers…",
            menu: &["Clip"],
            shortcut: None,
            params: r#"{"clips":[id]?,"direction":"panRight"|"panLeft"|"panUp"|"panDown"="panRight","strength":0..100=50,"zoomPercent":0..25=4,"dryRun":bool=false}"#,
            enabled: has_video_selection,
            run: parallax,
            journal: true,
            named: crate::commands::NamedKeys::NONE,
        },
        CommandSpec {
            id: LINK_CMD,
            label: "Link Callout to Track…",
            menu: &["Graphics"],
            shortcut: None,
            params: r#"{"sourceClip":id?,"calloutClip":id?,"label":str?,"mask":index?,"effect":index?,"offsetX":px=160,"offsetY":px=-120,"smoothing":0..100=50,"dryRun":bool=false}"#,
            enabled: has_seq,
            run: track_link,
            journal: true,
            named: crate::commands::NamedKeys::NONE,
        },
    ]
}

// ---------------------------------------------------------------- parallax

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Direction {
    PanRight,
    PanLeft,
    PanUp,
    PanDown,
}

impl Direction {
    fn name(self) -> &'static str {
        match self {
            Direction::PanRight => "panRight",
            Direction::PanLeft => "panLeft",
            Direction::PanUp => "panUp",
            Direction::PanDown => "panDown",
        }
    }
    /// Picture movement for a layer travelling `travel` px: the direction names where the
    /// camera looks (as in Camera Drift), so panRight moves the picture left.
    fn picture_delta(self, travel: f64) -> (f64, f64) {
        match self {
            Direction::PanRight => (-travel, 0.0),
            Direction::PanLeft => (travel, 0.0),
            Direction::PanDown => (0.0, -travel),
            Direction::PanUp => (0.0, travel),
        }
    }
    fn horizontal(self) -> bool {
        matches!(self, Direction::PanRight | Direction::PanLeft)
    }
}

/// Depth rate for layer `rank` of `n` (0 = back): back moves least, front most.
fn depth_rate(rank: usize, n: usize) -> f64 {
    if n <= 1 { 1.0 } else { BACK_RATE + (1.0 - BACK_RATE) * (rank as f64 / (n - 1) as f64) }
}

/// One layer's parallax proposal.
#[derive(Clone, Debug)]
struct LayerProposal {
    clip: ClipId,
    name: String,
    depth: f64,
    travel: f64,
    has_alpha: bool,
    scale_keys: Vec<(Tick, f64)>,
    pos_keys: Vec<(Tick, (f64, f64))>,
    warnings: Vec<String>,
}

/// Plan one layer. `window` is the shared overlap in timeline seconds; keyframe times are
/// the layer's media times at the window edges. Pure math over the captured target.
fn plan_layer(
    t: &Target,
    seq_w: u32,
    seq_h: u32,
    rank: usize,
    n: usize,
    direction: Direction,
    strength: f64,
    zoom_percent: f64,
    window: (f64, f64),
) -> LayerProposal {
    let (sw, sh) = (seq_w as f64, seq_h as f64);
    let depth = depth_rate(rank, n);
    let axis = if direction.horizontal() { sw } else { sh };
    let travel = MAX_TRAVEL_SHARE * axis * (strength / 100.0) * depth;
    let mut warnings = Vec::new();
    // Scale at the window start. Opaque layers must cover the frame with `travel` of slack
    // on the pan axis; transparent cutouts keep their scale (their edges are meant to show).
    let scale_from = if t.has_alpha {
        warnings.push(format!("\"{}\" has transparency, so it is treated as a cutout layer and not scaled to fill the frame", t.name));
        t.scale_pct
    } else {
        let fit = t.fit(seq_w, seq_h);
        let need_x = (sw + if direction.horizontal() { travel } else { 0.0 }) / t.src_w.max(1) as f64;
        let need_y = (sh + if direction.horizontal() { 0.0 } else { travel }) / t.src_h.max(1) as f64;
        let required = need_x.max(need_y) / fit * 100.0;
        if required > t.scale_pct + 0.01 {
            warnings.push(format!("\"{}\" is raised from {:.0}% to {:.0}% scale so its edges never show during the move", t.name, t.scale_pct, required));
        }
        t.scale_pct.max(required)
    };
    let scale_to = scale_from * (1.0 + zoom_percent / 100.0);
    // Midpoint of the travel: the user's framing clamped into the covered interval shrunk
    // by half the travel, so both extremes stay covered at the starting (smaller) scale.
    let eff = t.eff(seq_w, seq_h, scale_from);
    let ix = cover_interval(sw, t.src_w as f64, t.anchor.0, eff);
    let iy = cover_interval(sh, t.src_h as f64, t.anchor.1, eff);
    let (mx, my) = if direction.horizontal() { (travel / 2.0, 0.0) } else { (0.0, travel / 2.0) };
    let mid = (clamp_to(t.position.0, (ix.0 + mx, ix.1 - mx)), clamp_to(t.position.1, (iy.0 + my, iy.1 - my)));
    let (dx, dy) = direction.picture_delta(travel);
    let from = (mid.0 - dx / 2.0, mid.1 - dy / 2.0);
    let to = (mid.0 + dx / 2.0, mid.1 + dy / 2.0);
    let rel = |seq_t: f64| t.media_at(seq_t - secs(t.start));
    let (t0, t1) = (rel(window.0), rel(window.1));
    let scale_keys = if zoom_percent.abs() < f64::EPSILON { vec![(t0, scale_from)] } else { vec![(t0, scale_from), (t1, scale_to)] };
    LayerProposal { clip: t.clip, name: t.name.clone(), depth, travel, has_alpha: t.has_alpha, scale_keys, pos_keys: vec![(t0, from), (t1, to)], warnings }
}

fn parallax(s: &mut Session, p: &Value) -> Result<Value> {
    let direction = match str_p(p, "direction") {
        None | Some("panRight") => Direction::PanRight,
        Some("panLeft") => Direction::PanLeft,
        Some("panUp") => Direction::PanUp,
        Some("panDown") => Direction::PanDown,
        Some(other) => {
            return Err(bad(PARALLAX_CMD, format!("`direction` must be \"panRight\", \"panLeft\", \"panUp\" or \"panDown\", got \"{other}\"")));
        }
    };
    let strength = match f64_p(p, "strength") {
        None => 50.0,
        Some(x) if x.is_finite() && (0.0..=100.0).contains(&x) => x,
        Some(x) => return Err(bad(PARALLAX_CMD, format!("`strength` must be between 0 and 100, got {x}"))),
    };
    let zoom_percent = match f64_p(p, "zoomPercent") {
        None => 4.0,
        Some(x) if x.is_finite() && (0.0..=25.0).contains(&x) => x,
        Some(x) => return Err(bad(PARALLAX_CMD, format!("`zoomPercent` must be between 0 and 25, got {x}"))),
    };
    let dry_run = bool_p(p, "dryRun").unwrap_or(false);
    // Track order (back → front) before collect() sorts by start time.
    let track_order: Vec<filmcraft_project::TrackId> = s.active_sequence().map(|q| q.video_tracks.iter().map(|t| t.id).collect()).unwrap_or_default();
    let (seq_id, seq_w, seq_h, mut targets) = collect(s, p, PARALLAX_CMD, "Parallax")?;
    if targets.len() < 2 {
        return Err(refuse(
            "parallax needs 2 to 4 overlapping layers: select the background, mid and foreground clips (stacked on video tracks) and try again",
        ));
    }
    if targets.len() > 4 {
        return Err(refuse(format!("parallax supports at most 4 layers; {} clips are selected", targets.len())));
    }
    // One layer per track, back (lowest track) to front (highest track).
    targets.sort_by_key(|t| track_order.iter().position(|id| *id == t.track).unwrap_or(usize::MAX));
    if targets.windows(2).any(|w| w[0].track == w[1].track) {
        return Err(refuse("each parallax layer must be on its own video track, stacked back to front"));
    }
    let win_start = targets.iter().map(|t| secs(t.start)).fold(f64::MIN, f64::max);
    let win_end = targets.iter().map(|t| secs(t.start + t.duration)).fold(f64::MAX, f64::min);
    if win_end - win_start < 0.5 {
        return Err(refuse("the selected layers do not overlap in time; stack them so they play together"));
    }
    let n = targets.len();
    let proposals: Vec<LayerProposal> =
        targets.iter().enumerate().map(|(rank, t)| plan_layer(t, seq_w, seq_h, rank, n, direction, strength, zoom_percent, (win_start, win_end))).collect();
    let mut warnings: Vec<String> = proposals.iter().flat_map(|pr| pr.warnings.iter().cloned()).collect();
    let shortest = targets.iter().map(|t| t.duration_s()).fold(f64::MAX, f64::min);
    if win_end - win_start < shortest - 0.01 {
        warnings.push(format!("the move runs over the {:.1}s the layers overlap, not each clip's full length", win_end - win_start));
    }
    let mut confidence: f64 = if targets.iter().all(|t| t.kind == MediaKind::Still) { 0.9 } else { 0.8 };
    if proposals.iter().any(|pr| pr.has_alpha) {
        confidence -= 0.05;
    }
    if warnings.iter().any(|w| w.contains("raised from")) {
        confidence -= 0.05;
    }
    let confidence = confidence.clamp(0.05, 0.95);
    let applied = if dry_run {
        false
    } else {
        let writes = proposals.iter().map(|pr| (pr.clip, pr.scale_keys.clone(), pr.pos_keys.clone())).collect();
        apply_keys(s, seq_id, "Parallax Layers", writes)?;
        s.toast(format!("Parallax: {} layer(s) moving at different depth rates", proposals.len()));
        for w in &warnings {
            s.toast(w.clone());
        }
        true
    };
    Ok(json!({
        "dryRun": dry_run,
        "applied": applied,
        "direction": direction.name(),
        "overlap": {"start": win_start, "end": win_end},
        "confidence": confidence.min(0.99),
        "layers": proposals.iter().map(|pr| json!({
            "clip": pr.clip.0,
            "name": pr.name,
            "depth": pr.depth,
            "travelPx": pr.travel,
            "hasAlpha": pr.has_alpha,
            "scaleFrom": pr.scale_keys.first().map(|k| k.1),
            "scaleTo": pr.scale_keys.last().map(|k| k.1),
            "positionFrom": pr.pos_keys.first().map(|k| [k.1.0, k.1.1]),
            "positionTo": pr.pos_keys.last().map(|k| [k.1.0, k.1.1]),
            "warnings": pr.warnings,
        })).collect::<Vec<_>>(),
        "warnings": warnings,
        "note": "Layered-input parallax only: single-image depth estimation is not included (a future external/GPU decision, cost stated before use).",
    }))
}

// ---------------------------------------------------------------- track link

/// Polygon centroid of a mask path (flattened); vertex average for degenerate paths.
fn path_centroid(path: &MaskPath) -> Option<(f64, f64)> {
    let pts = path.flatten(1.0);
    if pts.is_empty() {
        return None;
    }
    if pts.len() < 3 {
        let (sx, sy) = pts.iter().fold((0.0, 0.0), |(x, y), p| (x + p.x, y + p.y));
        return Some((sx / pts.len() as f64, sy / pts.len() as f64));
    }
    let (mut area2, mut cx, mut cy) = (0.0, 0.0, 0.0);
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        let cross = a.x * b.y - b.x * a.y;
        area2 += cross;
        cx += (a.x + b.x) * cross;
        cy += (a.y + b.y) * cross;
    }
    if area2.abs() < 1e-9 {
        let (sx, sy) = pts.iter().fold((0.0, 0.0), |(x, y), p| (x + p.x, y + p.y));
        return Some((sx / pts.len() as f64, sy / pts.len() as f64));
    }
    Some((cx / (3.0 * area2), cy / (3.0 * area2)))
}

/// Zero-phase exponential smoothing (forward + backward passes). `smoothing` 0 = raw path.
fn smooth_path(points: &[(f64, f64, f64)], smoothing: f64) -> Vec<(f64, f64, f64)> {
    if points.len() < 3 || smoothing <= 0.0 {
        return points.to_vec();
    }
    let alpha = 1.0 - (smoothing / 100.0) * 0.9;
    let mut out: Vec<(f64, f64, f64)> = points.to_vec();
    for pass in 0..2 {
        let idx: Vec<usize> = if pass == 0 { (0..out.len()).collect() } else { (0..out.len()).rev().collect() };
        let (mut px, mut py) = (out[idx[0]].1, out[idx[0]].2);
        for &i in &idx {
            px += alpha * (out[i].1 - px);
            py += alpha * (out[i].2 - py);
            out[i].1 = px;
            out[i].2 = py;
        }
    }
    out
}

/// Mean absolute step between consecutive points (jitter proxy, px per sample).
fn mean_step(points: &[(f64, f64, f64)]) -> f64 {
    if points.len() < 2 {
        return 0.0;
    }
    points.windows(2).map(|w| ((w[1].1 - w[0].1).powi(2) + (w[1].2 - w[0].2).powi(2)).sqrt()).sum::<f64>() / (points.len() - 1) as f64
}

/// Keep first/last plus points that moved far enough or are old enough; cap the count.
fn decimate(points: &[(f64, f64, f64)], max_keys: usize) -> Vec<(f64, f64, f64)> {
    if points.len() <= 2 {
        return points.to_vec();
    }
    let mut eps = 3.0f64;
    loop {
        let mut kept: Vec<(f64, f64, f64)> = vec![points[0]];
        for p in &points[1..points.len() - 1] {
            let last = kept.last().unwrap();
            let moved = ((p.1 - last.1).powi(2) + (p.2 - last.2).powi(2)).sqrt();
            if moved >= eps || p.0 - last.0 >= 0.75 {
                kept.push(*p);
            }
        }
        kept.push(points[points.len() - 1]);
        if kept.len() <= max_keys || eps > 4096.0 {
            return kept;
        }
        eps *= 2.0;
    }
}

/// Interpolated point at timeline time `t` (clamped to the path's span).
fn point_at(points: &[(f64, f64, f64)], t: f64) -> (f64, f64) {
    if points.is_empty() {
        return (0.0, 0.0);
    }
    if t <= points[0].0 {
        return (points[0].1, points[0].2);
    }
    for w in points.windows(2) {
        if t <= w[1].0 {
            let span = (w[1].0 - w[0].0).max(1e-9);
            let u = ((t - w[0].0) / span).clamp(0.0, 1.0);
            return (w[0].1 + (w[1].1 - w[0].1) * u, w[0].2 + (w[1].2 - w[0].2) * u);
        }
    }
    let last = points[points.len() - 1];
    (last.1, last.2)
}

/// A captured tracked-mask path in sequence pixels.
struct TrackPath {
    source: ClipId,
    source_name: String,
    mask_name: String,
    /// (timeline seconds, x, y) raw centroids, time-ordered.
    raw: Vec<(f64, f64, f64)>,
    lost: Vec<(f64, f64)>,
}

/// Find and capture the tracked mask path on the source clip.
fn capture_track(s: &Session, source: ClipId, effect_want: Option<usize>, mask_want: Option<usize>) -> Result<TrackPath> {
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let (tid, it) = q.find_item(source).ok_or_else(|| refuse("the source clip is no longer in the sequence"))?;
    let track = q.track(tid).ok_or_else(|| refuse("the source clip's track is missing"))?;
    if track.kind != TrackKind::Video {
        return Err(refuse("the source clip must be a video clip with a tracked mask"));
    }
    if it.reverse || it.frame_hold.is_some() {
        return Err(refuse(format!("\"{}\" is reversed or frame-held; track linking does not support that yet", it.name)));
    }
    if !it.speed.is_finite() || it.speed <= 0.0 {
        return Err(refuse(format!("\"{}\" has an unsupported speed", it.name)));
    }
    // Pick the mask: explicit effect/mask, else the first mask with tracked keyframes.
    let mut found: Option<(usize, usize)> = None;
    for (ei, e) in it.effects.iter().enumerate() {
        if effect_want.is_some_and(|w| w != ei) {
            continue;
        }
        for (mi, m) in e.masks.iter().enumerate() {
            if mask_want.is_some_and(|w| w != mi) {
                continue;
            }
            if m.path.keyframes.len() >= 2 {
                found = Some((ei, mi));
                break;
            }
        }
        if found.is_some() {
            break;
        }
    }
    let Some((ei, mi)) = found else {
        return Err(refuse(format!(
            "\"{}\" has no tracked mask yet: add a mask around the subject and track it (masks.track), then link the callout. Smart Reframe face tracks store crop keyframes, not a subject point, so they cannot be linked yet",
            it.name
        )));
    };
    let mask = &it.effects[ei].masks[mi];
    // Source picture size + scale-to-frame fit, for source px → sequence px mapping.
    let (_, media, _) =
        s.project.resolve_media(it.item).ok_or_else(|| refuse(format!("\"{}\" is not recorded media; track linking needs a media clip", it.name)))?;
    let video = media.info.video.clone().ok_or_else(|| refuse(format!("\"{}\" has no video stream", it.name)))?;
    let (seq_w, seq_h) = (q.settings.width as f64, q.settings.height as f64);
    let fit = if it.scale_to_frame { (seq_w / video.width.max(1) as f64).min(seq_h / video.height.max(1) as f64) } else { 1.0 };
    let motion = it.effect("motion");
    let mut keys: Vec<&Keyframe> = mask.path.keyframes.iter().collect();
    keys.sort_by_key(|k| k.time);
    let mut raw: Vec<(f64, f64, f64)> = Vec::new();
    for k in keys {
        let ParamValue::Path(path) = &k.value else { continue };
        let Some((cx, cy)) = path_centroid(path) else { continue };
        // Motion transform at this media time.
        let (pos, anchor, scale, scale_w, uniform, rotation) = match motion {
            Some(m) => {
                let pos = m.vec2_at("position", k.time);
                let pos = (if pos.x.is_finite() { pos.x } else { seq_w / 2.0 }, if pos.y.is_finite() { pos.y } else { seq_h / 2.0 });
                let anchor = m.vec2_at("anchor", k.time);
                let anchor = (
                    if anchor.x.is_finite() { anchor.x } else { video.width as f64 / 2.0 },
                    if anchor.y.is_finite() { anchor.y } else { video.height as f64 / 2.0 },
                );
                let uniform = m.param("uniform_scale").and_then(|p| p.value.as_bool()).unwrap_or(true);
                (pos, anchor, m.f64_at("scale", k.time), m.f64_at("scale_width", k.time), uniform, m.f64_at("rotation", k.time))
            }
            None => ((seq_w / 2.0, seq_h / 2.0), (video.width as f64 / 2.0, video.height as f64 / 2.0), 100.0, 100.0, true, 0.0),
        };
        let eff_x = fit * scale / 100.0;
        let eff_y = fit * (if uniform { scale } else { scale_w }) / 100.0;
        let (dx, dy) = ((cx - anchor.0) * eff_x, (cy - anchor.1) * eff_y);
        let (sin, cos) = rotation.to_radians().sin_cos();
        let (x, y) = (pos.0 + dx * cos - dy * sin, pos.1 + dx * sin + dy * cos);
        let t_seq = secs(it.start) + (secs(k.time) - secs(it.source_in)) / it.speed;
        if t_seq >= secs(it.start) - 0.001 && t_seq <= secs(it.end()) + 0.001 {
            raw.push((t_seq, x, y));
        }
    }
    if raw.len() < 2 {
        return Err(refuse(format!("the tracked mask on \"{}\" has too few keyframes inside the clip to link a callout", it.name)));
    }
    raw.sort_by(|a, b| a.0.total_cmp(&b.0));
    raw.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-6);
    let lost: Vec<(f64, f64)> = raw.windows(2).filter(|w| w[1].0 - w[0].0 > LOST_GAP_SECONDS).map(|w| (w[0].0, w[1].0)).collect();
    Ok(TrackPath { source, source_name: it.name.clone(), mask_name: mask.name.clone(), raw, lost })
}

fn set_param(e: &mut EffectInstance, id: &str, v: ParamValue) {
    e.params.insert(id.to_string(), Param::new(v));
}

fn rgb(hex: u32) -> ParamValue {
    let c = |s: u32| ((hex >> s) & 0xff) as f32 / 255.0;
    ParamValue::Color([c(16), c(8), c(0), 1.0])
}

/// Position keyframes for one callout layer: its authored position plus the track delta
/// (media times of the callout clip). One shared Auto Bezier easing, manually editable.
fn layer_position_keys(base: (f64, f64), deltas: &[(Tick, (f64, f64))]) -> Param {
    keyed(deltas.iter().map(|(t, d)| (*t, ParamValue::Vec2(Vec2::new(base.0 + d.0, base.1 + d.1)))).collect())
}

/// Build the pin + leader line + Arabic label layers for a new callout, authored at the
/// first tracked point `p0`, each layer carrying the delta keyframes.
fn callout_layers(label: &str, p0: (f64, f64), offset: (f64, f64), deltas: &[(Tick, (f64, f64))], seq_h: u32) -> Vec<EffectInstance> {
    let unit = (seq_h as f64 / 1080.0).max(0.4);
    let mut uid = 0u64;
    let mut next = || {
        uid += 1;
        uid
    };
    // Leader line from the pin to the label (path points are layer pixels).
    let mut line = new_shape_layer(3, Vec2::new(p0.0, p0.1), Vec2::new(0.0, 0.0), vec![[0.0, 0.0], [offset.0 as f32, offset.1 as f32]]);
    set_param(&mut line, "name", ParamValue::Text("Leader line".into()));
    set_param(&mut line, "fill", ParamValue::Bool(false));
    set_param(&mut line, "path_closed", ParamValue::Bool(false));
    set_param(&mut line, "stroke", ParamValue::Bool(true));
    set_param(&mut line, "stroke_color", rgb(0xd4af37));
    set_param(&mut line, "stroke_width", ParamValue::Float(3.0 * unit));
    line.layer = Some(Box::new(LayerExtra { uid: next(), ..Default::default() }));
    // Pin on the tracked point.
    let pin_d = 26.0 * unit;
    let mut pin = new_shape_layer(1, Vec2::new(p0.0, p0.1), Vec2::new(pin_d, pin_d), vec![]);
    set_param(&mut pin, "name", ParamValue::Text("Track pin".into()));
    set_param(&mut pin, "fill_color", rgb(0xd4af37));
    set_param(&mut pin, "stroke", ParamValue::Bool(true));
    set_param(&mut pin, "stroke_color", rgb(0x0b1220));
    set_param(&mut pin, "stroke_width", ParamValue::Float(3.0 * unit));
    pin.layer = Some(Box::new(LayerExtra { uid: next(), ..Default::default() }));
    // Label at pin + offset, Arabic first, on a navy pill. Tracking stays 0 (Arabic joining).
    let label_pos = (p0.0 + offset.0, p0.1 + offset.1);
    let mut text = new_text_layer(label, Vec2::new(label_pos.0, label_pos.1), 44.0 * unit);
    set_param(&mut text, "name", ParamValue::Text("Callout label".into()));
    set_param(&mut text, "font", ParamValue::Text(ARABIC_FONT.into()));
    set_param(&mut text, "font_style", ParamValue::Text("Bold".into()));
    set_param(&mut text, "align", ParamValue::Choice(1));
    set_param(&mut text, "fill_color", rgb(0xf7f1de));
    set_param(&mut text, "background", ParamValue::Bool(true));
    set_param(&mut text, "background_color", rgb(0x0b1220));
    set_param(&mut text, "background_opacity", ParamValue::Float(82.0));
    set_param(&mut text, "background_size", ParamValue::Float(16.0 * unit));
    set_param(&mut text, "background_radius", ParamValue::Float(18.0 * unit));
    text.layer = Some(Box::new(LayerExtra { uid: next(), ..Default::default() }));
    for (layer, base) in [(&mut line, p0), (&mut pin, p0), (&mut text, label_pos)] {
        let keys = layer_position_keys(base, deltas);
        layer.params.insert("position".to_string(), keys);
    }
    vec![line, pin, text]
}

fn track_link(s: &mut Session, p: &Value) -> Result<Value> {
    let smoothing = match f64_p(p, "smoothing") {
        None => 50.0,
        Some(x) if x.is_finite() && (0.0..=100.0).contains(&x) => x,
        Some(x) => return Err(bad(LINK_CMD, format!("`smoothing` must be between 0 and 100, got {x}"))),
    };
    let offset = (f64_p(p, "offsetX").filter(|x| x.is_finite()).unwrap_or(160.0), f64_p(p, "offsetY").filter(|x| x.is_finite()).unwrap_or(-120.0));
    let dry_run = bool_p(p, "dryRun").unwrap_or(false);
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let (seq_w, seq_h) = s.active_sequence().map(|q| (q.settings.width, q.settings.height)).ok_or(EngineError::NoSequence)?;
    let _ = seq_w;
    // Resolve source / callout from params or the timeline selection.
    let selected: Vec<ClipId> = s.state.selection.clone();
    let is_graphic = |s: &Session, c: ClipId| s.active_sequence().and_then(|q| q.find_item(c)).is_some_and(|(_, it)| it.graphic_layers().next().is_some());
    let source = match u64_p(p, "sourceClip") {
        Some(id) => ClipId(id),
        None => selected
            .iter()
            .copied()
            .find(|c| !is_graphic(s, *c))
            .ok_or_else(|| refuse("select the clip with the tracked mask (and optionally a graphic callout clip), then link"))?,
    };
    let callout = match u64_p(p, "calloutClip") {
        Some(id) => Some(ClipId(id)),
        None => selected.iter().copied().find(|c| *c != source && is_graphic(s, *c)),
    };
    if callout == Some(source) {
        return Err(refuse("the callout clip and the source clip must be different clips"));
    }
    let track = capture_track(s, source, u64_p(p, "effect").map(|v| v as usize), u64_p(p, "mask").map(|v| v as usize))?;
    let smoothed = smooth_path(&track.raw, smoothing);
    let jitter_raw = mean_step(&track.raw);
    let jitter_smooth = mean_step(&smoothed);
    let span = (track.raw[0].0, track.raw[track.raw.len() - 1].0);
    let mut warnings: Vec<String> = Vec::new();
    for (a, b) in &track.lost {
        warnings.push(format!("track lost between {a:.1}s and {b:.1}s; the callout holds its position across the gap"));
    }
    let mut confidence: f64 = 0.9;
    confidence -= (track.lost.len() as f64 * 0.1).min(0.3);
    if track.raw.len() < 10 {
        confidence -= 0.1;
        warnings.push(format!("only {} tracked keyframes; the follow path is coarse", track.raw.len()));
    }
    let confidence = confidence.clamp(0.05, 0.95);

    // Validate the callout target up front (existing graphic clip) so preview refuses too.
    let existing: Option<(ClipId, f64, f64, Tick, f64)> = match callout {
        Some(c) => {
            let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
            let (tid, it) = q.find_item(c).ok_or_else(|| refuse("the callout clip is no longer in the sequence"))?;
            let tr = q.track(tid).ok_or_else(|| refuse("the callout clip's track is missing"))?;
            if tr.locked {
                return Err(refuse(format!("track {} is locked; unlock it to link the callout", tr.name)));
            }
            if it.graphic_layers().next().is_none() {
                return Err(refuse(format!("\"{}\" is not a graphic clip; select a graphic callout or omit it to create one", it.name)));
            }
            if it.graphic_layers().any(|l| l.param("position").is_some_and(Param::is_animated)) {
                return Err(refuse(format!(
                    "\"{}\" already has animated layer positions; track linking will not overwrite them — remove those keyframes first",
                    it.name
                )));
            }
            if it.reverse || it.frame_hold.is_some() || !it.speed.is_finite() || it.speed <= 0.0 {
                return Err(refuse(format!("\"{}\" is reversed, frame-held or has an unsupported speed", it.name)));
            }
            let (a, b) = (secs(it.start), secs(it.end()));
            if b <= span.0 || a >= span.1 {
                return Err(refuse(format!("\"{}\" does not overlap the tracked span ({:.1}–{:.1}s)", it.name, span.0, span.1)));
            }
            Some((c, a, b, it.source_in, it.speed))
        }
        None => None,
    };

    let report = |applied: bool, clip: Option<ClipId>, keys: usize| {
        json!({
            "dryRun": dry_run,
            "applied": applied,
            "mode": if existing.is_some() { "existing" } else { "create" },
            "sourceClip": track.source.0,
            "sourceName": track.source_name,
            "maskName": track.mask_name,
            "calloutClip": clip.map(|c| c.0),
            "span": {"start": span.0, "end": span.1},
            "rawKeyframes": track.raw.len(),
            "positionKeys": keys,
            "lostSegments": track.lost.iter().map(|(a, b)| json!({"start": a, "end": b})).collect::<Vec<_>>(),
            "jitterRawPx": jitter_raw,
            "jitterSmoothedPx": jitter_smooth,
            "confidence": confidence.min(0.99),
            "warnings": warnings,
            "note": "Mask-track link. Smart Reframe face tracks cannot be linked yet (they store crop keyframes, not a subject point); mask the face and track the mask to follow it.",
        })
    };

    if dry_run {
        let keys = decimate(&smoothed, MAX_LINK_KEYS).len();
        return Ok(report(false, callout, keys));
    }

    if let Some((clip, a, b, source_in, speed)) = existing {
        // Delta keys over the callout's overlap with the track span.
        let (from, to) = (a.max(span.0), b.min(span.1));
        let base = point_at(&smoothed, from);
        let mut pts: Vec<(f64, f64, f64)> = vec![(from, base.0, base.1)];
        pts.extend(smoothed.iter().copied().filter(|p| p.0 > from && p.0 < to));
        let end_pt = point_at(&smoothed, to);
        pts.push((to, end_pt.0, end_pt.1));
        let pts = decimate(&pts, MAX_LINK_KEYS);
        let deltas: Vec<(Tick, (f64, f64))> = pts.iter().map(|p| (source_in + tick((p.0 - a) * speed), (p.1 - base.0, p.2 - base.1))).collect();
        let n_keys = deltas.len();
        s.edit("Link Callout to Track", move |pr, _state| {
            let q = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
            let (_, it) = q.find_item_mut(clip).ok_or_else(|| refuse("the callout clip changed; nothing was changed"))?;
            for layer in it.effects.iter_mut().filter(|e| filmcraft_project::graphic::is_layer(e)) {
                let base_pos = layer
                    .param("position")
                    .and_then(|p| p.value.as_vec2())
                    .map(|v| (v.x, v.y))
                    .filter(|(x, y)| x.is_finite() && y.is_finite())
                    .unwrap_or((0.0, 0.0));
                layer.params.insert("position".to_string(), layer_position_keys(base_pos, &deltas));
            }
            pr.sequence(seq_id).ok_or(EngineError::NoSequence)?.check().map_err(EngineError::Other)?;
            Ok(())
        })?;
        s.toast(format!("Callout linked to \"{}\" track ({} position keyframes)", track.mask_name, n_keys));
        return Ok(report(true, Some(clip), n_keys));
    }

    // Create a new callout at the first tracked point, following the whole span.
    let label = str_p(p, "label").map(str::trim).filter(|t| !t.is_empty()).unwrap_or("تنبيه").to_string();
    let pts = decimate(&smoothed, MAX_LINK_KEYS);
    let p0 = (pts[0].1, pts[0].2);
    let deltas: Vec<(Tick, (f64, f64))> = pts.iter().map(|p| (tick(p.0 - span.0), (p.1 - p0.0, p.2 - p0.1))).collect();
    let n_keys = deltas.len();
    let layers = callout_layers(&label, p0, offset, &deltas, seq_h);
    let before = s.history.undo.len();
    let dur = Tick::from_seconds_f64((span.1 - span.0).max(0.1));
    let placement = json!({"time": tick(span.0).0});
    let name = format!("Callout — {label}");
    let clip = place_video_clip(s, LINK_CMD, &name, &placement, "Link Callout to Track", layers, move |pr, (w, h, rate)| {
        let src = graphic_source(pr, w, h, rate);
        (src, rate.snap_nearest(dur).max(rate.frame_duration()))
    })?;
    let meta = GraphicMeta { design_duration: dur, ..Default::default() };
    s.edit_sequence("Link Callout to Track", move |q, _, _| {
        let (_, it) = q.find_item_mut(clip).ok_or(filmcraft_edit::EditError::NoItem(clip))?;
        it.graphic = Some(Box::new(meta));
        Ok(())
    })?;
    fold_undo(s, before, "Link Callout to Track");
    s.state.graphic_layers.clear();
    s.toast(format!("Callout created, following \"{}\" ({n_keys} position keyframes)", track.mask_name));
    for w in &warnings {
        s.toast(w.clone());
    }
    Ok(report(true, Some(clip), n_keys))
}

#[cfg(test)]
mod tests;
