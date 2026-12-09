//! Clip ▸ Camera Drift… / Clip ▸ Punch-In on Emphasis… (AI Video Editing Studio, spec §13,
//! Slice A: AI keyframe automation v1).
//!
//! Two proposal generators that write ordinary, manually editable Motion keyframes — never a
//! hidden procedural effect — as exactly one undo step each, preview before applying (§26
//! assisted mode), confidence never 100% (§29), no audio touched anywhere (no music, ever; §32).
//!
//! `clip.cameraDrift {clips?, preset="auto"|"zoomIn"|"zoomOut"|"panLeft"|"panRight"|"panUp"|
//! "panDown", zoomPercent=8, panPercent=60, dryRun}` is the Ken Burns move for still-image
//! scene clips (movie clips work too): a slow eased zoom or pan across the whole clip.
//! `preset: "auto"` varies the move per clip in timeline order so consecutive scenes never
//! repeat the same camera move. The overscan math guarantees the picture covers the sequence
//! frame at every instant: the scale never drops below the fill scale, pan travel is a
//! fraction of the available slack, and Position/Scale share one easing curve so the
//! coverage inequality (affine in the eased parameter) holds between the keyframes too, not
//! just at them. If the clip's current scale does not cover the frame (a letterboxed still),
//! the proposal raises it to the fill scale and says so in its warnings — edges never show.
//!
//! `clip.punchIn {clips?, zoomPercent=12, minGapSeconds=8, maxPerMinute=3,
//! anchor="center"|"upperThird", dryRun, confirm?}` proposes brief scale punch-ins on a
//! presenter clip at emphasized words from the sequence transcript: numbers (Western or
//! Arabic-Indic digits), questions/exclamations, quoted words, negations (لا / مش / أبداً /
//! never…), shouted capitals, and moments the user marked with a sequence marker. Uncertain
//! transcript words (confidence < 0.60) are never emphasized. Proposals respect a minimum
//! gap and a per-minute cap, always return to the baseline scale, and are applied only via an
//! explicit per-proposal `confirm` list (accept/reject per proposal, like repeated-speech
//! removal); unknown confirms are refused and nothing changes.
//!
//! Refusals, all before anything changes: locked track, disabled clip, reversed or
//! frame-held clips, animated/non-identity time remapping, nested sequences, multicam,
//! adjustment/graphic clips, no video stream, offline media, a rotated clip, non-uniform
//! scale, anamorphic pixel aspect, and — protecting the user's own work — a clip that
//! already has animated Motion Position/Scale/Anchor (remove those keyframes first; this
//! includes Smart Reframe output and a previous drift/punch-in).

use filmcraft_media::MediaKind;
use filmcraft_project::{ClipId, Interpolation, ItemId, ItemKind, Keyframe, Param, ParamValue, TrackId, TrackKind};
use filmcraft_time::{TICKS_PER_SECOND, Tick};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, bool_p, f64_p, has_seq, str_p, target_clips_p};
use crate::{EngineError, Result, Session};

const DRIFT_CMD: &str = "clip.cameraDrift";
const PUNCH_CMD: &str = "clip.punchIn";

/// Transcript words below this recogniser confidence are uncertain (§6): never emphasized.
const UNCERTAIN_CONFIDENCE: f32 = 0.60;
/// Punch-in shape (timeline seconds): anticipation before the word, rise to the peak, hold
/// after the word ends, then return to baseline.
const PUNCH_ANTICIPATION: f64 = 0.18;
const PUNCH_RISE: f64 = 0.30;
const PUNCH_HOLD: f64 = 0.70;
const PUNCH_RETURN: f64 = 0.35;

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: DRIFT_CMD,
            label: "Camera Drift…",
            menu: &["Clip"],
            shortcut: None,
            params: r#"{"clips":[id]?,"preset":"auto"|"zoomIn"|"zoomOut"|"panLeft"|"panRight"|"panUp"|"panDown"="auto","zoomPercent":0..50=8,"panPercent":0..100=60,"dryRun":bool=false}"#,
            enabled: has_video_selection,
            run: camera_drift,
            journal: true,
            named: crate::commands::NamedKeys::NONE,
        },
        CommandSpec {
            id: PUNCH_CMD,
            label: "Punch-In on Emphasis…",
            menu: &["Clip"],
            shortcut: None,
            params: r#"{"clips":[id]?,"zoomPercent":1..25=12,"minGapSeconds":2..120=8,"maxPerMinute":1..12=3,"anchor":"center"|"upperThird"="center","dryRun":bool=false,"confirm":[{"clip":id,"time":seconds}]?}"#,
            enabled: has_video_selection,
            run: punch_in,
            journal: true,
            named: crate::commands::NamedKeys::NONE,
        },
    ]
}

pub(crate) fn has_video_selection(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    let q = s.active_sequence().ok_or("no sequence is open")?;
    let links: Vec<u64> = s.state.selection.iter().filter_map(|c| q.find_item(*c)).filter_map(|(_, it)| it.link).collect();
    let any = q
        .video_tracks
        .iter()
        .flat_map(|t| t.items.iter())
        .any(|it| it.enabled && (s.state.selection.contains(&it.id) || it.link.is_some_and(|l| links.contains(&l))));
    if any { Ok(()) } else { Err("select a video clip in the timeline".into()) }
}

