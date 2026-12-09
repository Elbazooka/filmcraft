//! Multi-format repurposing (`formats.propose`, spec §19), alternative edits
//! (`variants.propose`, spec §17) and the smart media asset manager
//! (`assets.list`, spec §20).
//!
//! All three are rule-based over measured project state, like the director and
//! the Shorts generator: no language model, no invented numbers, confidence
//! capped at 0.97 (§29), assisted mode only (§26) — preview with `dryRun: true`,
//! then generate accepted entries via `confirm`. Generated sequences are always
//! NEW independent sequences; the source sequence is never modified, and a
//! confirm batch folds into ONE grouped undo step (rolled back whole on
//! failure). The source stays the active sequence; generated sequences open in
//! tabs for review.
//!
//! §19 formats: 9:16 (Shorts/Reels/TikTok), 4:5, 1:1 and 16:9. Presenter clips
//! get Smart Reframe face tracking for the target aspect with an honest
//! centre-crop fallback (warning stated) when it cannot run; nested/graphic
//! clips are re-anchored proportionally and flagged unreframed. Caption tracks
//! move into each format's safe zone with its kinetic preset (9:16 uses
//! `shorts-highlight` + the Shorts safe zone; 4:5/1:1 use `arabic-highlight`
//! with a raised bottom margin; 16:9 keeps the existing caption style).
//! SFX/ambience tracks copy as-is. No music ever (§32): if the no-music guard
//! flags clips in the source, generation is refused with the clips named —
//! a copy must not propagate music into new sequences.
//!
//! §17 variants: Tight (auto-tier filler + long-pause cleanup, review words
//! kept), Hook-first (the strongest Shorts candidate segment moved to the
//! front, hook verbatim; reordering is flagged for the user's meaning review),
//! Calm (slow camera drift on stills, SFX/ambience lowered 6 dB, no punch-ins
//! added). Each variant carries a measured diff summary against the source.
//! Cinematic colour-pass variants are NOT faked here; colour work stays in the
//! existing Lumetri toolset (§15).
//!
//! §20 assets: read-only inventory of project media by type (video / audio /
//! image / synthesized SFX / graphic / sequence / subclip / adjustment), usage
//! across sequences, unused flag, missing/offline status (via `media.status`),
//! duplicate detection (same file path or same recorded identity), search by
//! name/path, and provenance — synthesized/original, generated, project-created,
//! or user-provided with licence explicitly "not recorded" (never invented).
//! Music-typed or music-named assets are flagged by the §32 guard heuristics.
//! Relinking stays with the existing `media.relink` / `media.autoRelink`
//! commands; this command points at them instead of duplicating them.

use std::collections::{BTreeMap, BTreeSet};

use filmcraft_media::MediaKind;
use filmcraft_project::{AudioType, CaptionSafeZone, ClipId, ItemId, ItemKind, Label, MediaRef, Param, ParamValue, Sequence, TrackItem};
use filmcraft_time::{TICKS_PER_SECOND, Tick};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, bool_p, has_seq, str_p};
use crate::graphic_templates::fold_undo;
use crate::{EngineError, Result, Session};

const MAX_CONFIDENCE: f64 = 0.97;

fn secs(t: Tick) -> f64 {
    t.0 as f64 / TICKS_PER_SECOND as f64
}
fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}
fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

// -------------------------------------------------------------------------------------------- §19 formats

struct Format {
    id: &'static str,
    label: &'static str,
    width: u32,
    height: u32,
    preset: &'static str,
    /// Kinetic caption preset for this format; `None` keeps the existing style.
    kinetic: Option<&'static str>,
    safe_zone: CaptionSafeZone,
    /// Caption bottom margin (fraction of frame height) for this format.
    caption_margin: Option<f32>,
    keep_out_bottom: f64,
    keep_out_right: f64,
}

const FORMATS: &[Format] = &[
    Format {
        id: "9:16",
        label: "Vertical 9:16 (Shorts / Reels / TikTok)",
        width: 1080,
        height: 1920,
        preset: "Vertical 1080x1920 (Shorts)",
        kinetic: Some("shorts-highlight"),
        safe_zone: CaptionSafeZone::Shorts,
        caption_margin: None,
        keep_out_bottom: 0.22,
        keep_out_right: 0.12,
    },
    Format {
        id: "4:5",
        label: "Portrait 4:5 (feed)",
        width: 1080,
        height: 1350,
        preset: "Portrait 1080x1350 (4:5)",
        kinetic: Some("arabic-highlight"),
        safe_zone: CaptionSafeZone::None,
        caption_margin: Some(0.14),
        keep_out_bottom: 0.15,
        keep_out_right: 0.0,
    },
    Format {
        id: "1:1",
        label: "Square 1:1 (feed)",
        width: 1080,
        height: 1080,
        preset: "Square 1080x1080 (1:1)",
        kinetic: Some("arabic-highlight"),
        safe_zone: CaptionSafeZone::None,
        caption_margin: Some(0.14),
        keep_out_bottom: 0.12,
        keep_out_right: 0.0,
    },
    Format {
        id: "16:9",
        label: "Widescreen 16:9 (YouTube)",
        width: 1920,
        height: 1080,
        preset: "Widescreen 1920x1080 (16:9)",
        kinetic: None,
        safe_zone: CaptionSafeZone::None,
        caption_margin: None,
        keep_out_bottom: 0.0,
        keep_out_right: 0.0,
    },
];

fn format_by_id(id: &str) -> Option<&'static Format> {
    FORMATS.iter().find(|f| f.id == id.trim())
}

/// Measured shape of the source sequence, shared by format/variant previews.
struct SourceShape {
    duration: Tick,
    presenter_clips: Vec<ClipId>,
    still_clips: Vec<ClipId>,
    unreframed_names: Vec<String>,
    video_clips: usize,
    audio_clips: usize,
    sfx_ambience_clips: usize,
    graphic_clips: usize,
    caption_tracks: usize,
    captions: usize,
    word_timed_captions: usize,
}

fn source_shape(s: &Session, q: &Sequence) -> SourceShape {
    let mut shape = SourceShape {
        duration: q.duration(),
        presenter_clips: Vec::new(),
        still_clips: Vec::new(),
        unreframed_names: Vec::new(),
        video_clips: 0,
        audio_clips: 0,
        sfx_ambience_clips: 0,
        graphic_clips: 0,
        caption_tracks: q.caption_tracks.len(),
        captions: 0,
        word_timed_captions: 0,
    };
    for track in &q.video_tracks {
        for it in &track.items {
            if !it.enabled {
                continue;
            }
            shape.video_clips += 1;
            if it.graphic.is_some() {
                shape.graphic_clips += 1;
                shape.unreframed_names.push(it.name.clone());
                continue;
            }
            match s.project.resolve_media(it.item).map(|(_, m, _)| m.info.kind) {
                Some(MediaKind::Movie) => {
                    if !it.reverse && it.frame_hold.is_none() {
                        shape.presenter_clips.push(it.id);
                    }
                }
                Some(MediaKind::Still) | Some(MediaKind::ImageSequence) | Some(MediaKind::Synthetic) => {
                    shape.still_clips.push(it.id);
                }
                _ => shape.unreframed_names.push(it.name.clone()),
            }
        }
    }
    for track in &q.audio_tracks {
        for it in &track.items {
            if !it.enabled {
                continue;
            }
            shape.audio_clips += 1;
            if it.essential.as_ref().is_some_and(|e| matches!(e.kind, AudioType::Sfx | AudioType::Ambience)) {
                shape.sfx_ambience_clips += 1;
            }
        }
    }
    for track in &q.caption_tracks {
        shape.captions += track.captions.len();
        shape.word_timed_captions += track.captions.iter().filter(|c| !c.words.is_empty()).count();
    }
    shape
}