pub(crate) fn refuse(msg: impl Into<String>) -> EngineError {
    EngineError::Other(msg.into())
}

pub(crate) fn secs(t: Tick) -> f64 {
    t.0 as f64 / TICKS_PER_SECOND as f64
}

pub(crate) fn tick(s: f64) -> Tick {
    Tick((s * TICKS_PER_SECOND as f64).round() as i64)
}

// ---------------------------------------------------------------- targets

/// One video clip the automation may write Motion keyframes on, captured up front.
#[derive(Clone, Debug)]
pub(crate) struct Target {
    pub(crate) clip: ClipId,
    pub(crate) track: TrackId,
    pub(crate) name: String,
    /// Root media item (through subclips).
    pub(crate) item: ItemId,
    pub(crate) kind: MediaKind,
    pub(crate) src_w: u32,
    pub(crate) src_h: u32,
    pub(crate) start: Tick,
    pub(crate) duration: Tick,
    pub(crate) source_in: Tick,
    pub(crate) speed: f64,
    pub(crate) scale_to_frame: bool,
    /// Motion anchor in source pixels (NaN "auto" resolved to the source centre).
    pub(crate) anchor: (f64, f64),
    /// Current static Motion Position in sequence pixels (NaN resolved to the frame centre).
    pub(crate) position: (f64, f64),
    /// Current static Motion Scale, percent.
    pub(crate) scale_pct: f64,
    pub(crate) had_auto_reframe: bool,
    /// The picture carries transparency (a cutout layer): coverage cannot be forced.
    pub(crate) has_alpha: bool,
}

impl Target {
    pub(crate) fn duration_s(&self) -> f64 {
        secs(self.duration)
    }
    /// Media time at clip-relative timeline seconds `t` (effects evaluate in media time).
    pub(crate) fn media_at(&self, t: f64) -> Tick {
        self.source_in + tick(t * self.speed)
    }
    /// Scale-to-frame fit factor the renderer multiplies Motion Scale by.
    pub(crate) fn fit(&self, seq_w: u32, seq_h: u32) -> f64 {
        if self.scale_to_frame { (seq_w as f64 / self.src_w.max(1) as f64).min(seq_h as f64 / self.src_h.max(1) as f64) } else { 1.0 }
    }
    /// Effective picture scale (sequence px per source px) at Motion Scale `pct`.
    pub(crate) fn eff(&self, seq_w: u32, seq_h: u32, pct: f64) -> f64 {
        self.fit(seq_w, seq_h) * pct / 100.0
    }
    /// Motion Scale percent at which the picture just covers the sequence frame.
    pub(crate) fn fill_pct(&self, seq_w: u32, seq_h: u32) -> f64 {
        (seq_w as f64 / self.src_w.max(1) as f64).max(seq_h as f64 / self.src_h.max(1) as f64) / self.fit(seq_w, seq_h) * 100.0
    }
}

/// The Motion Position interval (per axis) that keeps the picture covering the frame at
/// effective scale `eff`: `pos ∈ [seq − (src − anchor)·eff, anchor·eff]`. Empty when the
/// picture is smaller than the frame on that axis.
pub(crate) fn cover_interval(seq: f64, src: f64, anchor: f64, eff: f64) -> (f64, f64) {
    (seq - (src - anchor) * eff, anchor * eff)
}

pub(crate) fn clamp_to(v: f64, interval: (f64, f64)) -> f64 {
    if interval.0 <= interval.1 { v.clamp(interval.0, interval.1) } else { (interval.0 + interval.1) / 2.0 }
}

/// Collect and validate targets. All-or-nothing: any unsupported target fails the command
/// before anything changes. `what` names the feature in refusal messages.
pub(crate) fn collect(s: &Session, p: &Value, cmd: &str, what: &str) -> Result<(ItemId, u32, u32, Vec<Target>)> {
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let chosen = match target_clips_p(s, p, cmd)? {
        Some(ids) => ids,
        None => s.state.selection.clone(),
    };
    // Expand to full link groups so selecting the audio half of a linked pair works.
    let mut expanded: Vec<ClipId> = Vec::new();
    for c in &chosen {
        let Some((_, it)) = q.find_item(*c) else { continue };
        if !expanded.contains(c) {
            expanded.push(*c);
        }
        if let Some(link) = it.link {
            for partner in q.all_tracks().flat_map(|t| t.items.iter()).filter(|i| i.link == Some(link)) {
                if !expanded.contains(&partner.id) {
                    expanded.push(partner.id);
                }
            }
        }
    }
    if expanded.is_empty() {
        return Err(refuse("select a video clip in the timeline"));
    }
    let mut targets: Vec<Target> = Vec::new();
    for c in &expanded {
        let (tid, it) = q.find_item(*c).ok_or_else(|| refuse("a selected clip is no longer in the sequence"))?;
        let track = q.track(tid).ok_or_else(|| refuse("a selected clip's track is missing"))?;
        if track.kind != TrackKind::Video {
            continue;
        }
        if track.locked {
            return Err(refuse(format!("track {} is locked; unlock it to use {what}", track.name)));
        }
        if !it.enabled {
            return Err(refuse(format!("\"{}\" is disabled; enable it to use {what}", it.name)));
        }
        if it.reverse || it.frame_hold.is_some() {
            return Err(refuse(format!("\"{}\" is reversed or frame-held; {what} does not support that yet", it.name)));
        }
        if !it.speed.is_finite() || it.speed <= 0.0 {
            return Err(refuse(format!("\"{}\" has an unsupported speed", it.name)));
        }
        if it.duration <= Tick::ZERO {
            return Err(refuse(format!("\"{}\" has no duration", it.name)));
        }
        if it.multicam.is_some() {
            return Err(refuse(format!("\"{}\" is a multicam clip; {what} does not support multicam yet", it.name)));
        }
        if it.graphic.is_some() {
            return Err(refuse(format!("\"{}\" is a graphic clip; {what} works on media clips", it.name)));
        }
        if let Some(remap) = it.effect("time_remap")
            && remap.enabled
            && remap.param("speed").is_some_and(|sp| sp.is_animated() || (remap.f64_at("speed", Tick::ZERO) - 100.0).abs() > f64::EPSILON)
        {
            return Err(refuse(format!("\"{}\" has time remapping; {what} does not support that yet", it.name)));
        }
        let Some((root, media, _)) = s.project.resolve_media(it.item) else {
            let kind = match s.project.item(it.item).map(|i| &i.kind) {
                Some(ItemKind::Sequence(_)) => "a nested sequence",
                Some(ItemKind::AdjustmentLayer { .. }) => "an adjustment layer",
                Some(ItemKind::Graphic { .. }) => "a graphic clip",
                _ => "not recorded media",
            };
            return Err(refuse(format!("\"{}\" is {kind}; {what} needs a media clip with video", it.name)));
        };
        if media.offline {
            return Err(refuse(format!("\"{}\" is offline; relink its media before using {what}", it.name)));
        }
        let video = media.info.video.clone().ok_or_else(|| refuse(format!("\"{}\" has no video stream", it.name)))?;
        if video.width == 0 || video.height == 0 {
            return Err(refuse(format!("\"{}\": its video stream reports no picture", it.name)));
        }
        if filmcraft_project::sane_par(video.par) != filmcraft_project::sane_par(q.settings.par) {
            return Err(refuse(format!("\"{}\" has anamorphic pixels; {what} does not support that yet", it.name)));
        }
        // Motion state the keyframe math relies on. Animated Position/Scale/Anchor is the
        // user's own camera work (or Smart Reframe's): refuse rather than flatten it.
        let motion = it.effect("motion");
        let animated = |id: &str| motion.and_then(|m| m.param(id)).is_some_and(Param::is_animated);
        if animated("position") || animated("scale") || animated("scale_width") || animated("anchor") {
            return Err(refuse(format!(
                "\"{}\" already has animated Motion Position/Scale; {what} will not overwrite it — remove those keyframes first",
                it.name
            )));
        }
        let rotation = motion.map_or(0.0, |m| m.f64_at("rotation", Tick::ZERO));
        if rotation.abs() > f64::EPSILON {
            return Err(refuse(format!("\"{}\" is rotated; {what} does not support rotated clips yet", it.name)));
        }
        let uniform = motion.and_then(|m| m.param("uniform_scale")).and_then(|p| p.value.as_bool()).unwrap_or(true);
        if !uniform {
            return Err(refuse(format!("\"{}\" has non-uniform Motion Scale; {what} needs Uniform Scale on", it.name)));
        }
        let anchor = motion.map_or((f64::NAN, f64::NAN), |m| {
            let a = m.vec2_at("anchor", Tick::ZERO);
            (a.x, a.y)
        });
        let anchor =
            (if anchor.0.is_finite() { anchor.0 } else { video.width as f64 / 2.0 }, if anchor.1.is_finite() { anchor.1 } else { video.height as f64 / 2.0 });
        let position = motion.map_or((f64::NAN, f64::NAN), |m| {
            let a = m.vec2_at("position", Tick::ZERO);
            (a.x, a.y)
        });
        let position = (
            if position.0.is_finite() { position.0 } else { q.settings.width as f64 / 2.0 },
            if position.1.is_finite() { position.1 } else { q.settings.height as f64 / 2.0 },
        );
        let scale_pct = motion.map_or(100.0, |m| m.f64_at("scale", Tick::ZERO));
        if !scale_pct.is_finite() || scale_pct <= 0.0 {
            return Err(refuse(format!("\"{}\" has an unsupported Motion Scale", it.name)));
        }
        targets.push(Target {
            clip: *c,
            track: tid,
            name: it.name.clone(),
            item: root,
            kind: media.info.kind,
            src_w: video.width,
            src_h: video.height,
            start: it.start,
            duration: it.duration,
            source_in: it.source_in,
            speed: it.speed,
            scale_to_frame: it.scale_to_frame,
            anchor,
            position,
            scale_pct,
            had_auto_reframe: it.effect("auto_reframe").is_some_and(|e| e.enabled),
            has_alpha: video.has_alpha,
        });
    }
    if targets.is_empty() {
        return Err(refuse("select a video clip in the timeline"));
    }
    // Timeline order, so `preset: "auto"` varies moves scene by scene.
    targets.sort_by_key(|t| (t.start, t.track.0, t.clip.0));
    Ok((seq_id, q.settings.width, q.settings.height, targets))
}