fn format_preview(q: &Sequence, shape: &SourceShape, f: &Format, music_count: usize) -> Value {
    let src_aspect = q.settings.width as f64 / q.settings.height.max(1) as f64;
    let dst_aspect = f.width as f64 / f.height as f64;
    let same_aspect = (src_aspect - dst_aspect).abs() < 0.01;
    let mut reasons: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    if same_aspect {
        reasons.push(format!("source is already {} ({}×{}) — this makes an independent copy at the same aspect", f.id, q.settings.width, q.settings.height));
    } else {
        reasons.push(format!("reframe {}×{} → {}×{} ({})", q.settings.width, q.settings.height, f.width, f.height, f.id));
    }
    if !shape.presenter_clips.is_empty() {
        reasons.push(format!(
            "{} presenter clip(s) get Smart Reframe face tracking for {}, centre-crop fallback with a warning if no face track is found",
            shape.presenter_clips.len(),
            f.id
        ));
    }
    if !shape.still_clips.is_empty() {
        reasons.push(format!("{} still/image clip(s) centre-cropped to cover the {} frame", shape.still_clips.len(), f.id));
    }
    if !shape.unreframed_names.is_empty() {
        warnings.push(format!(
            "{} nested/graphic clip(s) cannot be face-tracked; re-anchored proportionally and left unreframed: {}",
            shape.unreframed_names.len(),
            shape.unreframed_names.iter().take(6).cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    if shape.caption_tracks > 0 {
        match f.kinetic {
            Some(preset) => reasons.push(format!(
                "{} caption track(s), {} caption(s): kinetic preset «{preset}»{}",
                shape.caption_tracks,
                shape.captions,
                if f.safe_zone == CaptionSafeZone::Shorts {
                    " in the Shorts safe zone (above description + action rail)"
                } else {
                    " with a raised bottom margin"
                }
            )),
            None => reasons.push(format!("{} caption track(s) keep their existing style at 16:9", shape.caption_tracks)),
        }
        if shape.word_timed_captions < shape.captions {
            warnings.push(format!(
                "{} of {} caption(s) have no word timings and will not animate kinetically",
                shape.captions - shape.word_timed_captions,
                shape.captions
            ));
        }
    }
    if shape.sfx_ambience_clips > 0 {
        reasons.push(format!("{} SFX/ambience clip(s) copied as-is (no music is added or touched)", shape.sfx_ambience_clips));
    }
    if music_count > 0 {
        warnings.push(format!(
            "no-music guard (§32) flags {music_count} clip(s) in the source; generation is refused until they are removed or retyped — a copy must not propagate music"
        ));
    }
    let unreframed_share = if shape.video_clips == 0 { 0.0 } else { shape.unreframed_names.len() as f64 / shape.video_clips as f64 };
    let confidence = if same_aspect { 0.97 } else { (0.92 - 0.25 * unreframed_share).clamp(0.5, MAX_CONFIDENCE) };
    json!({
        "id": format!("format:{}", f.id),
        "format": f.id,
        "label": f.label,
        "width": f.width,
        "height": f.height,
        "start": 0,
        "end": round3(secs(shape.duration)),
        "startTicks": 0,
        "endTicks": shape.duration.0,
        "durationSeconds": round1(secs(shape.duration)),
        "alreadyThisAspect": same_aspect,
        "presenterClips": shape.presenter_clips.len(),
        "stillClips": shape.still_clips.len(),
        "unreframedClips": shape.unreframed_names.len(),
        "captionTracks": shape.caption_tracks,
        "kineticPreset": f.kinetic,
        "safeZone": f.safe_zone.name(),
        "confidence": round3(confidence.min(MAX_CONFIDENCE)),
        "reasons": reasons,
        "warnings": warnings,
    })
}

/// Centre-crop fallback: scale a video clip to cover `w×h`, centred. Returns
/// false when the clip has no resolvable video stream (nested/graphic/audio).
fn centre_crop(p: &filmcraft_project::Project, it: &mut TrackItem, w: u32, h: u32) -> bool {
    let Some((_, media, _)) = p.resolve_media(it.item) else { return false };
    let Some(v) = &media.info.video else { return false };
    if v.width == 0 || v.height == 0 {
        return false;
    }
    let (sw, sh) = (v.width as f64, v.height as f64);
    if ((sw / sh) - (w as f64 / h as f64)).abs() < 0.01 {
        return true; // already the target aspect
    }
    let fit = if it.scale_to_frame { (w as f64 / sw).min(h as f64 / sh) } else { 1.0 };
    let cover = (w as f64 / sw).max(h as f64 / sh) / fit.max(1e-9);
    if it.effect("motion").is_none() {
        if let Some(def) = filmcraft_project::find_effect("motion") {
            it.effects.insert(0, def.instance());
        }
    }
    let Some(motion) = it.effect_mut("motion") else { return false };
    motion.enabled = true;
    if let Some(scale) = motion.param_mut("scale") {
        *scale = Param::new(ParamValue::Float(cover * 100.0));
    }
    if let Some(uniform) = motion.param_mut("uniform_scale") {
        *uniform = Param::new(ParamValue::Bool(true));
    }
    if let Some(position) = motion.param_mut("position") {
        *position = Param::new(ParamValue::Vec2(filmcraft_geom::Vec2::new(w as f64 / 2.0, h as f64 / 2.0)));
    }
    true
}

/// Re-anchor a graphic/nested clip's Motion position from the source frame to
/// the target frame proportionally (static value and every keyframe), then
/// clamp it out of the 9:16 occlusion zones. Returns true when a position was
/// adjusted; `clamped` reports a safe-zone clamp.
fn reanchor(it: &mut TrackItem, src: (u32, u32), dst: (u32, u32), clamp_safe_zone: bool) -> (bool, bool) {
    let Some(motion) = it.effect_mut("motion") else { return (false, false) };
    let Some(position) = motion.param_mut("position") else { return (false, false) };
    let (sx, sy) = (dst.0 as f64 / src.0.max(1) as f64, dst.1 as f64 / src.1.max(1) as f64);
    let mut adjusted = false;
    let mut clamped = false;
    let mut map = |v: &mut ParamValue| {
        if let ParamValue::Vec2(p) = v {
            if p.x.is_finite() && p.y.is_finite() {
                p.x *= sx;
                p.y *= sy;
                adjusted = true;
                if clamp_safe_zone {
                    // Shorts/Reels/TikTok occlude the bottom description block
                    // and the right action rail.
                    let max_x = dst.0 as f64 * 0.86;
                    let max_y = dst.1 as f64 * 0.76;
                    if p.x > max_x {
                        p.x = max_x;
                        clamped = true;
                    }
                    if p.y > max_y {
                        p.y = max_y;
                        clamped = true;
                    }
                }
            }
        }
    };
    map(&mut position.value);
    for kf in &mut position.keyframes {
        map(&mut kf.value);
    }
    (adjusted, clamped)
}

/// Clone the source sequence into a new independent sequence, unlocked, with
/// fresh ids. `prepare` edits the clone (inside the project edit, so media
/// resolution works) and returns (presenter clip ids after reassign, warnings,
/// extra diff lines). The source is never touched.
fn clone_sequence(
    s: &mut Session,
    source_id: ItemId,
    name: String,
    label: &str,
    prepare: impl FnOnce(&filmcraft_project::Project, &mut Sequence) -> (Vec<ClipId>, Vec<String>, Vec<String>),
) -> Result<(ItemId, Vec<ClipId>, Vec<String>, Vec<String>)> {
    let source = s.project.sequence(source_id).cloned().ok_or(EngineError::NoSequence)?;
    s.edit(label, move |p, state| {
        let mut seq: Sequence = source.clone();
        seq.mark_in = None;
        seq.mark_out = None;
        seq.work_area = None;
        seq.multicam = None;
        seq.merged = None;
        seq.split = Default::default();
        for track in seq.video_tracks.iter_mut().chain(seq.audio_tracks.iter_mut()) {
            track.locked = false; // the copy is a new sequence; source locks stay on the source
        }
        for track in &mut seq.caption_tracks {
            track.locked = false;
        }
        let (_, warnings, diff) = prepare(p, &mut seq);
        seq.reassign_ids(&mut || p.alloc_id());
        // Presenter ids changed under reassign; collect them again from the copy.
        let mut presenter: Vec<ClipId> = Vec::new();
        for track in &seq.video_tracks {
            for it in &track.items {
                if it.enabled
                    && it.graphic.is_none()
                    && !it.reverse
                    && it.frame_hold.is_none()
                    && p.resolve_media(it.item).is_some_and(|(_, m, _)| m.info.kind == MediaKind::Movie && m.info.video.is_some())
                {
                    presenter.push(it.id);
                }
            }
        }
        seq.check().map_err(EngineError::Other)?;
        let id = p.add_item(&name, Label::Forest, ItemKind::Sequence(std::sync::Arc::new(seq)), None);
        state.active_sequence = Some(id);
        if !state.open_sequences.contains(&id) {
            state.open_sequences.push(id);
        }
        state.selection.clear();
        state.caption_selection.clear();
        Ok((id, presenter, warnings, diff))
    })
}

fn generate_format(s: &mut Session, source_id: ItemId, source_name: &str, f: &Format) -> Result<Value> {
    let name = format!("{source_name} — {} ({}×{})", f.id, f.width, f.height);
    let (seq_id, presenter, mut warnings, mut diff) = clone_sequence(s, source_id, name, "Multi-Format: Generate", |p, seq| {
        let src_dims = (seq.settings.width, seq.settings.height);
        seq.settings.width = f.width;
        seq.settings.height = f.height;
        seq.settings.par = (1, 1);
        seq.settings.preset = f.preset.into();
        let mut cropped = 0usize;
        let mut reanchored = 0usize;
        let mut clamped = 0usize;
        let mut warnings: Vec<String> = Vec::new();
        for track in seq.video_tracks.iter_mut() {
            for it in track.items.iter_mut() {
                if !it.enabled {
                    continue;
                }
                if it.graphic.is_some() {
                    let (adjusted, was_clamped) = reanchor(it, src_dims, (f.width, f.height), f.id == "9:16");
                    if adjusted {
                        reanchored += 1;
                    }
                    if was_clamped {
                        clamped += 1;
                        warnings.push(format!("«{}» sat in the 9:16 occlusion zone; clamped into the safe area — check its placement", it.name));
                    }
                    continue;
                }
                match p.resolve_media(it.item).map(|(_, m, _)| m.info.kind) {
                    Some(MediaKind::Movie) | Some(MediaKind::Still) | Some(MediaKind::ImageSequence) | Some(MediaKind::Synthetic) => {
                        if centre_crop(p, it, f.width, f.height) {
                            cropped += 1;
                        } else {
                            warnings.push(format!("«{}» could not be centre-cropped (no video stream resolved)", it.name));
                        }
                    }
                    _ => {
                        let (adjusted, _) = reanchor(it, src_dims, (f.width, f.height), f.id == "9:16");
                        if adjusted {
                            reanchored += 1;
                        }
                        warnings.push(format!("«{}» is nested — re-anchored proportionally, left unreframed", it.name));
                    }
                }
            }
        }
        let mut captions_adjusted = 0usize;
        if let Some(preset_name) = f.kinetic {
            for track in &mut seq.caption_tracks {
                if let Some(preset) = filmcraft_project::kinetic_preset(preset_name) {
                    track.style.kinetic = preset.kinetic;
                    track.style.kinetic.safe_zone = f.safe_zone;
                    if let Some(font) = preset.font {
                        track.style.font = font.into();
                    }
                    if let Some(size) = preset.size {
                        track.style.size = size;
                    }
                }
                if let Some(margin) = f.caption_margin {
                    track.style.margin = margin;
                }
                captions_adjusted += 1;
            }
        }
        let mut diff = vec![format!("frame {}×{} → {}×{} ({})", src_dims.0, src_dims.1, f.width, f.height, f.id)];
        if cropped > 0 {
            diff.push(format!("{cropped} video clip(s) centre-cropped to cover (Smart Reframe overwrites presenter clips when it can run)"));
        }
        if reanchored > 0 {
            diff.push(format!("{reanchored} graphic/nested clip(s) re-anchored proportionally"));
        }
        if clamped > 0 {
            diff.push(format!("{clamped} graphic clip(s) clamped out of the 9:16 occlusion zone"));
        }
        if captions_adjusted > 0 {
            diff.push(format!("{captions_adjusted} caption track(s) moved to the {} safe zone / kinetic preset", f.id));
        }
        (Vec::new(), warnings, diff)
    })?;

    // The generated sequence is active now; Smart Reframe runs on it and folds
    // into the batch's single undo step (see formats_cmd).
    let mut reframed = false;
    if presenter.is_empty() {
        warnings.push("no presenter clip to face-track — centre-crop fallback kept".into());
    } else {
        let payload = json!({
            "clips": presenter.iter().map(|c| c.0).collect::<Vec<_>>(),
            "aspect": f.id,
            "subject": "auto",
            "keepOutBottom": f.keep_out_bottom,
            "keepOutRight": f.keep_out_right,
            "wait": true,
        });
        match s.execute("clip.smartReframe", payload) {
            Ok(r) => {
                reframed = r["applied"].as_bool().unwrap_or(false) || r["clips"].as_array().is_some_and(|c| !c.is_empty());
                if reframed {
                    diff.push(format!("{} presenter clip(s) face-tracked for {}", presenter.len(), f.id));
                } else {
                    warnings.push("Smart Reframe found no face track — centre-crop fallback kept".into());
                }
            }
            Err(e) => warnings.push(format!("Smart Reframe could not run ({e}) — centre-crop fallback kept")),
        }
    }
    let (w, h, dur) = s.project.sequence(seq_id).map(|q| (q.settings.width, q.settings.height, secs(q.duration()))).unwrap_or((f.width, f.height, 0.0));
    Ok(json!({
        "id": format!("format:{}", f.id),
        "format": f.id,
        "sequence": seq_id.0,
        "name": s.project.item(seq_id).map(|i| i.name.clone()).unwrap_or_default(),
        "width": w,
        "height": h,
        "durationSeconds": round1(dur),
        "kineticPreset": f.kinetic,
        "safeZone": f.safe_zone.name(),
        "reframed": reframed,
        "diff": diff,
        "warnings": warnings,
    }))
}

fn formats_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "formats.propose";
    let dry_run = bool_p(p, "dryRun").unwrap_or(false);
    let confirm = p.get("confirm").and_then(Value::as_array).cloned();
    if !dry_run && confirm.is_none() {
        return Err(bad(CMD, "preview with `dryRun: true` first, then generate accepted formats via `confirm` (assisted mode: nothing auto-generates)"));
    }
    let source_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let source = s.project.sequence(source_id).cloned().ok_or(EngineError::NoSequence)?;
    let source_name = s.project.item(source_id).map(|i| i.name.clone()).unwrap_or_default();
    let shape = source_shape(s, &source);
    let violations = crate::proposal_backbone::music_violations(s);
    let previews: Vec<Value> = FORMATS.iter().map(|f| format_preview(&source, &shape, f, violations.len())).collect();

    let mut generated: Vec<Value> = Vec::new();
    if let Some(confirm) = &confirm {
        // Resolve every confirm first: an unknown format refuses the whole batch.
        let mut batch: Vec<&'static Format> = Vec::new();
        for entry in confirm {
            let raw = entry
                .get("format")
                .and_then(Value::as_str)
                .or_else(|| entry.get("id").and_then(Value::as_str).map(|id| id.strip_prefix("format:").unwrap_or(id)))
                .ok_or_else(|| bad(CMD, "`confirm` entries need a `format` (\"9:16\"|\"4:5\"|\"1:1\"|\"16:9\") or an `id` from the preview"))?;
            let Some(f) = format_by_id(raw) else {
                return Err(bad(CMD, format!("unknown format `{raw}` (use \"9:16\", \"4:5\", \"1:1\" or \"16:9\")")));
            };
            if !batch.iter().any(|b| b.id == f.id) {
                batch.push(f);
            }
        }
        if !batch.is_empty() && !violations.is_empty() {
            let names: Vec<String> = violations.iter().map(|v| format!("«{}» on «{}»", v.clip_name, v.track_name)).collect();
            return Err(bad(
                CMD,
                format!(
                    "no-music guard (§32) flags {} clip(s) in the source ({}); generation refused so music is not propagated into new sequences — remove or retype them first (SFX/ambience only)",
                    violations.len(),
                    names.join(", ")
                ),
            ));
        }
        if !batch.is_empty() {
            let before = s.history.undo.len();
            for f in &batch {
                match generate_format(s, source_id, &source_name, f) {
                    Ok(v) => generated.push(v),
                    Err(e) => {
                        fold_undo(s, before, "Multi-Format: Generate");
                        if s.history.undo.len() > before {
                            let _ = s.execute("edit.undo", json!({}));
                        }
                        s.state.active_sequence = Some(source_id);
                        return Err(bad(CMD, format!("format `{}` failed and the batch was rolled back: {e}", f.id)));
                    }
                }
            }
            fold_undo(s, before, "Multi-Format: Generate");
            s.state.active_sequence = Some(source_id);
            s.toast(format!("Multi-format: {} independent sequence(s) generated (one undo step)", generated.len()));
        }
    }
    Ok(json!({
        "dryRun": dry_run,
        "mode": "assisted",
        "engine": "rule-based",
        "note": "Rule-based multi-format repurposing v1 (spec §19): each accepted format becomes a NEW independent sequence (Smart Reframe face tracking with centre-crop fallback, captions in the format safe zone, graphics re-anchored, SFX/ambience copied); the source sequence is never modified and stays active. No music ever (§32): generation is refused while the guard flags source clips. Confidence is a heuristic over measured clip shapes, capped at 0.97.",
        "source": {"sequence": source_id.0, "name": source_name, "width": source.settings.width, "height": source.settings.height, "durationSeconds": round1(secs(shape.duration))},
        "musicGuard": {"count": violations.len(), "violations": violations.iter().map(|v| v.json()).collect::<Vec<_>>()},
        "generated": generated.len(),
        "generatedFormats": generated,
        "formats": previews,
    }))
}

// -------------------------------------------------------------------------------------------- §17 variants

/// Clip one track item to the window `[win_start, win_end)` and shift it by
/// `offset`. `None` when the item does not overlap the window.
fn clip_item_to(it: &TrackItem, win_start: Tick, win_end: Tick, offset: Tick) -> Option<TrackItem> {
    if it.end() <= win_start || it.start >= win_end || it.duration <= Tick::ZERO {
        return None;
    }
    let mut out = it.clone();
    let head = (win_start - it.start).max(Tick::ZERO);
    let tail = (it.end() - win_end).max(Tick::ZERO);
    let speed = it.speed.abs().max(0.01);
    if head > Tick::ZERO && !it.reverse && it.frame_hold.is_none() {
        out.source_in += Tick((head.0 as f64 * speed).round() as i64);
    }
    if tail > Tick::ZERO && it.reverse && it.frame_hold.is_none() {
        out.source_in += Tick((tail.0 as f64 * speed).round() as i64);
    }
    out.start = it.start.max(win_start) + offset;
    out.duration = it.duration - head - tail;
    if out.duration <= Tick::ZERO {
        return None;
    }
    out.markers.retain(|m| m.start >= win_start && m.start < win_end);
    for m in &mut out.markers {
        m.start += offset;
    }
    Some(out)
}

/// Move the range `[seg_start, seg_end)` to the front of the sequence: the
/// segment and everything before it swap places; everything after the segment
/// keeps its absolute times, so total duration is unchanged. Items and
/// captions spanning a boundary are split; transitions crossing a boundary
/// are dropped (counted in the returned warnings).
fn move_range_to_front(seq: &mut Sequence, seg_start: Tick, seg_end: Tick) -> Vec<String> {
    let seg_dur = seg_end - seg_start;
    let total = seq.duration();
    // (window, offset) per region in new order: segment, before, after.
    let regions = [(seg_start, seg_end, -seg_start), (Tick::ZERO, seg_start, seg_dur), (seg_end, total.max(seg_end), Tick::ZERO)];
    let mut warnings: Vec<String> = Vec::new();
    let mut dropped_transitions = 0usize;
    let mut split_captions = 0usize;
    for track in seq.video_tracks.iter_mut().chain(seq.audio_tracks.iter_mut()) {
        let old_items = std::mem::take(&mut track.items);
        let old_transitions = std::mem::take(&mut track.transitions);
        let mut items: Vec<TrackItem> = Vec::new();
        // Map an original clip id to its piece ids per region, for transitions.
        let mut pieces: BTreeMap<ClipId, Vec<(usize, ClipId)>> = BTreeMap::new();
        for it in &old_items {
            let mut made: Vec<(usize, TrackItem)> = Vec::new();
            for (ri, (ws, we, offset)) in regions.iter().enumerate() {
                if let Some(piece) = clip_item_to(it, *ws, *we, *offset) {
                    made.push((ri, piece));
                }
            }
            let split = made.len() > 1;
            for (ri, mut piece) in made {
                if split {
                    // Pieces of a split clip must not stay linked/grouped with
                    // pieces in another region.
                    piece.link = None;
                    piece.group = None;
                    piece.id = ClipId(piece.id.0.wrapping_add(1 + ri as u64 * 1_000_003));
                }
                pieces.entry(it.id).or_default().push((ri, piece.id));
                items.push(piece);
            }
        }
        items.sort_by_key(|it| it.start);
        track.items = items;
        for t in old_transitions {
            let region_of = |time: Tick| -> Option<usize> { regions.iter().position(|(ws, we, _)| time >= *ws && time < *we) };
            let Some(ri) = region_of(t.start) else {
                dropped_transitions += 1;
                continue;
            };
            let remap = |id: Option<ClipId>| -> Option<Option<ClipId>> {
                match id {
                    None => Some(None),
                    Some(cid) => pieces.get(&cid).and_then(|ps| ps.iter().find(|(r, _)| *r == ri).map(|(_, pid)| Some(*pid))),
                }
            };
            match (remap(t.from), remap(t.to)) {
                (Some(from), Some(to)) => {
                    let mut t = t;
                    t.from = from;
                    t.to = to;
                    t.start += regions[ri].2;
                    track.transitions.push(t);
                }
                _ => dropped_transitions += 1,
            }
        }
    }
    for track in &mut seq.caption_tracks {
        let old = std::mem::take(&mut track.captions);
        let mut captions = Vec::new();
        for cap in &old {
            let mut made = 0usize;
            for (ws, we, offset) in &regions {
                let start = cap.start.max(*ws);
                let end = (cap.start + cap.duration).min(*we);
                if end > start {
                    let mut piece = cap.clone();
                    piece.start = start + *offset;
                    piece.duration = end - start;
                    captions.push(piece);
                    made += 1;
                }
            }
            if made > 1 {
                split_captions += 1;
            }
        }
        captions.sort_by_key(|c| c.start);
        track.captions = captions;
    }
    for m in &mut seq.markers {
        if m.start >= seg_start && m.start < seg_end {
            m.start -= seg_start;
        } else if m.start < seg_start {
            m.start += seg_dur;
        }
    }
    if dropped_transitions > 0 {
        warnings.push(format!("{dropped_transitions} transition(s) crossed the moved segment boundary and were dropped in the variant"));
    }
    if split_captions > 0 {
        warnings.push(format!("{split_captions} caption(s) spanned a boundary and were split (full text kept in each piece) — review them"));
    }
    warnings
}

struct VariantPlan {
    id: &'static str,
    label: &'static str,
    available: bool,
    unavailable_reason: Option<String>,
    confidence: f64,
    risk: &'static str,
    reasons: Vec<String>,
    planned_changes: Vec<String>,
    warnings: Vec<String>,
    evidence: String,
    /// Hook-first segment (start, end, verbatim hook).
    hook_segment: Option<(Tick, Tick, String)>,
}

impl VariantPlan {
    fn json(&self, duration: Tick) -> Value {
        json!({
            "id": self.id,
            "label": self.label,
            "available": self.available,
            "unavailableReason": self.unavailable_reason,
            "start": 0,
            "end": round3(secs(duration)),
            "startTicks": 0,
            "endTicks": duration.0,
            "confidence": round3(self.confidence.min(MAX_CONFIDENCE)),
            "risk": self.risk,
            "evidence": self.evidence,
            "reasons": self.reasons,
            "plannedChanges": self.planned_changes,
            "warnings": self.warnings,
        })
    }
}

fn variant_plans(s: &mut Session, shape: &SourceShape) -> Vec<VariantPlan> {
    let words = crate::transcript::sequence_words(s);
    let mut plans: Vec<VariantPlan> = Vec::new();

    // Tight: measured filler/pause cleanup proposal.
    let (filler_auto, filler_review) = if words.is_empty() {
        (0, 0)
    } else {
        match s.execute("transcript.removeFillers", json!({"dryRun": true})) {
            Ok(r) => (r["auto"].as_u64().unwrap_or(0) as usize, r["review"].as_u64().unwrap_or(0) as usize),
            Err(_) => (0, 0),
        }
    };
    let long_pauses = words.windows(2).filter(|p| secs(p[1].start - p[0].end) > 1.2).count();
    let tight_changes = filler_auto + long_pauses;
    plans.push(VariantPlan {
        id: "tight",
        label: "Tight (fast-paced cleanup)",
        available: tight_changes > 0,
        unavailable_reason: if tight_changes > 0 {
            None
        } else if words.is_empty() {
            Some("no transcript — transcribe first so fillers and pauses can be measured".into())
        } else {
            Some("no auto-tier fillers or long pauses measured — the edit is already tight".into())
        },
        confidence: (0.75 + 0.05 * tight_changes.min(4) as f64).min(0.95),
        risk: "medium",
        reasons: vec!["same edit, cleaned: hesitation fillers and long pauses removed, nothing else moved".into()],
        planned_changes: vec![
            format!("remove {filler_auto} auto-tier filler word(s) (hesitations only)"),
            format!("{filler_review} review-tier word(s) kept — meaningful words are never auto-deleted"),
            format!("tighten {long_pauses} long pause(s) (>1.2s) to 0.15s"),
        ],
        warnings: Vec::new(),
        evidence: format!("{filler_auto} auto filler(s), {filler_review} review word(s), {long_pauses} long pause(s) measured in the transcript"),
        hook_segment: None,
    });

    // Hook-first: strongest later Shorts candidate moved to the front. A
    // candidate that already opens the video, or spans most of it, is not a
    // hook segment — the best segment starting at/after 2 s and covering at
    // most 60% of the sequence wins.
    let candidates = if words.is_empty() { Vec::new() } else { crate::shorts::analyse(&words, &crate::shorts::Opts { target: 30.0, max: 8 }) };
    let seq_dur = secs(shape.duration).max(1.0);
    let best = candidates
        .iter()
        .filter(|c| secs(c.start) >= 2.0 && secs(c.end - c.start) <= 0.6 * seq_dur)
        .max_by(|a, b| a.confidence.partial_cmp(&b.confidence).unwrap_or(std::cmp::Ordering::Equal))
        .cloned()
        .or_else(|| candidates.into_iter().max_by(|a, b| a.confidence.partial_cmp(&b.confidence).unwrap_or(std::cmp::Ordering::Equal)));
    let (hook_available, hook_reason, hook_segment, hook_confidence, hook_evidence) = match &best {
        None => (
            false,
            Some(if words.is_empty() {
                "no transcript — transcribe first so a hook segment can be scored".into()
            } else {
                "no complete-thought hook segment scored high enough".into()
            }),
            None,
            0.5,
            "no hook candidate".to_string(),
        ),
        Some(c) if secs(c.start) < 2.0 => {
            (false, Some("the strongest segment already opens the video".into()), None, c.confidence, format!("«{}» at {:.1}s", c.hook, secs(c.start)))
        }
        Some(c) => (
            true,
            None,
            Some((c.start, c.end, c.hook.clone())),
            c.confidence,
            format!("«{}» at {:.1}s, {:.0}s segment", c.hook, secs(c.start), secs(c.end - c.start)),
        ),
    };
    plans.push(VariantPlan {
        id: "hookFirst",
        label: "Hook-first (strongest segment opens)",
        available: hook_available,
        unavailable_reason: hook_reason,
        confidence: hook_confidence,
        risk: "high",
        reasons: vec!["opens on the strongest complete-thought segment (Shorts scoring: hook, completeness, ending, retention)".into()],
        planned_changes: match &hook_segment {
            Some((start, end, hook)) => vec![
                format!("move the {:.0}s segment at {:.1}s to the front; everything before it follows", secs(*end - *start), secs(*start)),
                format!("opening hook, verbatim from the segment: «{hook}»"),
                "total duration unchanged; captions and markers move with their clips".into(),
            ],
            None => Vec::new(),
        },
        warnings: vec![
            "reordering changes narrative order: review that the moved segment does not mislead or break meaning/context before publishing (§32)".into(),
        ],
        evidence: hook_evidence,
        hook_segment,
    });

    // Calm: slow drift on stills, SFX/ambience lowered, no punch-ins added.
    let calm_changes = shape.still_clips.len() + shape.sfx_ambience_clips;
    plans.push(VariantPlan {
        id: "calm",
        label: "Calm (minimal / documentary)",
        available: calm_changes > 0,
        unavailable_reason: if calm_changes > 0 {
            None
        } else {
            Some("no still clips to drift and no SFX/ambience clips to lower — nothing for a calm pass to change".into())
        },
        confidence: 0.85,
        risk: "low",
        reasons: vec!["gentler presentation: slow camera drift on stills, quieter SFX/ambience, no punch-ins added".into()],
        planned_changes: vec![
            format!("slow camera drift (4% zoom) on {} still clip(s) without existing animated motion", shape.still_clips.len()),
            format!("lower {} SFX/ambience clip(s) by 6 dB", shape.sfx_ambience_clips),
            "narration, captions and edit points untouched".into(),
        ],
        warnings: Vec::new(),
        evidence: format!("{} still clip(s), {} SFX/ambience clip(s) in the source", shape.still_clips.len(), shape.sfx_ambience_clips),
        hook_segment: None,
    });
    plans
}

fn generate_variant(s: &mut Session, source_id: ItemId, source_name: &str, plan: &VariantPlan, source_duration: Tick) -> Result<Value> {
    let name = format!("{source_name} — {}", plan.label.split(" (").next().unwrap_or(plan.label));
    let hook_segment = plan.hook_segment.clone();
    let variant_id = plan.id;
    let (seq_id, _presenter, mut warnings, mut diff) = clone_sequence(s, source_id, name, "Alternative Edit: Generate", |_p, seq| {
        let mut warnings: Vec<String> = Vec::new();
        let mut diff: Vec<String> = Vec::new();
        match variant_id {
            "hookFirst" => {
                if let Some((start, end, hook)) = &hook_segment {
                    warnings.extend(move_range_to_front(seq, *start, *end));
                    diff.push(format!("segment at {:.1}s ({:.0}s) moved to the front; hook «{hook}»", secs(*start), secs(*end - *start)));
                    diff.push("everything before the segment follows it; the rest keeps its absolute times".into());
                }
            }
            "calm" => {
                let mut lowered = 0usize;
                for track in seq.audio_tracks.iter_mut() {
                    for it in track.items.iter_mut() {
                        if it.enabled && it.essential.as_ref().is_some_and(|e| matches!(e.kind, AudioType::Sfx | AudioType::Ambience)) {
                            it.gain_db = (it.gain_db - 6.0).max(-60.0);
                            lowered += 1;
                        }
                    }
                }
                if lowered > 0 {
                    diff.push(format!("{lowered} SFX/ambience clip(s) lowered by 6 dB"));
                }
            }
            _ => {}
        }
        (Vec::new(), warnings, diff)
    })?;

    // Strategy commands run on the variant (active now) and fold into the
    // batch's single undo step (see variants_cmd).
    match plan.id {
        "tight" => {
            match s.execute("transcript.removeFillers", json!({})) {
                Ok(r) => diff.push(format!(
                    "removed {} auto-tier filler word(s); {} review word(s) kept",
                    r["removed"].as_u64().unwrap_or(0),
                    r["reviewKept"].as_u64().unwrap_or(0)
                )),
                Err(e) => warnings.push(format!("filler cleanup was not applied: {e}")),
            }
            match s.execute("transcript.removePauses", json!({"minSeconds": 1.2, "keepSeconds": 0.15})) {
                Ok(r) => {
                    diff.push(format!("tightened {} long pause(s), {:.1}s removed", r["removed"].as_u64().unwrap_or(0), r["seconds"].as_f64().unwrap_or(0.0)))
                }
                Err(e) => warnings.push(format!("pause tightening was not applied: {e}")),
            }
        }
        "calm" => {
            let stills: Vec<u64> = s
                .project
                .sequence(seq_id)
                .map(|q| {
                    q.video_tracks
                        .iter()
                        .flat_map(|t| &t.items)
                        .filter(|it| {
                            it.enabled
                                && it.graphic.is_none()
                                && s.project
                                    .resolve_media(it.item)
                                    .is_some_and(|(_, m, _)| matches!(m.info.kind, MediaKind::Still | MediaKind::ImageSequence | MediaKind::Synthetic))
                        })
                        .map(|it| it.id.0)
                        .collect()
                })
                .unwrap_or_default();
            if !stills.is_empty() {
                match s.execute("clip.cameraDrift", json!({"clips": stills, "preset": "zoomIn", "zoomPercent": 4.0, "panPercent": 30.0})) {
                    Ok(r) => {
                        let applied = r["clips"].as_array().map_or(0, |c| c.len());
                        diff.push(format!("slow camera drift on {applied} still clip(s)"));
                        for w in r["warnings"].as_array().into_iter().flatten() {
                            if let Some(w) = w.as_str() {
                                warnings.push(w.to_string());
                            }
                        }
                    }
                    Err(e) => warnings.push(format!("camera drift was not applied: {e}")),
                }
            }
            diff.push("no punch-ins added; narration and captions untouched".into());
        }
        "hookFirst" => {
            warnings.push("reordering changes narrative order: review meaning/context before publishing (§32)".into());
        }
        _ => {}
    }
    let dur_after = s.project.sequence(seq_id).map(|q| secs(q.duration())).unwrap_or(0.0);
    diff.push(format!("duration {:.1}s → {:.1}s", secs(source_duration), dur_after));
    Ok(json!({
        "id": plan.id,
        "label": plan.label,
        "sequence": seq_id.0,
        "name": s.project.item(seq_id).map(|i| i.name.clone()).unwrap_or_default(),
        "durationBeforeSeconds": round1(secs(source_duration)),
        "durationAfterSeconds": round1(dur_after),
        "diff": diff,
        "warnings": warnings,
    }))
}

fn variants_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "variants.propose";
    let dry_run = bool_p(p, "dryRun").unwrap_or(false);
    let confirm = p.get("confirm").and_then(Value::as_array).cloned();
    if !dry_run && confirm.is_none() {
        return Err(bad(CMD, "preview with `dryRun: true` first, then generate accepted variants via `confirm` (assisted mode: nothing auto-generates)"));
    }
    let source_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let source = s.project.sequence(source_id).cloned().ok_or(EngineError::NoSequence)?;
    let source_name = s.project.item(source_id).map(|i| i.name.clone()).unwrap_or_default();
    let shape = source_shape(s, &source);
    let violations = crate::proposal_backbone::music_violations(s);
    let plans = variant_plans(s, &shape);
    let previews: Vec<Value> = plans.iter().map(|plan| plan.json(shape.duration)).collect();

    let mut generated: Vec<Value> = Vec::new();
    if let Some(confirm) = &confirm {
        let mut batch: Vec<&VariantPlan> = Vec::new();
        for entry in confirm {
            let id = entry.get("id").and_then(Value::as_str).ok_or_else(|| bad(CMD, "`confirm` entries need an `id` (\"tight\"|\"hookFirst\"|\"calm\")"))?;
            let Some(plan) = plans.iter().find(|plan| plan.id == id) else {
                return Err(bad(CMD, format!("unknown variant `{id}` (use \"tight\", \"hookFirst\" or \"calm\")")));
            };
            if !plan.available {
                return Err(bad(
                    CMD,
                    format!("variant `{id}` is not available for this sequence: {}", plan.unavailable_reason.as_deref().unwrap_or("nothing to change")),
                ));
            }
            if !batch.iter().any(|b| b.id == plan.id) {
                batch.push(plan);
            }
        }
        if !batch.is_empty() && !violations.is_empty() {
            let names: Vec<String> = violations.iter().map(|v| format!("«{}» on «{}»", v.clip_name, v.track_name)).collect();
            return Err(bad(
                CMD,
                format!(
                    "no-music guard (§32) flags {} clip(s) in the source ({}); generation refused so music is not propagated into new sequences — remove or retype them first (SFX/ambience only)",
                    violations.len(),
                    names.join(", ")
                ),
            ));
        }
        if !batch.is_empty() {
            let before = s.history.undo.len();
            for plan in &batch {
                match generate_variant(s, source_id, &source_name, plan, shape.duration) {
                    Ok(v) => generated.push(v),
                    Err(e) => {
                        fold_undo(s, before, "Alternative Edit: Generate");
                        if s.history.undo.len() > before {
                            let _ = s.execute("edit.undo", json!({}));
                        }
                        s.state.active_sequence = Some(source_id);
                        return Err(bad(CMD, format!("variant `{}` failed and the batch was rolled back: {e}", plan.id)));
                    }
                }
            }
            fold_undo(s, before, "Alternative Edit: Generate");
            s.state.active_sequence = Some(source_id);
            s.toast(format!("Alternative edits: {} independent sequence(s) generated (one undo step)", generated.len()));
        }
    }
    Ok(json!({
        "dryRun": dry_run,
        "mode": "assisted",
        "engine": "rule-based",
        "note": "Rule-based alternative edits v1 (spec §17): Tight, Hook-first and Calm variants as NEW independent sequences with a measured diff summary; the source sequence is never modified and stays active. Review-tier words are never auto-deleted, the hook is verbatim, and reordering is flagged for meaning review. Cinematic colour-pass variants are not faked here (colour stays in the Lumetri toolset). No music ever (§32).",
        "source": {"sequence": source_id.0, "name": source_name, "durationSeconds": round1(secs(shape.duration))},
        "musicGuard": {"count": violations.len(), "violations": violations.iter().map(|v| v.json()).collect::<Vec<_>>()},
        "generated": generated.len(),
        "generatedVariants": generated,
        "variants": previews,
    }))
}

// -------------------------------------------------------------------------------------------- §20 assets

fn is_synthesized_sfx(name: &str, path: Option<&str>) -> bool {
    name.contains("— synthesized")
        || name.to_lowercase().contains("synthesized/original")
        || path.is_some_and(|p| {
            let p = p.replace('\\', "/");
            (p.contains("/SFX/") || p.starts_with("SFX/")) && name.starts_with("SFX ")
        })
}

fn assets_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "assets.list";
    let query = str_p(p, "query").unwrap_or("").trim().to_lowercase();
    let type_filter = str_p(p, "type").map(|t| t.trim().to_lowercase());
    if let Some(t) = &type_filter
        && !matches!(t.as_str(), "video" | "audio" | "image" | "sfx" | "graphic" | "sequence" | "subclip" | "adjustment" | "synthetic")
    {
        return Err(bad(CMD, format!("unknown asset `type` `{t}` (use video|audio|image|sfx|graphic|sequence|subclip|adjustment|synthetic)")));
    }
    let unused_only = bool_p(p, "unusedOnly").unwrap_or(false);

    // Usage across every sequence (direct clip references), plus the Essential
    // Sound types each asset is used with (for the music-guard flag).
    let mut usage: BTreeMap<ItemId, Vec<(ItemId, String, usize)>> = BTreeMap::new();
    let mut essential_types: BTreeMap<ItemId, BTreeSet<&'static str>> = BTreeMap::new();
    for item in s.project.sequences() {
        let Some(q) = s.project.sequence(item.id) else { continue };
        let mut counts: BTreeMap<ItemId, usize> = BTreeMap::new();
        for track in q.video_tracks.iter().chain(q.audio_tracks.iter()) {
            for clip in &track.items {
                *counts.entry(clip.item).or_default() += 1;
                if let Some(e) = &clip.essential {
                    essential_types.entry(clip.item).or_default().insert(e.kind.id());
                }
            }
        }
        for (asset, count) in counts {
            usage.entry(asset).or_default().push((item.id, item.name.clone(), count));
        }
    }
    // Subclips reference their parent media.
    let mut subclip_parents: BTreeMap<ItemId, Vec<String>> = BTreeMap::new();
    for item in s.project.items.values() {
        if let ItemKind::Subclip { parent, .. } = &item.kind {
            subclip_parents.entry(*parent).or_default().push(item.name.clone());
        }
    }
    // Missing/offline status from the existing media machinery.
    let mut statuses: BTreeMap<u64, String> = BTreeMap::new();
    if let Ok(Value::Array(list)) = s.execute("media.status", json!({})) {
        for entry in list {
            if let (Some(id), Some(status)) = (entry["item"].as_u64(), entry["status"].as_str()) {
                statuses.insert(id, status.to_string());
            }
        }
    }
    // Duplicates: same file path, or same recorded identity (size+fingerprint).
    let mut by_path: BTreeMap<String, Vec<ItemId>> = BTreeMap::new();
    let mut by_identity: BTreeMap<(u64, u64), Vec<ItemId>> = BTreeMap::new();
    for item in s.project.items.values() {
        if let Some(m) = item.as_media() {
            if let MediaRef::File { path } = &m.media {
                by_path.entry(path.clone()).or_default().push(item.id);
            }
            if let Some(identity) = m.identity {
                by_identity.entry((identity.size, identity.fingerprint)).or_default().push(item.id);
            }
        }
    }
    let mut duplicate_of: BTreeMap<ItemId, ItemId> = BTreeMap::new();
    for group in by_path.values().chain(by_identity.values()) {
        if group.len() > 1 {
            let first = group[0];
            for id in &group[1..] {
                duplicate_of.entry(*id).or_insert(first);
            }
        }
    }
    let duplicate_groups = by_path.values().filter(|g| g.len() > 1).count() + by_identity.values().filter(|g| g.len() > 1).count();

    let mut assets: Vec<Value> = Vec::new();
    let mut by_type: BTreeMap<&str, usize> = BTreeMap::new();
    let (mut unused_count, mut missing_count, mut offline_count, mut music_flagged) = (0usize, 0usize, 0usize, 0usize);
    for item in s.project.items.values() {
        let (asset_type, provenance, path, duration, dims): (&str, &str, Option<String>, Option<f64>, Option<(u32, u32)>) = match &item.kind {
            ItemKind::Media(m) => {
                let path = match &m.media {
                    MediaRef::File { path } => Some(path.clone()),
                    MediaRef::Generator(_) => None,
                };
                let dims = m.info.video.as_ref().map(|v| (v.width, v.height));
                let synthesized = is_synthesized_sfx(&item.name, path.as_deref());
                let (t, prov) = if synthesized {
                    ("sfx", "synthesized/original (procedural DSP in FilmCraft; no third-party samples)")
                } else {
                    match (&m.media, m.info.kind) {
                        (MediaRef::Generator(_), _) => ("synthetic", "generated in FilmCraft (generator media)"),
                        (_, MediaKind::Movie) => ("video", "user-provided (licence not recorded — verify before publishing)"),
                        (_, MediaKind::AudioOnly) => ("audio", "user-provided (licence not recorded — verify before publishing)"),
                        (_, MediaKind::Still) | (_, MediaKind::ImageSequence) => ("image", "user-provided (licence not recorded — verify before publishing)"),
                        (_, MediaKind::Synthetic) => ("synthetic", "generated in FilmCraft (synthetic media)"),
                    }
                };
                (t, prov, path, Some(round1(secs(m.info.duration))), dims)
            }
            ItemKind::Sequence(_) => ("sequence", "project-created", None, s.project.sequence(item.id).map(|q| round1(secs(q.duration()))), None),
            ItemKind::Graphic { width, height, .. } => ("graphic", "project-created", None, None, Some((*width, *height))),
            ItemKind::AdjustmentLayer { width, height, duration, .. } => {
                ("adjustment", "project-created", None, Some(round1(secs(*duration))), Some((*width, *height)))
            }
            ItemKind::Subclip { .. } => ("subclip", "project-created (range of parent media)", None, None, None),
            ItemKind::Script(_) => ("script", "project-created", None, None, None),
        };
        let used_in = usage.get(&item.id).cloned().unwrap_or_default();
        let clip_count: usize = used_in.iter().map(|(_, _, c)| c).sum();
        let subclips = subclip_parents.get(&item.id).cloned().unwrap_or_default();
        let unused = clip_count == 0 && subclips.is_empty();
        let status = statuses.get(&item.id.0).cloned().unwrap_or_else(|| "project".into());
        let types_used: Vec<&str> = essential_types.get(&item.id).map(|set| set.iter().copied().collect()).unwrap_or_default();
        let music_guard = types_used.contains(&"music") || crate::proposal_backbone::looks_like_music_name(&item.name);
        // Summary counts cover the whole project, before filters.
        *by_type.entry(asset_type).or_default() += 1;
        if unused {
            unused_count += 1;
        }
        match status.as_str() {
            "missing" | "unreadable" => missing_count += 1,
            "offline" => offline_count += 1,
            _ => {}
        }
        if music_guard {
            music_flagged += 1;
        }
        if let Some(t) = &type_filter
            && asset_type != t.as_str()
        {
            continue;
        }
        if unused_only && !unused {
            continue;
        }
        if !query.is_empty() {
            let haystack = format!("{} {}", item.name.to_lowercase(), path.as_deref().unwrap_or_default().to_lowercase());
            if !haystack.contains(&query) {
                continue;
            }
        }
        assets.push(json!({
            "item": item.id.0,
            "name": item.name,
            "type": asset_type,
            "path": path,
            "durationSeconds": duration,
            "width": dims.map(|d| d.0),
            "height": dims.map(|d| d.1),
            "status": status,
            "provenance": provenance,
            "usedIn": used_in.iter().map(|(seq, name, count)| json!({"sequence": seq.0, "name": name, "clips": count})).collect::<Vec<_>>(),
            "clipCount": clip_count,
            "subclips": subclips,
            "unused": unused,
            "duplicateOf": duplicate_of.get(&item.id).map(|id| id.0),
            "essentialTypesUsed": types_used,
            "musicGuard": music_guard,
            "musicGuardNote": if music_guard {
                json!("flagged by the no-music guard (§32) heuristics (Essential Sound type or name) — SFX/ambience only; detection is not audio classification")
            } else {
                Value::Null
            },
        }));
    }
    assets.sort_by(|a, b| {
        a["type"]
            .as_str()
            .unwrap_or_default()
            .cmp(b["type"].as_str().unwrap_or_default())
            .then(a["name"].as_str().unwrap_or_default().to_lowercase().cmp(&b["name"].as_str().unwrap_or_default().to_lowercase()))
    });
    Ok(json!({
        "assets": assets,
        "count": assets.len(),
        "summary": {
            "total": s.project.items.len(),
            "byType": by_type,
            "unused": unused_count,
            "missing": missing_count,
            "offline": offline_count,
            "duplicateGroups": duplicate_groups,
            "musicFlagged": music_flagged,
        },
        "note": "Read-only asset inventory (spec §20). Provenance is stated, never invented: user-provided media has no recorded licence — verify before publishing. Missing media relinks through the existing media.relink / media.autoRelink commands (Link Media dialog). Semantic search over asset content is a future provider/GPU decision, not included here; search matches name and path.",
    }))
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "formats.propose",
            label: "Multi-Format Repurposing…",
            menu: &["Sequence"],
            shortcut: None,
            params: r#"{"dryRun":bool? (preview formats and change nothing),"confirm":[{"format":"9:16|4:5|1:1|16:9"}|{"id":str}]? (accepted formats only; each becomes a NEW independent sequence with Smart Reframe or centre-crop and caption safe zones and re-anchored graphics; source untouched and stays active; batch is ONE grouped undo rolled back whole on failure; refused while the no-music guard flags source clips)}"#,
            enabled: has_seq,
            run: formats_cmd,
            journal: true,
            named: crate::commands::NamedKeys::NONE,
        },
        CommandSpec {
            id: "variants.propose",
            label: "Alternative Edits…",
            menu: &["Sequence"],
            shortcut: None,
            params: r#"{"dryRun":bool? (preview variants and change nothing),"confirm":[{"id":"tight|hookFirst|calm"}]? (accepted variants only; each becomes a NEW independent sequence with a measured diff summary; source untouched and stays active; batch is ONE grouped undo rolled back whole on failure; refused while the no-music guard flags source clips)}"#,
            enabled: has_seq,
            run: variants_cmd,
            journal: true,
            named: crate::commands::NamedKeys::NONE,
        },
        CommandSpec {
            id: "assets.list",
            label: "Media Asset Manager…",
            menu: &["File"],
            shortcut: None,
            params: r#"{"query":str? (name/path search),"type":"video|audio|image|sfx|graphic|sequence|subclip|adjustment|synthetic"?,"unusedOnly":bool=false} (read-only inventory of type and usage and unused and missing/offline status and duplicates and provenance and music-guard flags; relink via media.relink)"#,
            enabled: always,
            run: assets_cmd,
            journal: false,
            named: crate::commands::NamedKeys::NONE,
        },
    ]
}

#[cfg(test)]
mod tests;