/// Write Motion keyframes for `writes` (clip, scale keys, position keys; key times are media
/// time) as one undo step named `label`. A param with a single key is written static.
pub(crate) fn apply_keys(
    s: &mut Session,
    seq_id: ItemId,
    label: &'static str,
    writes: Vec<(ClipId, Vec<(Tick, f64)>, Vec<(Tick, (f64, f64))>)>,
) -> Result<usize> {
    let n = writes.len();
    s.edit(label, move |pr, _state| {
        let q = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
        for (clip, scale_keys, pos_keys) in &writes {
            let Some((_, it)) = q.find_item_mut(*clip) else {
                return Err(refuse("a clip changed; nothing was changed"));
            };
            if it.effect("motion").is_none()
                && let Some(def) = filmcraft_project::find_effect("motion")
            {
                it.effects.insert(0, def.instance());
            }
            let Some(motion) = it.effect_mut("motion") else {
                return Err(refuse("a clip has no Motion effect; nothing was changed"));
            };
            motion.enabled = true;
            if let Some(uniform) = motion.param_mut("uniform_scale") {
                *uniform = Param::new(ParamValue::Bool(true));
            }
            if let Some(scale) = motion.param_mut("scale") {
                *scale = keyed(scale_keys.iter().map(|(t, v)| (*t, ParamValue::Float(*v))).collect());
            }
            if let Some(position) = motion.param_mut("position") {
                *position = keyed(pos_keys.iter().map(|(t, v)| (*t, ParamValue::Vec2(filmcraft_geom::Vec2::new(v.0, v.1)))).collect());
            }
        }
        pr.sequence(seq_id).ok_or(EngineError::NoSequence)?.check().map_err(EngineError::Other)?;
        Ok(())
    })?;
    Ok(n)
}

/// A param from (time, value) keys: one key (or none, defensively) stays static; several
/// become Auto Bezier keyframes — one shared easing curve, so Position and Scale stay in
/// lockstep and the overscan inequality holds between keyframes.
pub(crate) fn keyed(mut keys: Vec<(Tick, ParamValue)>) -> Param {
    keys.sort_by_key(|(t, _)| *t);
    keys.dedup_by_key(|(t, _)| *t);
    match keys.len() {
        0 => Param::new(ParamValue::Float(0.0)),
        1 => Param::new(keys.into_iter().next().unwrap().1),
        _ => {
            let value = keys[0].1.clone();
            let keyframes = keys
                .into_iter()
                .map(|(t, v)| {
                    let mut k = Keyframe::new(t, v);
                    k.interp = Interpolation::AutoBezier;
                    k
                })
                .collect();
            Param { value, keyframes }
        }
    }
}

// ---------------------------------------------------------------- camera drift

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DriftPreset {
    ZoomIn,
    ZoomOut,
    PanLeft,
    PanRight,
    PanUp,
    PanDown,
}

impl DriftPreset {
    fn name(self) -> &'static str {
        match self {
            DriftPreset::ZoomIn => "zoomIn",
            DriftPreset::ZoomOut => "zoomOut",
            DriftPreset::PanLeft => "panLeft",
            DriftPreset::PanRight => "panRight",
            DriftPreset::PanUp => "panUp",
            DriftPreset::PanDown => "panDown",
        }
    }
    fn label(self) -> &'static str {
        match self {
            DriftPreset::ZoomIn => "slow zoom in",
            DriftPreset::ZoomOut => "slow zoom out",
            DriftPreset::PanLeft => "slow pan left",
            DriftPreset::PanRight => "slow pan right",
            DriftPreset::PanUp => "slow pan up",
            DriftPreset::PanDown => "slow pan down",
        }
    }
    /// The auto-vary cycle: consecutive scenes never repeat a move, and zoom/pan alternate.
    const AUTO_CYCLE: [DriftPreset; 6] =
        [DriftPreset::ZoomIn, DriftPreset::PanRight, DriftPreset::ZoomOut, DriftPreset::PanLeft, DriftPreset::PanUp, DriftPreset::PanDown];
}

/// One clip's drift proposal.
#[derive(Clone, Debug)]
struct DriftProposal {
    pub(crate) clip: ClipId,
    pub(crate) name: String,
    preset: DriftPreset,
    /// (media time, Motion Scale %) — one entry = static.
    scale_keys: Vec<(Tick, f64)>,
    /// (media time, Motion Position sequence px) — one entry = static.
    pos_keys: Vec<(Tick, (f64, f64))>,
    confidence: f64,
    reasons: Vec<String>,
    warnings: Vec<String>,
}

/// Plan one clip's drift. Pure math over the captured target; the coverage guarantee is
/// argued in the module docs and property-tested.
fn plan_drift(t: &Target, seq_w: u32, seq_h: u32, preset: DriftPreset, zoom_percent: f64, pan_percent: f64) -> DriftProposal {
    let (sw, sh) = (seq_w as f64, seq_h as f64);
    let fill = t.fill_pct(seq_w, seq_h);
    let base = t.scale_pct.max(fill);
    let zoomed = base * (1.0 + zoom_percent / 100.0);
    let mut reasons = vec![format!("{} across the {:.1}s clip, eased, edges covered throughout", preset.label(), t.duration_s())];
    let mut warnings = Vec::new();
    let mut confidence: f64 = if t.kind == MediaKind::Still { 0.92 } else { 0.85 };
    if t.scale_pct < fill - 0.01 {
        warnings.push(format!(
            "\"{}\" does not cover the frame at {:.0}% scale; drift raises it to the {:.0}% fill scale so edges never show",
            t.name, t.scale_pct, fill
        ));
        confidence -= 0.07;
    }
    if t.had_auto_reframe {
        warnings.push(format!("\"{}\" has the Auto Reframe effect enabled; disable it so the two do not fight", t.name));
    }
    let (t0, t1) = (t.media_at(0.0), t.media_at(t.duration_s()));
    let clamp_pos = |pct: f64| {
        let eff = t.eff(seq_w, seq_h, pct);
        (
            clamp_to(t.position.0, cover_interval(sw, t.src_w as f64, t.anchor.0, eff)),
            clamp_to(t.position.1, cover_interval(sh, t.src_h as f64, t.anchor.1, eff)),
        )
    };
    let (scale_keys, pos_keys) = match preset {
        DriftPreset::ZoomIn | DriftPreset::ZoomOut => {
            let (from, to) = if preset == DriftPreset::ZoomIn { (base, zoomed) } else { (zoomed, base) };
            // Position clamped at the smaller scale stays covered as the picture grows.
            let pos = clamp_pos(base);
            if (pos.0 - t.position.0).abs() > 1.0 || (pos.1 - t.position.1).abs() > 1.0 {
                warnings.push(format!("\"{}\" is reframed to the nearest position that covers the frame", t.name));
                confidence -= 0.03;
            }
            reasons.push(format!("scale {from:.0}% → {to:.0}%"));
            (vec![(t0, from), (t1, to)], vec![(t0, pos)])
        }
        DriftPreset::PanLeft | DriftPreset::PanRight | DriftPreset::PanUp | DriftPreset::PanDown => {
            // Constant zoomed scale: the zoom is the overscan the pan travels through.
            let eff = t.eff(seq_w, seq_h, zoomed);
            let ix = cover_interval(sw, t.src_w as f64, t.anchor.0, eff);
            let iy = cover_interval(sh, t.src_h as f64, t.anchor.1, eff);
            let mid = ((ix.0 + ix.1) / 2.0, (iy.0 + iy.1) / 2.0);
            let half = (((ix.1 - ix.0) / 2.0).max(0.0), ((iy.1 - iy.0) / 2.0).max(0.0));
            let frac = pan_percent / 100.0;
            // Pan direction names where the camera looks: panRight reveals the right side,
            // so the picture itself moves left (position x falls).
            let (dx, dy) = match preset {
                DriftPreset::PanRight => (-half.0 * frac, 0.0),
                DriftPreset::PanLeft => (half.0 * frac, 0.0),
                DriftPreset::PanDown => (0.0, -half.1 * frac),
                _ => (0.0, half.1 * frac),
            };
            if dx.abs() < 1.0 && dy.abs() < 1.0 {
                warnings.push(format!("\"{}\" has almost no overscan to pan through at this zoom; increase Zoom or pick a zoom preset", t.name));
                confidence -= 0.1;
            }
            if (mid.0 - t.position.0).abs() > 1.0 || (mid.1 - t.position.1).abs() > 1.0 {
                reasons.push("pan is centred on the covered frame".into());
            }
            reasons.push(format!("scale held at {zoomed:.0}%, pan {:.0}% of the available overscan", pan_percent));
            (vec![(t0, zoomed)], vec![(t0, (mid.0 - dx, mid.1 - dy)), (t1, (mid.0 + dx, mid.1 + dy))])
        }
    };
    DriftProposal { clip: t.clip, name: t.name.clone(), preset, scale_keys, pos_keys, confidence: confidence.clamp(0.05, 0.95), reasons, warnings }
}

fn camera_drift(s: &mut Session, p: &Value) -> Result<Value> {
    let preset = match str_p(p, "preset") {
        None | Some("auto") => None,
        Some("zoomIn") => Some(DriftPreset::ZoomIn),
        Some("zoomOut") => Some(DriftPreset::ZoomOut),
        Some("panLeft") => Some(DriftPreset::PanLeft),
        Some("panRight") => Some(DriftPreset::PanRight),
        Some("panUp") => Some(DriftPreset::PanUp),
        Some("panDown") => Some(DriftPreset::PanDown),
        Some(other) => {
            return Err(bad(
                DRIFT_CMD,
                format!("`preset` must be \"auto\", \"zoomIn\", \"zoomOut\", \"panLeft\", \"panRight\", \"panUp\" or \"panDown\", got \"{other}\""),
            ));
        }
    };
    let zoom_percent = match f64_p(p, "zoomPercent") {
        None => 8.0,
        Some(x) if x.is_finite() && (0.0..=50.0).contains(&x) => x,
        Some(x) => return Err(bad(DRIFT_CMD, format!("`zoomPercent` must be between 0 and 50, got {x}"))),
    };
    let pan_percent = match f64_p(p, "panPercent") {
        None => 60.0,
        Some(x) if x.is_finite() && (0.0..=100.0).contains(&x) => x,
        Some(x) => return Err(bad(DRIFT_CMD, format!("`panPercent` must be between 0 and 100, got {x}"))),
    };
    let dry_run = bool_p(p, "dryRun").unwrap_or(false);
    let (seq_id, seq_w, seq_h, targets) = collect(s, p, DRIFT_CMD, "Camera Drift")?;
    let proposals: Vec<DriftProposal> = targets
        .iter()
        .enumerate()
        .map(|(i, t)| plan_drift(t, seq_w, seq_h, preset.unwrap_or(DriftPreset::AUTO_CYCLE[i % DriftPreset::AUTO_CYCLE.len()]), zoom_percent, pan_percent))
        .collect();
    let applied = if dry_run {
        false
    } else {
        let writes = proposals.iter().map(|pr| (pr.clip, pr.scale_keys.clone(), pr.pos_keys.clone())).collect();
        apply_keys(s, seq_id, "Camera Drift", writes)?;
        s.toast(format!("Camera Drift: {} clip(s) given a slow camera move", proposals.len()));
        for w in proposals.iter().flat_map(|pr| pr.warnings.iter()) {
            s.toast(w.clone());
        }
        true
    };
    Ok(json!({
        "dryRun": dry_run,
        "applied": applied,
        "clips": proposals.iter().map(|pr| json!({
            "clip": pr.clip.0,
            "name": pr.name,
            "preset": pr.preset.name(),
            "scaleKeys": pr.scale_keys.iter().map(|(t, v)| json!({"mediaTime": t.0, "scale": v})).collect::<Vec<_>>(),
            "positionKeys": pr.pos_keys.iter().map(|(t, v)| json!({"mediaTime": t.0, "position": [v.0, v.1]})).collect::<Vec<_>>(),
            "confidence": pr.confidence.min(0.99),
            "reasons": pr.reasons,
            "warnings": pr.warnings,
        })).collect::<Vec<_>>(),
        "warnings": proposals.iter().flat_map(|pr| pr.warnings.iter().cloned()).collect::<Vec<_>>(),
    }))
}

// ---------------------------------------------------------------- punch-in

/// Why a word is an emphasis candidate, with its signal strength (0..1).
fn emphasis(word: &str, marked: bool) -> Option<(f64, Vec<String>)> {
    let mut score = 0.0f64;
    let mut reasons: Vec<String> = Vec::new();
    let trimmed = word.trim();
    if trimmed.chars().any(|c| c.is_ascii_digit() || ('\u{660}'..='\u{669}').contains(&c) || ('\u{6f0}'..='\u{6f9}').contains(&c)) {
        score = score.max(0.9);
        reasons.push(format!("number emphasis: \u{201c}{trimmed}\u{201d}"));
    }
    if trimmed.ends_with('!') || trimmed.ends_with('؟') || trimmed.ends_with('?') {
        score = score.max(0.8);
        reasons.push(format!("question/exclamation emphasis: \u{201c}{trimmed}\u{201d}"));
    }
    if (trimmed.starts_with('«') && trimmed.ends_with('»')) || (trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() > 2) {
        score = score.max(0.75);
        reasons.push(format!("quoted emphasis: \u{201c}{trimmed}\u{201d}"));
    }
    let norm = filmcraft_project::transcript::normalize_word(trimmed);
    const NEGATIONS: [&str; 16] = ["لا", "لم", "لن", "مش", "ما", "أبدا", "أبداً", "ابدا", "مستحيل", "never", "not", "no", "none", "nothing", "nobody", "nowhere"];
    if NEGATIONS.contains(&norm.as_str()) {
        score = score.max(0.7);
        reasons.push(format!("negation emphasis: \u{201c}{trimmed}\u{201d}"));
    }
    let letters: Vec<char> = trimmed.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.len() >= 3 && letters.iter().all(|c| c.is_uppercase()) {
        score = score.max(0.7);
        reasons.push(format!("shouted emphasis: \u{201c}{trimmed}\u{201d}"));
    }
    if marked {
        score = score.max(0.95);
        reasons.push(format!("you marked this moment: \u{201c}{trimmed}\u{201d}"));
    }
    (score > 0.0).then_some((score, reasons))
}

/// One punch-in proposal on one clip.
#[derive(Clone, Debug)]
struct PunchProposal {
    pub(crate) clip: ClipId,
    pub(crate) name: String,
    /// Sequence time of the emphasized word's start, seconds.
    time: f64,
    word: String,
    confidence: f64,
    reasons: Vec<String>,
    scale_keys: Vec<(Tick, f64)>,
    pos_keys: Vec<(Tick, (f64, f64))>,
}

fn punch_in(s: &mut Session, p: &Value) -> Result<Value> {
    let zoom_percent = match f64_p(p, "zoomPercent") {
        None => 12.0,
        Some(x) if x.is_finite() && (1.0..=25.0).contains(&x) => x,
        Some(x) => return Err(bad(PUNCH_CMD, format!("`zoomPercent` must be between 1 and 25, got {x}"))),
    };
    let min_gap = match f64_p(p, "minGapSeconds") {
        None => 8.0,
        Some(x) if x.is_finite() && (2.0..=120.0).contains(&x) => x,
        Some(x) => return Err(bad(PUNCH_CMD, format!("`minGapSeconds` must be between 2 and 120, got {x}"))),
    };
    let max_per_minute = match f64_p(p, "maxPerMinute") {
        None => 3usize,
        Some(x) if x.is_finite() && (1.0..=12.0).contains(&x) => x as usize,
        Some(x) => return Err(bad(PUNCH_CMD, format!("`maxPerMinute` must be between 1 and 12, got {x}"))),
    };
    let upper_third = match str_p(p, "anchor") {
        None | Some("center") => false,
        Some("upperThird") => true,
        Some(other) => return Err(bad(PUNCH_CMD, format!("`anchor` must be \"center\" or \"upperThird\", got \"{other}\""))),
    };
    let dry_run = bool_p(p, "dryRun").unwrap_or(false);
    let confirm: Option<Vec<(u64, f64)>> = match p.get("confirm") {
        None => None,
        Some(Value::Array(items)) => {
            let mut out = Vec::new();
            for it in items {
                let clip = it.get("clip").and_then(Value::as_u64).ok_or_else(|| bad(PUNCH_CMD, "`confirm` entries need a `clip` id"))?;
                let time = it.get("time").and_then(Value::as_f64).ok_or_else(|| bad(PUNCH_CMD, "`confirm` entries need a `time` in seconds"))?;
                out.push((clip, time));
            }
            Some(out)
        }
        Some(_) => return Err(bad(PUNCH_CMD, "`confirm` must be an array of {clip, time}")),
    };
    if !dry_run && confirm.is_none() {
        return Err(bad(PUNCH_CMD, "preview with `dryRun: true` first, then apply the accepted proposals via `confirm`"));
    }
    let (seq_id, seq_w, seq_h, targets) = collect(s, p, PUNCH_CMD, "Punch-In")?;
    let words = crate::transcript::sequence_words(s);
    if words.is_empty() {
        return Err(refuse("the sequence has no transcript; transcribe first so emphasis can be found in the words"));
    }
    let markers: Vec<(f64, f64)> =
        s.active_sequence().map(|q| q.markers.iter().map(|m| (secs(m.start), secs(m.start + m.duration))).collect()).unwrap_or_default();

    // Candidates per target, strongest first for the caps, then back into time order.
    let mut proposals: Vec<PunchProposal> = Vec::new();
    for t in &targets {
        let clip_start = secs(t.start);
        let clip_end = secs(t.start + t.duration);
        let mut cands: Vec<(f64, f64, String, f64, Vec<String>)> = Vec::new(); // (word start, word end, text, score, reasons)
        for w in &words {
            // The word must be heard through this clip: same media item, overlapping span,
            // and (when linked) through the linked audio partner.
            if w.item != t.item {
                continue;
            }
            let (ws, we) = (secs(w.start), secs(w.end));
            if we <= clip_start || ws >= clip_end {
                continue;
            }
            if w.confidence < UNCERTAIN_CONFIDENCE {
                continue; // uncertain word: never emphasized (§6)
            }
            let marked = markers.iter().any(|(ms, me)| ws < *me && we > *ms);
            if let Some((score, reasons)) = emphasis(&w.text, marked) {
                cands.push((ws, we, w.text.clone(), score, reasons));
            }
        }
        cands.sort_by(|a, b| b.3.total_cmp(&a.3).then(a.0.total_cmp(&b.0)));
        let mut accepted: Vec<(f64, f64, String, f64, Vec<String>)> = Vec::new();
        for c in cands {
            // Room to rise and return inside the clip.
            if c.0 - PUNCH_ANTICIPATION < clip_start + 0.05 || c.1 + PUNCH_HOLD + PUNCH_RETURN > clip_end - 0.05 {
                continue;
            }
            if accepted.iter().any(|a| (a.0 - c.0).abs() < min_gap) {
                continue;
            }
            let in_minute = accepted.iter().filter(|a| (a.0 - c.0).abs() < 60.0).count();
            if in_minute >= max_per_minute {
                continue;
            }
            accepted.push(c);
        }
        accepted.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (ws, we, text, score, reasons) in accepted {
            proposals.push(plan_punch(t, seq_w, seq_h, ws, we, text, score, reasons, zoom_percent, upper_third));
        }
    }
    proposals.sort_by(|a, b| a.time.total_cmp(&b.time).then(a.clip.0.cmp(&b.clip.0)));

    let mut applied = false;
    let mut accepted_count = 0usize;
    if let Some(confirm) = &confirm {
        // Match confirms to proposals; anything unknown refuses the whole apply.
        let mut chosen: Vec<&PunchProposal> = Vec::new();
        for (clip, time) in confirm {
            let Some(pr) = proposals.iter().find(|pr| pr.clip.0 == *clip && (pr.time - time).abs() < 0.01) else {
                return Err(refuse(format!("no punch-in proposal for clip {clip} at {time:.2}s; preview again and confirm from the current proposals")));
            };
            if !chosen.iter().any(|c| c.clip == pr.clip && (c.time - pr.time).abs() < 0.01) {
                chosen.push(pr);
            }
        }
        if !chosen.is_empty() {
            // Merge each clip's punches into one scale/position keyframe list.
            let mut writes: Vec<(ClipId, Vec<(Tick, f64)>, Vec<(Tick, (f64, f64))>)> = Vec::new();
            for t in &targets {
                let mine: Vec<&&PunchProposal> = chosen.iter().filter(|pr| pr.clip == t.clip).collect();
                if mine.is_empty() {
                    continue;
                }
                let mut scale_keys: Vec<(Tick, f64)> = mine.iter().flat_map(|pr| pr.scale_keys.iter().copied()).collect();
                let mut pos_keys: Vec<(Tick, (f64, f64))> = mine.iter().flat_map(|pr| pr.pos_keys.iter().copied()).collect();
                scale_keys.sort_by_key(|(t, _)| *t);
                pos_keys.sort_by_key(|(t, _)| *t);
                writes.push((t.clip, scale_keys, pos_keys));
            }
            accepted_count = chosen.len();
            apply_keys(s, seq_id, "Punch-In on Emphasis", writes)?;
            applied = true;
            s.toast(format!("Punch-In: {accepted_count} emphasis zoom(s) applied"));
        }
    }
    Ok(json!({
        "dryRun": dry_run,
        "applied": applied,
        "accepted": accepted_count,
        "proposals": proposals.iter().map(|pr| json!({
            "clip": pr.clip.0,
            "name": pr.name,
            "time": pr.time,
            "word": pr.word,
            "confidence": pr.confidence.min(0.99),
            "reasons": pr.reasons,
            "scaleKeys": pr.scale_keys.iter().map(|(t, v)| json!({"mediaTime": t.0, "scale": v})).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    }))
}

/// Keyframes for one punch: baseline → peak → hold → baseline, so the scale always returns
/// to exactly where it started. `upper_third` also shifts Position down a little at the peak
/// (clamped to the covered interval, so no edge is exposed) to keep the face high in frame.
#[allow(clippy::too_many_arguments)]
fn plan_punch(
    t: &Target,
    seq_w: u32,
    seq_h: u32,
    word_start: f64,
    word_end: f64,
    word: String,
    score: f64,
    reasons: Vec<String>,
    zoom_percent: f64,
    upper_third: bool,
) -> PunchProposal {
    let clip_start = secs(t.start);
    let rel = |seq_t: f64| t.media_at(seq_t - clip_start);
    let base = t.scale_pct;
    let peak = base * (1.0 + zoom_percent / 100.0);
    let t_rise = word_start - PUNCH_ANTICIPATION;
    let t_peak = t_rise + PUNCH_RISE;
    let t_hold = word_end + PUNCH_HOLD;
    let t_back = t_hold + PUNCH_RETURN;
    let scale_keys = vec![(rel(t_rise), base), (rel(t_peak), peak), (rel(t_hold), peak), (rel(t_back), base)];
    let pos_keys = if upper_third {
        let eff = t.eff(seq_w, seq_h, peak);
        let iy = cover_interval(seq_h as f64, t.src_h as f64, t.anchor.1, eff);
        // Shift down by a share of the zoom gain, never past the covered interval.
        let shift = (seq_h as f64 * (zoom_percent / 100.0) * 0.18).min((iy.1 - t.position.1).max(0.0));
        let shifted = (t.position.0, t.position.1 + shift);
        vec![(rel(t_rise), t.position), (rel(t_peak), shifted), (rel(t_hold), shifted), (rel(t_back), t.position)]
    } else {
        vec![(rel(t_rise), t.position)]
    };
    PunchProposal {
        clip: t.clip,
        name: t.name.clone(),
        time: word_start,
        word,
        confidence: (0.5 + score * 0.45).clamp(0.05, 0.95),
        reasons,
        scale_keys,
        pos_keys,
    }
}

#[cfg(test)]
mod tests;
