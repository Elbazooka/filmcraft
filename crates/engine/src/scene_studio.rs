//! Scene Analysis Report (§1), local Thumbnail Generator (§18) and Continuity
//! Checker (§22) — rule-based v1, all local, no external service and no cost.
//!
//! * `scene.analyze` — per-scene breakdown of the picture track: boundaries,
//!   shot-type heuristics (face presence/size when a detector is available,
//!   still/graphic/nested/gap otherwise), the spoken words in the scene,
//!   measured audio loudness of the overlapping narration clip, camera-motion
//!   state, dominant colours and brightness from one sampled frame per scene,
//!   a heuristic importance score, rule-based edit/SFX suggestions and flags
//!   (too-long static, silent with no visual change, cut mid-sentence, black
//!   gap). Exportable as JSON and Markdown.
//! * `thumbnail.propose` — candidate frames sampled from the sequence's own
//!   footage, scored on measured sharpness/brightness/contrast and, when a
//!   face detector is available, face presence/size/centredness. The headline
//!   defaults to the opening spoken words verbatim (never an invented claim)
//!   and is user-editable; layouts are RTL-aware (face right / text left,
//!   face left / text right, centre) with safe margins; export is a real
//!   1280×720 (or 1080×1920 Shorts) PNG rendered locally.
//! * `continuity.check` — rule-based flags with measured evidence: audio
//!   level jumps between adjacent narration clips, exposure jumps between
//!   adjacent picture clips, caption-style inconsistency, scale/aspect jumps,
//!   ambience-bed gaps/overlaps, no-music-guard violations, uncertain caption
//!   words, missing/offline media and black timeline gaps. Fixes map to
//!   existing commands and apply only on explicit confirm (one grouped undo).
//!
//! Honest limits, stated in every result: no LLM and no vision model —
//! emotional state, character appearance/clothing, environment identity and
//! story comprehension are NOT measured (future external-cost decisions,
//! §31); face detection is anonymous boxes only, never identification, and
//! blink/expression cannot be read from YuNet's five landmarks, so neither is
//! claimed. AI-generated thumbnail imagery is likewise a future decision;
//! thumbnails here are the sequence's real frames. No music is proposed or
//! touched (§32), confidence is capped at 0.97 (§29), uncertain transcript
//! words (< 0.60, §6) never drive a suggestion, and nothing applies without
//! an explicit accept (§26).

use std::collections::BTreeMap;

use filmcraft_edit::transcript::SeqWord;
use filmcraft_project::{AudioType, ClipId, ItemId, ItemKind, TrackItem};
use filmcraft_time::{TICKS_PER_SECOND, Tick};
use filmcraft_vision::{FaceBox, FaceDetector};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, bool_p, f64_p, has_seq};
use crate::graphic_templates::fold_undo;
use crate::{EngineError, Result, Session};

const MAX_CONFIDENCE: f64 = 0.97;
const UNCERTAIN: f32 = 0.60;
/// Decode bounds: sampled frames per command and measured audio clips.
const MAX_SCENE_SAMPLES: usize = 60;
const MAX_THUMB_SAMPLES: usize = 120;
const MAX_MEASURED_CLIPS: usize = 40;

fn secs(t: Tick) -> f64 {
    t.0 as f64 / TICKS_PER_SECOND as f64
}
fn tick(s: f64) -> Tick {
    Tick::from_seconds_f64(s)
}
fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}
fn cap_conf(x: f64) -> f64 {
    x.clamp(0.05, MAX_CONFIDENCE)
}
fn quote(words: &[SeqWord]) -> String {
    words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")
}

// ------------------------------------------------------------------ clip model

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClipKind {
    Footage,
    Still,
    Graphic,
    Nested,
    Adjustment,
    Audio,
    Other,
}

impl ClipKind {
    fn id(self) -> &'static str {
        match self {
            ClipKind::Footage => "footage",
            ClipKind::Still => "still",
            ClipKind::Graphic => "graphic",
            ClipKind::Nested => "nestedSequence",
            ClipKind::Adjustment => "adjustmentLayer",
            ClipKind::Audio => "audio",
            ClipKind::Other => "other",
        }
    }
}

/// Everything the three reports need about one timeline clip, cloned out of
/// the session so analysis is a pure function (and unit-testable).
#[derive(Clone, Debug)]
pub(crate) struct ClipInfo {
    pub clip: ClipId,
    pub item: ItemId,
    pub name: String,
    pub track_name: String,
    pub track_index: usize,
    pub start: Tick,
    pub end: Tick,
    pub source_in: Tick,
    pub speed: f64,
    pub kind: ClipKind,
    pub offline: bool,
    pub src_w: u32,
    pub src_h: u32,
    pub motion_animated: bool,
    pub scale_pct: f64,
    pub gain_db: f64,
    pub audio_type: Option<AudioType>,
}

impl ClipInfo {
    pub(crate) fn duration(&self) -> f64 {
        secs(self.end - self.start)
    }
}

fn clip_info(s: &Session, track_name: &str, track_index: usize, it: &TrackItem, video: bool) -> ClipInfo {
    let resolved = s.project.resolve_media(it.item);
    let (kind, offline, src_w, src_h) = match &resolved {
        Some((_, media, _)) => {
            let kind = if !video {
                ClipKind::Audio
            } else if it.graphic.is_some() {
                ClipKind::Graphic
            } else if media.info.kind == filmcraft_media::MediaKind::Still {
                ClipKind::Still
            } else {
                ClipKind::Footage
            };
            let (w, h) = media.info.video.as_ref().map_or((0, 0), |v| (v.width, v.height));
            (kind, media.offline, w, h)
        }
        None => {
            let kind = match s.project.item(it.item).map(|i| &i.kind) {
                Some(ItemKind::Sequence(_)) => ClipKind::Nested,
                Some(ItemKind::AdjustmentLayer { .. }) => ClipKind::Adjustment,
                Some(ItemKind::Graphic { .. }) => ClipKind::Graphic,
                _ if video => ClipKind::Other,
                _ => ClipKind::Audio,
            };
            (kind, false, 0, 0)
        }
    };
    let motion = it.effect("motion");
    let animated = |id: &str| motion.and_then(|m| m.param(id)).is_some_and(filmcraft_project::Param::is_animated);
    ClipInfo {
        clip: it.id,
        item: it.item,
        name: it.name.clone(),
        track_name: track_name.to_string(),
        track_index,
        start: it.start,
        end: it.start + it.duration,
        source_in: it.source_in,
        speed: if it.speed.is_finite() && it.speed > 0.0 { it.speed } else { 1.0 },
        kind,
        offline,
        src_w,
        src_h,
        motion_animated: animated("position") || animated("scale") || animated("scale_width") || animated("anchor"),
        scale_pct: motion.map_or(100.0, |m| m.f64_at("scale", Tick::ZERO)),
        gain_db: it.gain_db,
        audio_type: it.essential.as_ref().map(|e| e.kind),
    }
}

/// Enabled video and audio clips of the active sequence, time-ordered.
pub(crate) fn collect_clips(s: &Session) -> (Vec<ClipInfo>, Vec<ClipInfo>) {
    let Some(q) = s.active_sequence() else { return (Vec::new(), Vec::new()) };
    let mut video = Vec::new();
    let mut audio = Vec::new();
    for (i, track) in q.video_tracks.iter().enumerate() {
        if !track.enabled {
            continue;
        }
        for it in track.items.iter().filter(|it| it.enabled) {
            video.push(clip_info(s, &track.name, i, it, true));
        }
    }
    for (i, track) in q.audio_tracks.iter().enumerate() {
        if !track.enabled || track.muted {
            continue;
        }
        for it in track.items.iter().filter(|it| it.enabled) {
            audio.push(clip_info(s, &track.name, i, it, false));
        }
    }
    video.sort_by_key(|c| (c.start, c.track_index));
    audio.sort_by_key(|c| (c.start, c.track_index));
    (video, audio)
}

/// The picture track: the enabled video track covering the most timeline.
/// (Track stacking order is a display concern; coverage is what a viewer
/// mostly sees, and the report names the track it used.)
fn picture_track(video: &[ClipInfo]) -> Option<usize> {
    let mut cover: BTreeMap<usize, i64> = BTreeMap::new();
    for c in video {
        *cover.entry(c.track_index).or_default() += (c.end - c.start).0.max(0);
    }
    cover.into_iter().max_by_key(|(_, v)| *v).map(|(k, _)| k)
}

// ------------------------------------------------------------------ frame stats

/// Measured statistics of one decoded RGBA frame.
#[derive(Clone, Debug, Default)]
pub(crate) struct FrameStats {
    pub width: u32,
    pub height: u32,
    /// Mean luma 0..=1.
    pub brightness: f64,
    /// Luma standard deviation 0..=1.
    pub contrast: f64,
    /// Laplacian variance of luma (higher = sharper), on a 0..=255 scale.
    pub sharpness: f64,
    /// Top colour buckets as (hex, share 0..=1), 4 bits/channel quantised.
    pub dominant_colours: Vec<(String, f64)>,
}

pub(crate) fn frame_stats(rgba: &[u8], w: u32, h: u32) -> FrameStats {
    let (w, h) = (w as usize, h as usize);
    if w == 0 || h == 0 || rgba.len() < w * h * 4 {
        return FrameStats { width: w as u32, height: h as u32, ..Default::default() };
    }
    let mut luma = vec![0f64; w * h];
    let mut buckets: BTreeMap<(u8, u8, u8), (u64, [u64; 3])> = BTreeMap::new();
    let mut sum = 0.0;
    for i in 0..w * h {
        let (r, g, b) = (rgba[i * 4] as f64, rgba[i * 4 + 1] as f64, rgba[i * 4 + 2] as f64);
        let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        luma[i] = y;
        sum += y;
        let key = ((r as u8) >> 4, (g as u8) >> 4, (b as u8) >> 4);
        let e = buckets.entry(key).or_default();
        e.0 += 1;
        e.1[0] += r as u64;
        e.1[1] += g as u64;
        e.1[2] += b as u64;
    }
    let n = (w * h) as f64;
    let mean = sum / n;
    let var = luma.iter().map(|y| (y - mean) * (y - mean)).sum::<f64>() / n;
    // Laplacian variance over interior pixels (step 2 on big frames).
    let step = if w * h > 400_000 { 2 } else { 1 };
    let (mut lap_sum, mut lap_sq, mut lap_n) = (0.0, 0.0, 0usize);
    let mut y = step;
    while y + step < h {
        let mut x = step;
        while x + step < w {
            let i = y * w + x;
            let lap = 4.0 * luma[i] - luma[i - step] - luma[i + step] - luma[i - step * w] - luma[i + step * w];
            lap_sum += lap;
            lap_sq += lap * lap;
            lap_n += 1;
            x += step;
        }
        y += step;
    }
    let sharpness = if lap_n > 0 {
        let m = lap_sum / lap_n as f64;
        (lap_sq / lap_n as f64 - m * m).max(0.0)
    } else {
        0.0
    };
    let mut top: Vec<((u8, u8, u8), (u64, [u64; 3]))> = buckets.into_iter().collect();
    top.sort_by_key(|(_, (count, _))| std::cmp::Reverse(*count));
    let dominant_colours = top
        .into_iter()
        .take(3)
        .map(|(_, (count, sums))| {
            let hex = format!("#{:02x}{:02x}{:02x}", sums[0] / count.max(1), sums[1] / count.max(1), sums[2] / count.max(1));
            (hex, count as f64 / n)
        })
        .collect();
    FrameStats { width: w as u32, height: h as u32, brightness: mean / 255.0, contrast: var.sqrt() / 255.0, sharpness, dominant_colours }
}

/// Decode one frame of a clip at a sequence time, scaled toward `target_w`.
/// Original media only (never a proxy); `None` when it cannot be decoded.
pub(crate) fn sample_frame(s: &Session, clip: &ClipInfo, at: Tick, target_w: u32) -> Option<(u32, u32, Vec<u8>)> {
    let (root, media, _) = s.project.resolve_media(clip.item)?;
    if media.offline || clip.offline {
        return None;
    }
    let source = s.media.own_source(&s.project, root, &*s.services).or_else(|| s.media.full_res_source(&s.project, root, &*s.services))?;
    let video = source.info().video.clone()?;
    if video.width == 0 || video.height == 0 {
        return None;
    }
    let offset = secs(at - clip.start).clamp(0.0, clip.duration());
    let media_time = clip.source_in + Tick((offset * clip.speed * TICKS_PER_SECOND as f64).round() as i64);
    let scale = (target_w as f32 / video.width as f32).clamp(0.05, 1.0);
    filmcraft_media::pending::take();
    let frame = source.video_frame(filmcraft_media::FrameRequest { time: media_time, scale }).ok()?;
    if filmcraft_media::pending::take() {
        return None;
    }
    let (fw, fh) = (frame.width, frame.height);
    let rgba = frame.to_rgba8();
    if fw == 0 || fh == 0 || rgba.len() < fw as usize * fh as usize * 4 {
        return None;
    }
    Some((fw, fh, rgba))
}

/// A face detector when one is available WITHOUT downloading anything: the
/// host/test factory, else the YuNet model if already installed. The reason
/// string explains an absent detector honestly.
fn detector(s: &Session) -> (Option<Box<dyn FaceDetector + Send>>, Option<String>) {
    if let Some(factory) = &s.face_detector {
        return match factory() {
            Ok(d) => (Some(d), None),
            Err(e) => (None, Some(format!("face detector unavailable: {e}"))),
        };
    }
    if !filmcraft_vision::available() {
        return (None, Some("this build has no face tracking (built without the face-tracking feature); shot types use clip kind only".into()));
    }
    let Some(dir) = crate::transcript::models_dir() else {
        return (None, Some("no data directory for vision models".into()));
    };
    let Some(m) = filmcraft_vision::models::find(filmcraft_vision::models::DEFAULT_MODEL) else {
        return (None, Some("the face model is missing from the catalogue".into()));
    };
    if !filmcraft_vision::models::installed(&dir, m) {
        return (
            None,
            Some(format!(
                "the face model ({}, {} bytes, {} licence) is not downloaded; run Smart Reframe once to download it — this report never downloads on its own",
                m.name,
                m.size(),
                m.license
            )),
        );
    }
    match filmcraft_vision::load(&dir, m.id) {
        Ok(d) => (Some(d), None),
        Err(e) => (None, Some(format!("face model failed to load: {e}"))),
    }
}

fn detect_faces(det: &mut dyn FaceDetector, rgba: &[u8], w: u32, h: u32) -> Vec<FaceBox> {
    let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
    for px in rgba.chunks_exact(4) {
        rgb.extend_from_slice(&px[..3]);
    }
    det.detect(&rgb, w, h).unwrap_or_default()
}

// ------------------------------------------------------------------ §1 scenes

/// Scary/emphasis keywords for SFX suggestions (certain words only). Mirrors
/// the SFX engine's horror vocabulary; a suggestion, never a claim about the
/// story.
const SCARY_WORDS: &[&str] =
    &["جن", "موت", "مات", "قتل", "خوف", "رعب", "ظلام", "قبر", "شيطان", "لعنة", "صرخة", "دم", "jinn", "death", "kill", "fear", "dark", "grave"];

#[derive(Clone, Debug)]
pub(crate) struct Scene {
    pub index: usize,
    pub start: Tick,
    pub end: Tick,
    pub clip: Option<ClipId>,
    pub name: String,
    pub kind: &'static str, // footage|still|graphic|nestedSequence|adjustmentLayer|other|gap
    pub shot_type: &'static str,
    pub shot_confidence: f64,
    pub faces: Option<usize>,
    pub largest_face_share: Option<f64>,
    pub words: usize,
    pub excerpt: String,
    pub audio_lufs: Option<f64>,
    pub audio_clip: Option<String>,
    pub motion: &'static str, // animated|static|still
    pub brightness: Option<f64>,
    pub dominant_colours: Vec<(String, f64)>,
    pub importance: f64,
    pub suggested_edit: String,
    pub suggested_sfx: String,
    pub flags: Vec<&'static str>,
    pub reasons: Vec<String>,
}

impl Scene {
    fn json(&self) -> Value {
        json!({
            "index": self.index,
            "start": round3(secs(self.start)), "end": round3(secs(self.end)),
            "startTicks": self.start.0, "endTicks": self.end.0,
            "durationSeconds": round3(secs(self.end - self.start)),
            "clip": self.clip.map(|c| c.0),
            "name": self.name, "kind": self.kind,
            "shotType": self.shot_type,
            "shotConfidence": round3(cap_conf(self.shot_confidence)),
            "faces": self.faces,
            "largestFaceShare": self.largest_face_share.map(round3),
            "speechWords": self.words,
            "speechExcerpt": self.excerpt,
            "audioLufs": self.audio_lufs.map(round3),
            "audioClip": self.audio_clip,
            "motion": self.motion,
            "brightness": self.brightness.map(round3),
            "dominantColours": self.dominant_colours.iter().map(|(hex, share)| json!({"hex": hex, "share": round3(*share)})).collect::<Vec<_>>(),
            "importance": round3(self.importance.clamp(0.0, 98.0)),
            "importanceNote": "heuristic over speech density, emphasis, face presence and duration — not story comprehension",
            "emotion": Value::Null,
            "suggestedEdit": self.suggested_edit,
            "suggestedSfx": self.suggested_sfx,
            "flags": self.flags,
            "reasons": self.reasons,
        })
    }
}

/// Per-clip measurements the command layer gathers (frame sample + loudness),
/// keyed by clip id, so `analyse_scenes` stays pure.
#[derive(Clone, Debug, Default)]
pub(crate) struct ClipMeasure {
    pub stats: Option<FrameStats>,
    pub faces: Option<Vec<FaceBox>>,
    pub frame_w: u32,
    pub frame_h: u32,
    pub lufs: Option<f64>,
}

pub(crate) struct SceneReport {
    pub picture_track: Option<String>,
    pub scenes: Vec<Scene>,
    pub summary: Value,
}

/// Build scenes from the picture track's clips (gaps become black scenes).
pub(crate) fn analyse_scenes(
    video: &[ClipInfo],
    audio: &[ClipInfo],
    words: &[SeqWord],
    measures: &BTreeMap<u64, ClipMeasure>,
    static_seconds: f64,
) -> SceneReport {
    let Some(track_idx) = picture_track(video) else {
        return SceneReport { picture_track: None, scenes: Vec::new(), summary: json!({"scenes": 0, "note": "no enabled video clips in the sequence"}) };
    };
    let mut clips: Vec<&ClipInfo> = video.iter().filter(|c| c.track_index == track_idx).collect();
    clips.sort_by_key(|c| c.start);
    let track_name = clips.first().map(|c| c.track_name.clone());
    let duration = clips.iter().map(|c| secs(c.end)).fold(0.0, f64::max);

    // Scene spans: clips in order, black gaps between/before them.
    let mut spans: Vec<(Tick, Tick, Option<&ClipInfo>)> = Vec::new();
    let mut cursor = Tick::ZERO;
    for c in &clips {
        if c.start > cursor {
            spans.push((cursor, c.start, None));
        }
        if c.end > cursor {
            spans.push((c.start.max(cursor), c.end, Some(c)));
        }
        cursor = cursor.max(c.end);
    }

    let mut scenes: Vec<Scene> = Vec::new();
    for (index, (start, end, clip)) in spans.iter().enumerate() {
        let (start, end) = (*start, *end);
        let dur = secs(end - start);
        let scene_words: Vec<&SeqWord> = words.iter().filter(|w| w.start >= start && w.start < end).collect();
        let excerpt_words: Vec<SeqWord> = scene_words.iter().take(14).map(|w| (*w).clone()).collect();
        let mut excerpt = quote(&excerpt_words);
        if scene_words.len() > 14 {
            excerpt.push('…');
        }
        let measure = clip.and_then(|c| measures.get(&c.clip.0));
        let faces = measure.and_then(|m| m.faces.as_ref());
        let largest_face_share = faces.and_then(|fs| {
            let area = (measure.map_or(0, |m| m.frame_w) as f64) * (measure.map_or(0, |m| m.frame_h) as f64);
            if area <= 0.0 { None } else { fs.iter().map(|f| (f.w as f64 * f.h as f64) / area).fold(None, |a: Option<f64>, v| Some(a.map_or(v, |a| a.max(v)))) }
        });

        let (kind, shot_type, shot_confidence, motion) = match clip {
            None => ("gap", "blackGap", 0.95, "static"),
            Some(c) => {
                let motion = if c.kind == ClipKind::Still {
                    "still"
                } else if c.motion_animated {
                    "animated"
                } else {
                    "static"
                };
                let (shot, conf) = match c.kind {
                    ClipKind::Still => ("stillImage", 0.95),
                    ClipKind::Graphic => ("graphicTitle", 0.9),
                    ClipKind::Nested => ("nestedSequence", 0.9),
                    ClipKind::Adjustment => ("adjustmentLayer", 0.9),
                    _ => match (faces, largest_face_share) {
                        (Some(fs), _) if fs.is_empty() => ("noFaceBroll", 0.8),
                        (Some(fs), Some(_)) if fs.len() >= 2 => ("groupShot", 0.8),
                        (Some(_), Some(share)) if share >= 0.08 => ("presenterClose", 0.85),
                        (Some(_), Some(_)) => ("presenterMedium", 0.8),
                        _ => ("footageUnmeasured", 0.5),
                    },
                };
                (c.kind.id(), shot, conf, motion)
            }
        };

        // Overlapping narration audio (dialogue-typed first, else any audio).
        let overlapping: Vec<&ClipInfo> = audio.iter().filter(|a| a.start < end && a.end > start).collect();
        let narration = overlapping
            .iter()
            .find(|a| a.audio_type == Some(AudioType::Dialogue))
            .or_else(|| overlapping.iter().find(|a| !matches!(a.audio_type, Some(AudioType::Sfx) | Some(AudioType::Ambience))))
            .copied();
        let audio_lufs = narration.and_then(|a| measures.get(&a.clip.0)).and_then(|m| m.lufs).map(|l| l + narration.map_or(0.0, |a| a.gain_db));

        // Flags + suggestions (rule-based, evidence in reasons).
        let mut flags: Vec<&'static str> = Vec::new();
        let mut reasons: Vec<String> = Vec::new();
        let mut suggested_edit = String::new();
        let mut suggested_sfx = String::new();
        if clip.is_none() && dur > 0.04 {
            flags.push("blackGap");
            reasons.push(format!("{dur:.1}s with no picture clip on the picture track — viewers see black"));
            suggested_edit = "close the gap or cover it with B-roll/a title".into();
        }
        if dur >= static_seconds && motion != "animated" && clip.is_some() {
            flags.push("tooLongStatic");
            reasons.push(format!("{dur:.0}s without a cut or animated camera motion"));
            suggested_edit = if kind == "still" {
                "add a slow Ken Burns drift (clip.cameraDrift) or cut to B-roll".into()
            } else {
                "consider a punch-in on emphasis (clip.punchIn) or B-roll".into()
            };
        }
        if scene_words.is_empty() && dur >= 8.0 && motion != "animated" && clip.is_some() {
            flags.push("silentNoVisualChange");
            reasons.push(format!("{dur:.0}s with no speech and no visual change"));
            if suggested_edit.is_empty() {
                suggested_edit = "shorten, add narration, or give the picture movement".into();
            }
        }
        // Cut mid-sentence: the boundary after this scene falls inside a
        // sentence (no terminal punctuation, tiny word gap across the cut).
        if index + 1 < spans.len() && clip.is_some() {
            let before = words.iter().rev().find(|w| w.end <= end);
            let after = words.iter().find(|w| w.start >= end);
            if let (Some(b), Some(a)) = (before, after) {
                let gap = secs(a.start - b.end);
                let terminal = b.text.trim_end().ends_with(['.', '؟', '?', '!', '…']);
                if !terminal && gap < 0.35 && secs(b.end) > secs(end) - 1.0 {
                    flags.push("abruptCutMidSentence");
                    reasons.push(format!("picture cuts at {:.1}s mid-sentence («{} {}…», {gap:.2}s word gap)", secs(end), b.text, a.text));
                    if suggested_edit.is_empty() {
                        suggested_edit = "move the cut to the sentence boundary or cover it with B-roll".into();
                    }
                }
            }
        }
        let scary = scene_words.iter().any(|w| w.confidence >= UNCERTAIN && SCARY_WORDS.iter().any(|k| w.text.contains(k)));
        if scary {
            suggested_sfx = "echo on the scary line + heartbeat/hit (sfx.propose) — SFX only, no music".into();
            reasons.push("scary-keyword speech in this scene (certain words only)".into());
        } else if kind == "graphic" {
            suggested_sfx = "whoosh into the title (sfx.propose)".into();
        } else if dur >= 10.0 {
            suggested_sfx = "scene ambience bed under the narration, ducked (sfx.propose)".into();
        }
        if suggested_edit.is_empty() {
            suggested_edit = "no edit suggested by the rules".into();
        }
        if suggested_sfx.is_empty() {
            suggested_sfx = "no SFX suggested by the rules".into();
        }

        // Importance heuristic: speech density, emphasis, face, duration.
        let wps = if dur > 0.0 { scene_words.len() as f64 / dur } else { 0.0 };
        let emphasis = scene_words
            .iter()
            .filter(|w| {
                w.confidence >= UNCERTAIN
                    && (w.text.trim_end().ends_with(['؟', '?', '!']) || w.text.chars().any(|c| c.is_ascii_digit() || ('\u{660}'..='\u{669}').contains(&c)))
            })
            .count();
        let mut importance = 20.0 + (wps.min(3.0) / 3.0) * 35.0 + (emphasis.min(4) as f64) * 6.0 + dur.min(30.0) / 30.0 * 10.0;
        if faces.is_some_and(|f| !f.is_empty()) {
            importance += 12.0;
        }
        if clip.is_none() {
            importance = 2.0;
        }

        scenes.push(Scene {
            index,
            start,
            end,
            clip: clip.map(|c| c.clip),
            name: clip.map_or_else(|| "(black gap)".into(), |c| c.name.clone()),
            kind,
            shot_type,
            shot_confidence,
            faces: faces.map(|f| f.len()),
            largest_face_share,
            words: scene_words.len(),
            excerpt,
            audio_lufs,
            audio_clip: narration.map(|a| a.name.clone()),
            motion,
            brightness: measure.and_then(|m| m.stats.as_ref()).map(|st| st.brightness),
            dominant_colours: measure.and_then(|m| m.stats.as_ref()).map_or_else(Vec::new, |st| st.dominant_colours.clone()),
            importance,
            suggested_edit,
            suggested_sfx,
            flags,
            reasons,
        });
    }

    let flagged = scenes.iter().filter(|s| !s.flags.is_empty()).count();
    let summary = json!({
        "scenes": scenes.len(),
        "durationSeconds": round3(duration),
        "flaggedScenes": flagged,
        "speechWords": words.len(),
        "avgSceneSeconds": round3(if scenes.is_empty() { 0.0 } else { duration / scenes.len() as f64 }),
    });
    SceneReport { picture_track: track_name, scenes, summary }
}

fn scenes_markdown(report: &SceneReport, seq_name: &str) -> String {
    let mut md = format!("# Scene Analysis Report — {seq_name}\n\nRule-based v1 (local, measured only; no LLM/vision model — emotion is not measured).\n\n");
    md.push_str("| # | Time | Dur | Scene | Shot | Speech | Importance | Flags |\n|---|---|---|---|---|---|---|---|\n");
    for s in &report.scenes {
        md.push_str(&format!(
            "| {} | {:.1}–{:.1}s | {:.1}s | {} | {} | {} words | {:.0}/100 | {} |\n",
            s.index + 1,
            secs(s.start),
            secs(s.end),
            secs(s.end - s.start),
            s.name.replace('|', "/"),
            s.shot_type,
            s.words,
            s.importance,
            if s.flags.is_empty() { "—".into() } else { s.flags.join(", ") }
        ));
    }
    md.push_str("\n## Details\n");
    for s in &report.scenes {
        md.push_str(&format!(
            "\n### {}. {} ({:.1}–{:.1}s, {})\n- Speech: «{}»\n- Suggested edit: {}\n- Suggested SFX: {}\n",
            s.index + 1,
            s.name,
            secs(s.start),
            secs(s.end),
            s.shot_type,
            s.excerpt,
            s.suggested_edit,
            s.suggested_sfx
        ));
        for r in &s.reasons {
            md.push_str(&format!("- {r}\n"));
        }
    }
    md
}

fn scene_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "scene.analyze";
    if s.active_sequence().is_none() {
        return Err(EngineError::NoSequence);
    }
    let sample_frames = bool_p(p, "sampleFrames").unwrap_or(true);
    let measure_audio = bool_p(p, "measureAudio").unwrap_or(true);
    let static_seconds = f64_p(p, "staticSeconds").unwrap_or(20.0).clamp(5.0, 300.0);
    let (video, audio) = collect_clips(s);
    if video.is_empty() {
        return Err(bad(cmd, "the sequence has no enabled video clips to analyse"));
    }
    let words = crate::transcript::sequence_words(s);
    let mut warnings: Vec<String> = Vec::new();
    if words.is_empty() {
        warnings.push("no transcript: speech fields are empty (transcribe first for speech-aware scenes)".into());
    }
    let mut measures: BTreeMap<u64, ClipMeasure> = BTreeMap::new();
    let (mut det, det_reason) = if sample_frames { detector(s) } else { (None, Some("frame sampling off".into())) };
    if let Some(r) = &det_reason {
        warnings.push(r.clone());
    }
    if sample_frames {
        let track_idx = picture_track(&video);
        let mut sampled = 0usize;
        for c in video.iter().filter(|c| Some(c.track_index) == track_idx && matches!(c.kind, ClipKind::Footage | ClipKind::Still)) {
            if sampled >= MAX_SCENE_SAMPLES {
                warnings.push(format!("frame sampling bounded at {MAX_SCENE_SAMPLES} scenes; later scenes are unmeasured"));
                break;
            }
            let mid = c.start + tick(c.duration() / 2.0);
            if let Some((fw, fh, rgba)) = sample_frame(s, c, mid, 640) {
                sampled += 1;
                let entry = measures.entry(c.clip.0).or_default();
                entry.stats = Some(frame_stats(&rgba, fw, fh));
                entry.frame_w = fw;
                entry.frame_h = fh;
                if let Some(d) = det.as_mut() {
                    entry.faces = Some(detect_faces(&mut **d, &rgba, fw, fh));
                }
            }
        }
    }
    if measure_audio {
        let mut measured = 0usize;
        let q = s.active_sequence().ok_or(EngineError::NoSequence)?.clone();
        for track in &q.audio_tracks {
            for it in track.items.iter().filter(|it| it.enabled) {
                if measured >= MAX_MEASURED_CLIPS {
                    break;
                }
                if measures.get(&it.id.0).is_some_and(|m| m.lufs.is_some()) {
                    continue;
                }
                match crate::audio_intel::measure_clip(s, cmd, it) {
                    Ok(r) => {
                        measured += 1;
                        if r.integrated_lufs.is_finite() {
                            measures.entry(it.id.0).or_default().lufs = Some(r.integrated_lufs);
                        }
                    }
                    Err(e) => warnings.push(format!("audio loudness unmeasured for «{}»: {e}", it.name)),
                }
            }
        }
    }
    let report = analyse_scenes(&video, &audio, &words, &measures, static_seconds);
    let seq_name = s.state.active_sequence.and_then(|id| s.project.item(id)).map_or_else(|| "Sequence".into(), |i| i.name.clone());
    let mut out = json!({
        "engine": "rule-based",
        "note": "Scene Analysis v1: measured clip spans, word timings, sampled frames and source-audio loudness only. No LLM/vision model: emotion, character appearance and story meaning are not measured (future external-cost decision). Face boxes are anonymous; no identification.",
        "sequence": seq_name,
        "pictureTrack": report.picture_track,
        "summary": report.summary,
        "warnings": warnings,
        "scenes": report.scenes.iter().map(Scene::json).collect::<Vec<_>>(),
    });
    if bool_p(p, "markdown").unwrap_or(false) {
        out["markdown"] = json!(scenes_markdown(&report, &seq_name));
    }
    Ok(out)
}

// ------------------------------------------------------------------ §18 thumbnails

#[derive(Clone, Debug)]
pub(crate) struct ThumbCandidate {
    pub id: String,
    pub clip: ClipId,
    pub clip_name: String,
    pub at: Tick,
    pub score: f64,
    pub confidence: f64,
    pub stats: FrameStats,
    pub faces: Option<usize>,
    pub largest_face_share: Option<f64>,
    pub face_centre: Option<(f64, f64)>, // normalised 0..=1 in the sampled frame
    pub reasons: Vec<String>,
}

/// Score one sampled frame as a thumbnail candidate. Measured signals only:
/// sharpness (Laplacian variance), brightness near mid, contrast, and face
/// presence/size/centredness when a detector ran. Expression and blink are
/// NOT measurable from YuNet landmarks and are never claimed.
pub(crate) fn score_frame(stats: &FrameStats, faces: Option<&[FaceBox]>) -> (f64, Vec<String>, Option<f64>, Option<(f64, f64)>) {
    let mut reasons = Vec::new();
    // Sharpness: log scale; ~50 is soft, ~2000 is crisp on 640px samples.
    let sharp = ((stats.sharpness.max(1.0)).ln() - 50f64.ln()) / (2000f64.ln() - 50f64.ln());
    let sharp = sharp.clamp(0.0, 1.0);
    reasons.push(format!("sharpness {:.0} (Laplacian variance)", stats.sharpness));
    let bright = 1.0 - ((stats.brightness - 0.45).abs() / 0.45).clamp(0.0, 1.0);
    reasons.push(format!("brightness {:.2}", stats.brightness));
    let contrast = (stats.contrast / 0.22).clamp(0.0, 1.0);
    reasons.push(format!("contrast {:.2}", stats.contrast));
    let (mut score, mut weight) = (sharp * 0.35 + bright * 0.2 + contrast * 0.2, 0.75);
    let (mut share, mut centre) = (None, None);
    if let Some(fs) = faces {
        weight = 1.0;
        if fs.is_empty() {
            reasons.push("no face detected".into());
        } else {
            let area = (stats.width as f64 * stats.height as f64).max(1.0);
            let best = fs.iter().max_by(|a, b| (a.w * a.h).partial_cmp(&(b.w * b.h)).unwrap_or(std::cmp::Ordering::Equal));
            if let Some(f) = best {
                let s = (f.w as f64 * f.h as f64) / area;
                share = Some(s);
                let cx = (f.x as f64 + f.w as f64 / 2.0) / stats.width.max(1) as f64;
                let cy = (f.y as f64 + f.h as f64 / 2.0) / stats.height.max(1) as f64;
                centre = Some((cx, cy));
                // Ideal face share for a thumbnail: roughly 4–25% of frame.
                let size_score = if s < 0.04 {
                    s / 0.04
                } else if s > 0.25 {
                    (1.0 - (s - 0.25)).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let centre_score = 1.0 - (((cx - 0.5).abs() + (cy - 0.45).abs()) / 1.0).clamp(0.0, 1.0);
                score += (0.4 + 0.35 * size_score + 0.25 * centre_score) * 0.25;
                reasons.push(format!("{} face(s), largest {:.1}% of frame at ({:.2}, {:.2})", fs.len(), s * 100.0, cx, cy));
            }
        }
    }
    ((score / weight).clamp(0.0, 1.0), reasons, share, centre)
}

/// Bilinear resize of an RGBA buffer.
pub(crate) fn resize_rgba(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    let (sw, sh, dw, dh) = (sw.max(1) as usize, sh.max(1) as usize, dw.max(1) as usize, dh.max(1) as usize);
    let mut out = vec![0u8; dw * dh * 4];
    for y in 0..dh {
        let sy = (y as f64 + 0.5) * sh as f64 / dh as f64 - 0.5;
        let y0 = sy.floor().clamp(0.0, (sh - 1) as f64) as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let fy = (sy - y0 as f64).clamp(0.0, 1.0);
        for x in 0..dw {
            let sx = (x as f64 + 0.5) * sw as f64 / dw as f64 - 0.5;
            let x0 = sx.floor().clamp(0.0, (sw - 1) as f64) as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let fx = (sx - x0 as f64).clamp(0.0, 1.0);
            for ch in 0..4 {
                let p = |xx: usize, yy: usize| src.get((yy * sw + xx) * 4 + ch).copied().unwrap_or(0) as f64;
                let v = p(x0, y0) * (1.0 - fx) * (1.0 - fy) + p(x1, y0) * fx * (1.0 - fy) + p(x0, y1) * (1.0 - fx) * fy + p(x1, y1) * fx * fy;
                out[(y * dw + x) * 4 + ch] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

/// Cover-crop `src` to the output aspect, keeping the focal point in frame,
/// then resize to exactly `dw×dh`.
fn cover_crop(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32, focal: (f64, f64)) -> Vec<u8> {
    let (swf, shf) = (sw.max(1) as f64, sh.max(1) as f64);
    let target = dw as f64 / dh.max(1) as f64;
    let (cw, ch) = if swf / shf > target { (shf * target, shf) } else { (swf, swf / target) };
    let cx = (focal.0.clamp(0.0, 1.0) * swf - cw / 2.0).clamp(0.0, (swf - cw).max(0.0));
    let cy = (focal.1.clamp(0.0, 1.0) * shf - ch / 2.0).clamp(0.0, (shf - ch).max(0.0));
    let (x0, y0, cwi, chi) = (cx as usize, cy as usize, (cw as usize).max(1), (ch as usize).max(1));
    let mut crop = vec![0u8; cwi * chi * 4];
    for y in 0..chi {
        for x in 0..cwi {
            let si = ((y0 + y).min(sh as usize - 1) * sw as usize + (x0 + x).min(sw as usize - 1)) * 4;
            let di = (y * cwi + x) * 4;
            crop[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
    }
    resize_rgba(&crop, cwi as u32, chi as u32, dw, dh)
}

fn is_arabic(text: &str) -> bool {
    text.chars().any(|c| ('\u{600}'..='\u{6ff}').contains(&c))
}

/// Render a thumbnail: real frame cover-cropped toward the face side, a dark
/// gradient panel on the text side, and the headline shaped with the text
/// engine (Arabic joining/RTL handled there), white with a dark outline,
/// inside a 5% safe margin. Layouts: `faceRightTextLeft` (RTL default),
/// `faceLeftTextRight`, `centre`.
pub(crate) fn render_thumbnail(frame: &[u8], fw: u32, fh: u32, face_centre: Option<(f64, f64)>, headline: &str, layout: &str, dw: u32, dh: u32) -> Vec<u8> {
    // Focal point: keep the face on its layout side when we know where it is.
    let focal = match (layout, face_centre) {
        ("faceRightTextLeft", Some((x, y))) => (x.max(0.55), y),
        ("faceLeftTextRight", Some((x, y))) => (x.min(0.45), y),
        (_, Some((x, y))) => (x, y),
        _ => (0.5, 0.45),
    };
    let mut img = cover_crop(frame, fw, fh, dw, dh, focal);
    let (w, h) = (dw as usize, dh as usize);
    // Gradient panel: strongest at the text edge, fading across ~62% width
    // (centre layout: bottom band instead).
    for y in 0..h {
        for x in 0..w {
            let t = match layout {
                "faceRightTextLeft" => 1.0 - (x as f64 / (w as f64 * 0.62)).clamp(0.0, 1.0),
                "faceLeftTextRight" => 1.0 - ((w - x) as f64 / (w as f64 * 0.62)).clamp(0.0, 1.0),
                _ => ((y as f64 / h as f64 - 0.45) / 0.55).clamp(0.0, 1.0),
            };
            let a = t * 0.72;
            let i = (y * w + x) * 4;
            for ch in 0..3 {
                img[i + ch] = (img[i + ch] as f64 * (1.0 - a)).round() as u8;
            }
            img[i + 3] = 255;
        }
    }
    let headline = headline.trim();
    if headline.is_empty() {
        return img;
    }
    let arabic = is_arabic(headline);
    let margin = (dw as f32 * 0.05).max(24.0);
    let text_w = if layout == "centre" { dw as f32 - margin * 2.0 } else { dw as f32 * 0.52 };
    // Fit: shrink the font until the wrapped headline fits its band.
    let mut size = (dh as f32 * 0.16).clamp(28.0, 150.0);
    let (mask, mx, my, bounds) = loop {
        let style = filmcraft_text::TextStyle {
            family: if arabic { "Noto Sans Arabic".into() } else { filmcraft_text::fonts::DEFAULT_FAMILY.into() },
            style: "Bold".into(),
            size,
            faux_bold: true,
            ..Default::default()
        };
        let para = filmcraft_text::ParagraphStyle {
            align: if layout == "faceLeftTextRight" {
                filmcraft_text::Align::Right
            } else if layout == "centre" {
                filmcraft_text::Align::Center
            } else {
                filmcraft_text::Align::Left
            },
            width: Some(text_w),
            rtl: Some(arabic),
            ..Default::default()
        };
        let laid = filmcraft_text::layout(headline, &style, &para);
        let bounds = laid.bounds;
        let text_h = bounds[3] - bounds[1];
        if (text_h <= dh as f32 * 0.62 && bounds[2] - bounds[0] <= text_w + 2.0) || size <= 24.0 {
            let (mask, mx, my) = filmcraft_text::render::rasterize(&laid, &filmcraft_text::render::at(0.0, 0.0));
            break (mask, mx, my, bounds);
        }
        size *= 0.88;
    };
    let text_h = bounds[3] - bounds[1];
    let origin_x = match layout {
        "faceLeftTextRight" => dw as f32 - margin - text_w,
        "centre" => margin,
        _ => margin,
    };
    let origin_y = if layout == "centre" { dh as f32 - margin - text_h } else { (dh as f32 - text_h) / 2.0 };
    // Outline pass (dark, dilated by offsets) then white fill.
    let outline = ((size / 14.0).round() as i32).clamp(2, 8);
    for pass in 0..2 {
        let (colour, offsets): ([u8; 3], Vec<(i32, i32)>) = if pass == 0 {
            let mut v = Vec::new();
            for dy in -outline..=outline {
                for dx in -outline..=outline {
                    if dx * dx + dy * dy <= outline * outline {
                        v.push((dx, dy));
                    }
                }
            }
            ([10, 10, 14], v)
        } else {
            ([255, 255, 255], vec![(0, 0)])
        };
        for (ox, oy) in offsets {
            for y in 0..mask.h {
                for x in 0..mask.w {
                    let a = mask.a[y * mask.w + x].clamp(0.0, 1.0) as f64;
                    if a <= 0.01 {
                        continue;
                    }
                    let px = origin_x as i32 + mx + x as i32 + ox;
                    let py = origin_y as i32 + my + y as i32 + oy;
                    if px < 0 || py < 0 || px >= dw as i32 || py >= dh as i32 {
                        continue;
                    }
                    let i = (py as usize * w + px as usize) * 4;
                    for ch in 0..3 {
                        img[i + ch] = (colour[ch] as f64 * a + img[i + ch] as f64 * (1.0 - a)).round() as u8;
                    }
                }
            }
        }
    }
    img
}

fn default_headline(s: &Session, words: &[SeqWord]) -> String {
    // Opening spoken words verbatim (≤8, certain words only) — never invented.
    let opening: Vec<&SeqWord> = words.iter().take_while(|w| w.confidence >= UNCERTAIN).take(8).collect();
    if opening.len() >= 2 {
        return opening.iter().map(|w| w.text.trim_end_matches(['.', '،', ','])).collect::<Vec<_>>().join(" ");
    }
    s.state.active_sequence.and_then(|id| s.project.item(id)).map_or_else(|| "Thumbnail".into(), |i| i.name.clone())
}

fn thumb_candidates(s: &Session, max_candidates: usize) -> Result<(Vec<ThumbCandidate>, Vec<String>, String)> {
    let (video, _audio) = collect_clips(s);
    let track_idx = picture_track(&video);
    let clips: Vec<&ClipInfo> =
        video.iter().filter(|c| Some(c.track_index) == track_idx && matches!(c.kind, ClipKind::Footage | ClipKind::Still) && !c.offline).collect();
    if clips.is_empty() {
        return Err(bad("thumbnail.propose", "no decodable footage/still clips on the picture track to take a thumbnail frame from"));
    }
    let words = crate::transcript::sequence_words(s);
    let headline = default_headline(s, &words);
    let mut warnings = Vec::new();
    let (mut det, det_reason) = detector(s);
    if let Some(r) = det_reason {
        warnings.push(r);
    }
    // Sample evenly: every ~2 s of picture, bounded.
    let total: f64 = clips.iter().map(|c| c.duration()).sum();
    let step = (total / MAX_THUMB_SAMPLES as f64).max(1.0);
    let mut candidates: Vec<ThumbCandidate> = Vec::new();
    let mut sampled = 0usize;
    for c in &clips {
        let mut t = (c.duration() * 0.15).min(1.0);
        while t < c.duration() && sampled < MAX_THUMB_SAMPLES {
            let at = c.start + tick(t);
            if let Some((fw, fh, rgba)) = sample_frame(s, c, at, 640) {
                sampled += 1;
                let stats = frame_stats(&rgba, fw, fh);
                let faces = det.as_mut().map(|d| detect_faces(&mut **d, &rgba, fw, fh));
                let (score, reasons, share, centre) = score_frame(&stats, faces.as_deref());
                candidates.push(ThumbCandidate {
                    id: format!("thumb-{}-{}", c.clip.0, (secs(at) * 1000.0).round() as i64),
                    clip: c.clip,
                    clip_name: c.name.clone(),
                    at,
                    score,
                    confidence: cap_conf(0.45 + score * 0.5),
                    stats,
                    faces: faces.as_ref().map(|f| f.len()),
                    largest_face_share: share,
                    face_centre: centre,
                    reasons,
                });
            }
            t += step.max(1.0);
            if c.kind == ClipKind::Still {
                break;
            }
        }
    }
    if candidates.is_empty() {
        return Err(bad("thumbnail.propose", "no frame could be decoded from the picture clips (media offline or still loading?)"));
    }
    candidates.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    // Keep diversity: drop near-duplicates within 1.5 s of a stronger pick.
    let mut kept: Vec<ThumbCandidate> = Vec::new();
    for cand in candidates {
        if kept.iter().any(|k: &ThumbCandidate| (secs(k.at) - secs(cand.at)).abs() < 1.5) {
            continue;
        }
        kept.push(cand);
        if kept.len() >= max_candidates {
            break;
        }
    }
    Ok((kept, warnings, headline))
}

fn thumbnail_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "thumbnail.propose";
    if s.active_sequence().is_none() {
        return Err(EngineError::NoSequence);
    }
    let dry_run = bool_p(p, "dryRun").unwrap_or(false);
    let confirm = p.get("confirm").and_then(Value::as_array).cloned();
    if !dry_run && confirm.is_none() {
        return Err(bad(cmd, "preview with `dryRun: true` first, then export accepted candidates via `confirm` (assisted mode: nothing auto-exports)"));
    }
    let max_candidates = p.get("maxCandidates").and_then(Value::as_u64).map(|n| (n as usize).clamp(1, 12)).unwrap_or(6);
    let (candidates, warnings, headline) = thumb_candidates(s, max_candidates)?;
    let (video, _audio) = collect_clips(s);

    let mut exported: Vec<Value> = Vec::new();
    if let Some(confirm) = &confirm {
        // Resolve every confirm first: unknown id/layout refuses the batch.
        struct Job {
            cand: usize,
            headline: String,
            layout: String,
            width: u32,
            height: u32,
            path: Option<String>,
        }
        let mut jobs: Vec<Job> = Vec::new();
        for entry in confirm {
            let id = entry.get("id").and_then(Value::as_str).ok_or_else(|| bad(cmd, "`confirm` entries need an `id`"))?;
            let Some(cand) = candidates.iter().position(|c| c.id == id) else {
                return Err(bad(cmd, format!("no candidate `{id}` in the current sampling; preview again and confirm from the current candidates")));
            };
            let layout = entry.get("layout").and_then(Value::as_str).unwrap_or("faceRightTextLeft").to_string();
            if !matches!(layout.as_str(), "faceRightTextLeft" | "faceLeftTextRight" | "centre") {
                return Err(bad(cmd, format!("unknown layout `{layout}` (use faceRightTextLeft, faceLeftTextRight or centre)")));
            }
            let shorts = entry.get("shorts").and_then(Value::as_bool).unwrap_or(false);
            let (width, height) = if shorts { (1080, 1920) } else { (1280, 720) };
            jobs.push(Job {
                cand,
                headline: entry.get("headline").and_then(Value::as_str).map_or_else(|| headline.clone(), str::to_string),
                layout,
                width,
                height,
                path: entry.get("path").and_then(Value::as_str).map(str::to_string),
            });
        }
        let mut used_paths: Vec<String> = Vec::new();
        for mut job in jobs {
            if let Some(path) = &job.path {
                if used_paths.contains(path) {
                    let (stem, ext) = match path.rsplit_once('.') {
                        Some((stem, ext)) if !ext.contains('/') => (stem.to_string(), format!(".{ext}")),
                        _ => (path.clone(), String::new()),
                    };
                    let mut n = 2;
                    while used_paths.contains(&format!("{stem}-{n}{ext}")) {
                        n += 1;
                    }
                    job.path = Some(format!("{stem}-{n}{ext}"));
                }
                if let Some(path) = &job.path {
                    used_paths.push(path.clone());
                }
            }
            let cand = &candidates[job.cand];
            let clip = video.iter().find(|c| c.clip == cand.clip).ok_or_else(|| bad(cmd, "candidate clip left the sequence"))?;
            let (fw, fh, rgba) = sample_frame(s, clip, cand.at, job.width.max(1280))
                .ok_or_else(|| bad(cmd, format!("could not decode the candidate frame at {:.1}s again", secs(cand.at))))?;
            let img = render_thumbnail(&rgba, fw, fh, cand.face_centre, &job.headline, &job.layout, job.width, job.height);
            let png = filmcraft_export::encode_png(img, job.width, job.height).map_err(|e| bad(cmd, e.to_string()))?;
            let mut entry = json!({
                "id": cand.id, "at": round3(secs(cand.at)), "layout": job.layout,
                "headline": job.headline, "width": job.width, "height": job.height,
                "bytes": png.len(),
            });
            match &job.path {
                Some(path) => {
                    s.services.write_file(path, &png).map_err(|e| EngineError::Other(format!("{path}: {e}")))?;
                    entry["path"] = json!(path);
                }
                None => entry["pngBase64"] = json!(filmcraft_project::gtemplate::base64_encode(&png)),
            }
            exported.push(entry);
        }
        if !exported.is_empty() {
            s.toast(format!("Thumbnail: {} PNG(s) exported from real frames", exported.len()));
        }
    }
    Ok(json!({
        "dryRun": dry_run,
        "mode": "assisted",
        "engine": "rule-based",
        "note": "Local frame-based thumbnails: the sequence's own frames, scored on measured sharpness/brightness/contrast and anonymous face boxes when a detector is available. Expression/blink are not measurable from YuNet landmarks and are not claimed; AI-generated thumbnail imagery is a future external-cost decision. Headline defaults to the opening spoken words verbatim — edit it in the confirm entry.",
        "headline": headline,
        "layouts": ["faceRightTextLeft", "faceLeftTextRight", "centre"],
        "warnings": warnings,
        "exported": exported.len(),
        "exports": exported,
        "candidates": candidates.iter().map(|c| json!({
            "id": c.id, "clip": c.clip.0, "clipName": c.clip_name,
            "at": round3(secs(c.at)), "atTicks": c.at.0,
            "score": round3(c.score), "confidence": round3(c.confidence),
            "sharpness": round3(c.stats.sharpness),
            "brightness": round3(c.stats.brightness),
            "contrast": round3(c.stats.contrast),
            "faces": c.faces,
            "largestFaceShare": c.largest_face_share.map(round3),
            "faceCentre": c.face_centre.map(|(x, y)| json!([round3(x), round3(y)])),
            "dominantColours": c.stats.dominant_colours.iter().map(|(hex, share)| json!({"hex": hex, "share": round3(*share)})).collect::<Vec<_>>(),
            "reasons": c.reasons,
        })).collect::<Vec<_>>(),
    }))
}

// ------------------------------------------------------------------ §22 continuity

#[derive(Clone, Debug)]
pub(crate) struct ContFlag {
    pub id: String,
    pub kind: &'static str,
    pub severity: &'static str,
    pub start: Tick,
    pub end: Tick,
    pub evidence: String,
    pub confidence: f64,
    pub reasons: Vec<String>,
    pub fix_command: &'static str,
    pub fix_payload: Value,
    pub fix_description: String,
    pub fix_scope: &'static str,
}

impl ContFlag {
    fn json(&self) -> Value {
        json!({
            "id": self.id, "kind": self.kind, "severity": self.severity,
            "start": round3(secs(self.start)), "end": round3(secs(self.end)),
            "startTicks": self.start.0, "endTicks": self.end.0,
            "evidence": self.evidence,
            "confidence": round3(cap_conf(self.confidence)),
            "reasons": self.reasons,
            "suggestedFix": {
                "command": self.fix_command, "payload": self.fix_payload,
                "description": self.fix_description, "scope": self.fix_scope,
            },
        })
    }
}

fn marker_flag(
    kind: &'static str,
    severity: &'static str,
    start: Tick,
    end: Tick,
    evidence: String,
    confidence: f64,
    reasons: Vec<String>,
    marker_name: &str,
    fix_description: String,
) -> ContFlag {
    ContFlag {
        id: String::new(),
        kind,
        severity,
        start,
        end,
        evidence: evidence.clone(),
        confidence,
        reasons,
        fix_command: "markers.add",
        fix_payload: json!({"time": start.0, "name": marker_name, "comment": format!("Continuity (rule-based): {evidence}")}),
        fix_description,
        fix_scope: "marker only",
    }
}

/// Caption-track style signature for inconsistency detection.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CaptionStyleSig {
    pub track_name: String,
    pub font: String,
    pub size: f32,
    pub color: [u8; 4],
    pub align: String,
    pub anchor: String,
    pub kinetic: bool,
}

pub(crate) struct ContinuityInput<'a> {
    pub video: &'a [ClipInfo],
    pub audio: &'a [ClipInfo],
    pub measures: &'a BTreeMap<u64, ClipMeasure>,
    pub caption_styles: &'a [CaptionStyleSig],
    pub uncertain_caption_words: usize,
    pub music_violations: Vec<(Tick, Tick, String)>,
    pub level_jump_db: f64,
    pub exposure_jump: f64,
}

pub(crate) fn continuity_flags(input: &ContinuityInput) -> Vec<ContFlag> {
    let mut flags: Vec<ContFlag> = Vec::new();
    let track_idx = picture_track(input.video);
    let mut picture: Vec<&ClipInfo> = input.video.iter().filter(|c| Some(c.track_index) == track_idx).collect();
    picture.sort_by_key(|c| c.start);

    // Black gaps on the picture track (leading + between clips).
    let mut cursor = Tick::ZERO;
    for c in &picture {
        if c.start > cursor && secs(c.start - cursor) > 0.04 {
            flags.push(marker_flag(
                "timelineGap",
                if secs(c.start - cursor) > 1.0 { "high" } else { "medium" },
                cursor,
                c.start,
                format!("{:.1}s black gap on «{}» before «{}» at {:.1}s", secs(c.start - cursor), c.track_name, c.name, secs(c.start)),
                0.95,
                vec!["viewers see black frames; usually an accidental hole from trimming".into()],
                "فجوة سودا؟",
                "add a marker at the gap for manual closing/covering (marker only, nothing moves)".into(),
            ));
        }
        cursor = cursor.max(c.end);
    }

    // Adjacent picture clips: exposure + scale/aspect jumps.
    for pair in picture.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        // Exposure steps only read as jumps when the shots touch; framing
        // steps compare consecutive picture clips even across a gap.
        let adjacent = secs(b.start - a.end).abs() <= 0.5;
        let bright = |c: &ClipInfo| input.measures.get(&c.clip.0).and_then(|m| m.stats.as_ref()).map(|st| st.brightness);
        if adjacent && let (Some(ba), Some(bb)) = (bright(a), bright(b)) {
            let jump = (bb - ba).abs();
            if jump > input.exposure_jump {
                flags.push(marker_flag(
                    "exposureJump",
                    if jump > 0.4 { "high" } else { "medium" },
                    b.start,
                    b.end.min(b.start + tick(2.0)),
                    format!(
                        "mean brightness jumps {ba:.2} → {bb:.2} (Δ{jump:.2}) from «{}» to «{}» at {:.1}s (one sampled frame per clip)",
                        a.name,
                        b.name,
                        secs(b.start)
                    ),
                    0.78,
                    vec!["a hard exposure step between neighbouring shots reads as a different place/time; check colour correction or add a transition".into()],
                    "قفزة إضاءة؟",
                    "add a marker at the cut for colour review (marker only)".into(),
                ));
            }
        }
        let scale_jump = (b.scale_pct - a.scale_pct).abs();
        let aspect = |c: &ClipInfo| if c.src_w > 0 && c.src_h > 0 { Some(c.src_w as f64 / c.src_h as f64) } else { None };
        let aspect_jump = match (aspect(a), aspect(b)) {
            (Some(x), Some(y)) => (x - y).abs() / x.max(y),
            _ => 0.0,
        };
        if scale_jump > 25.0 || aspect_jump > 0.25 {
            flags.push(marker_flag(
                "scaleJump",
                "medium",
                b.start,
                b.end.min(b.start + tick(2.0)),
                format!(
                    "«{}» (scale {:.0}%, {}×{}) → «{}» (scale {:.0}%, {}×{}) at {:.1}s",
                    a.name,
                    a.scale_pct,
                    a.src_w,
                    a.src_h,
                    b.name,
                    b.scale_pct,
                    b.src_w,
                    b.src_h,
                    secs(b.start)
                ),
                0.82,
                vec!["framing/scale steps between neighbours break spatial continuity unless deliberate".into()],
                "قفزة مقاس؟",
                "add a marker at the cut for framing review (marker only)".into(),
            ));
        }
    }

    // Adjacent narration clips: measured loudness jumps (gain included).
    let mut narration: Vec<&ClipInfo> =
        input.audio.iter().filter(|a| !matches!(a.audio_type, Some(AudioType::Sfx) | Some(AudioType::Ambience) | Some(AudioType::Music))).collect();
    narration.sort_by_key(|a| a.start);
    let level = |a: &ClipInfo| input.measures.get(&a.clip.0).and_then(|m| m.lufs).map(|l| l + a.gain_db);
    for pair in narration.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if secs(b.start - a.end) > 2.0 {
            continue;
        }
        if let (Some(la), Some(lb)) = (level(a), level(b)) {
            let jump = (lb - la).abs();
            if jump > input.level_jump_db {
                flags.push(ContFlag {
                    id: String::new(),
                    kind: "audioLevelJump",
                    severity: if jump > 10.0 { "high" } else { "medium" },
                    start: b.start,
                    end: b.end.min(b.start + tick(2.0)),
                    evidence: format!(
                        "narration loudness jumps {la:.1} → {lb:.1} LUFS (Δ{jump:.1} dB, clip gain included) from «{}» to «{}» at {:.1}s",
                        a.name,
                        b.name,
                        secs(b.start)
                    ),
                    confidence: 0.88,
                    reasons: vec!["measured from source audio; a level step this size is audible as a different recording session".into()],
                    fix_command: "audio.matchConsistency",
                    fix_payload: json!({"clips": [a.clip.0, b.clip.0], "targetLufs": -14.0, "dryRun": false}),
                    fix_description: "match both clips to −14 LUFS with per-clip gain offsets (peak-capped)".into(),
                    fix_scope: "these two clips' gain only",
                });
            }
        }
    }

    // Ambience beds: gaps while narration continues, overlaps across tracks.
    let mut beds: Vec<&ClipInfo> = input.audio.iter().filter(|a| matches!(a.audio_type, Some(AudioType::Ambience) | Some(AudioType::Sfx))).collect();
    beds.sort_by_key(|a| a.start);
    if beds.len() >= 2 {
        let mut bed_cursor: Option<&ClipInfo> = None;
        for bed in &beds {
            if let Some(prev) = bed_cursor {
                if bed.start > prev.end && secs(bed.start - prev.end) > 2.0 {
                    let narrated = narration.iter().any(|n| n.start < bed.start && n.end > prev.end);
                    if narrated {
                        flags.push(marker_flag(
                            "sfxBedGap",
                            "medium",
                            prev.end,
                            bed.start,
                            format!(
                                "{:.1}s with no ambience/SFX bed between «{}» and «{}» while narration continues",
                                secs(bed.start - prev.end),
                                prev.name,
                                bed.name
                            ),
                            0.8,
                            vec!["the background bed dropping out mid-narration is audible; beds should change per scene, not vanish".into()],
                            "فجوة خلفية؟",
                            "add a marker at the bed gap (marker only; sfx.propose can fill beds per scene)".into(),
                        ));
                    }
                } else if bed.start < prev.end && secs(prev.end - bed.start) > 0.5 && bed.track_index != prev.track_index {
                    flags.push(marker_flag(
                        "sfxBedOverlap",
                        "low",
                        bed.start,
                        prev.end,
                        format!("ambience beds «{}» and «{}» overlap {:.1}s on different tracks", prev.name, bed.name, secs(prev.end - bed.start)),
                        0.8,
                        vec!["overlapping beds sum levels and can muddy the narration; crossfade or trim one".into()],
                        "تداخل خلفية؟",
                        "add a marker at the overlap (marker only)".into(),
                    ));
                }
            }
            if bed_cursor.is_none_or(|p| bed.end > p.end) {
                bed_cursor = Some(bed);
            }
        }
    }

    // Caption style inconsistency across enabled caption tracks.
    if input.caption_styles.len() >= 2 {
        let first = &input.caption_styles[0];
        for other in &input.caption_styles[1..] {
            let mut diffs = Vec::new();
            if other.font != first.font {
                diffs.push(format!("font {} vs {}", first.font, other.font));
            }
            if (other.size - first.size).abs() > 1.0 {
                diffs.push(format!("size {:.0} vs {:.0}", first.size, other.size));
            }
            if other.color != first.color {
                diffs.push("text colour".into());
            }
            if other.align != first.align || other.anchor != first.anchor {
                diffs.push(format!("position {}/{} vs {}/{}", first.align, first.anchor, other.align, other.anchor));
            }
            if other.kinetic != first.kinetic {
                diffs.push("kinetic on/off".into());
            }
            if !diffs.is_empty() {
                flags.push(marker_flag(
                    "captionStyleInconsistent",
                    "medium",
                    Tick::ZERO,
                    tick(1.0),
                    format!("caption tracks «{}» and «{}» differ: {}", first.track_name, other.track_name, diffs.join(", ")),
                    0.9,
                    vec!["two caption styles on screen read as two different videos; unify the style or disable one track".into()],
                    "ستايل كابشن؟",
                    "add a marker at the start for caption-style review (marker only)".into(),
                ));
            }
        }
    }
    if input.uncertain_caption_words > 0 {
        flags.push(marker_flag(
            "uncertainCaptions",
            if input.uncertain_caption_words > 20 { "high" } else { "medium" },
            Tick::ZERO,
            tick(1.0),
            format!(
                "{} caption word(s) below 0.60 recogniser confidence — review them before publishing (never auto-corrected)",
                input.uncertain_caption_words
            ),
            0.85,
            vec!["uncertain words are flagged, not guessed (§6); wrong captions hurt trust more than missing ones".into()],
            "كابشن غير مؤكد؟",
            "add a marker at the start for caption review (marker only)".into(),
        ));
    }

    // Missing/offline media on the timeline.
    for c in input.video.iter().chain(input.audio.iter()).filter(|c| c.offline) {
        flags.push(marker_flag(
            "missingMedia",
            "high",
            c.start,
            c.end,
            format!("«{}» on «{}» is offline/missing at {:.1}s", c.name, c.track_name, secs(c.start)),
            0.95,
            vec!["offline media exports as placeholder/black; relink before publishing".into()],
            "ميديا مفقودة؟",
            "add a marker at the offline clip (marker only; relink via media.relink / the asset manager)".into(),
        ));
    }

    // No-music guard violations (§32).
    for (start, end, what) in &input.music_violations {
        flags.push(marker_flag(
            "musicGuard",
            "high",
            *start,
            *end,
            format!("no-music guard: {what}"),
            0.9,
            vec!["production rule: SFX/ambience only, no music ever (§32); detection is type/track/name heuristics, not audio classification".into()],
            "موسيقى؟",
            "add a marker at the flagged clip (marker only; remove or retype it yourself)".into(),
        ));
    }

    flags.sort_by(|a, b| a.start.cmp(&b.start).then(a.kind.cmp(b.kind)));
    for (i, f) in flags.iter_mut().enumerate() {
        f.id = format!("{}-{}-{}", f.kind, f.start.0, i);
        f.confidence = cap_conf(f.confidence);
    }
    flags
}

fn continuity_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "continuity.check";
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?.clone();
    let dry_run = bool_p(p, "dryRun").unwrap_or(false);
    let confirm = p.get("confirm").and_then(Value::as_array).cloned();
    if !dry_run && confirm.is_none() {
        return Err(bad(cmd, "preview with `dryRun: true` first, then apply accepted fixes via `confirm` (assisted mode: nothing auto-applies)"));
    }
    let sample_frames = bool_p(p, "sampleFrames").unwrap_or(true);
    let measure_audio = bool_p(p, "measureAudio").unwrap_or(true);
    let level_jump_db = f64_p(p, "levelJumpDb").unwrap_or(6.0).clamp(1.0, 24.0);
    let exposure_jump = f64_p(p, "exposureJump").unwrap_or(0.25).clamp(0.05, 0.9);
    let (video, audio) = collect_clips(s);
    let mut warnings: Vec<String> = Vec::new();
    let mut measures: BTreeMap<u64, ClipMeasure> = BTreeMap::new();
    if sample_frames {
        let track_idx = picture_track(&video);
        let mut sampled = 0usize;
        for c in video.iter().filter(|c| Some(c.track_index) == track_idx && matches!(c.kind, ClipKind::Footage | ClipKind::Still)) {
            if sampled >= MAX_SCENE_SAMPLES {
                warnings.push(format!("frame sampling bounded at {MAX_SCENE_SAMPLES} clips; exposure jumps beyond that are unmeasured"));
                break;
            }
            if let Some((fw, fh, rgba)) = sample_frame(s, c, c.start + tick(c.duration() / 2.0), 320) {
                sampled += 1;
                measures.entry(c.clip.0).or_default().stats = Some(frame_stats(&rgba, fw, fh));
            }
        }
    } else {
        warnings.push("frame sampling off: exposure jumps are not checked".into());
    }
    if measure_audio {
        let mut measured = 0usize;
        for track in &q.audio_tracks {
            for it in track.items.iter().filter(|it| it.enabled) {
                if measured >= MAX_MEASURED_CLIPS {
                    break;
                }
                match crate::audio_intel::measure_clip(s, cmd, it) {
                    Ok(r) => {
                        measured += 1;
                        if r.integrated_lufs.is_finite() {
                            measures.entry(it.id.0).or_default().lufs = Some(r.integrated_lufs);
                        }
                    }
                    Err(e) => warnings.push(format!("audio loudness unmeasured for «{}»: {e}", it.name)),
                }
            }
        }
    } else {
        warnings.push("audio measurement off: level jumps are not checked".into());
    }
    let caption_styles: Vec<CaptionStyleSig> = q
        .caption_tracks
        .iter()
        .filter(|t| t.enabled)
        .map(|t| CaptionStyleSig {
            track_name: t.name.clone(),
            font: t.style.font.clone(),
            size: t.style.size,
            color: t.style.color,
            align: format!("{:?}", t.style.align),
            anchor: format!("{:?}", t.style.anchor),
            kinetic: t.style.kinetic.mode != filmcraft_project::KineticMode::Off,
        })
        .collect();
    let uncertain_caption_words: usize =
        q.caption_tracks.iter().filter(|t| t.enabled).flat_map(|t| t.captions.iter()).flat_map(|c| c.words.iter()).filter(|w| w.confidence < UNCERTAIN).count();
    let music_violations: Vec<(Tick, Tick, String)> = crate::proposal_backbone::music_violations(s)
        .iter()
        .map(|v| {
            let j = v.json();
            (
                Tick::from_seconds_f64(j["start"].as_f64().unwrap_or(0.0)),
                Tick::from_seconds_f64(j["end"].as_f64().unwrap_or(0.0)),
                j["message"].as_str().unwrap_or("music-typed clip").to_string(),
            )
        })
        .collect();
    let flags = continuity_flags(&ContinuityInput {
        video: &video,
        audio: &audio,
        measures: &measures,
        caption_styles: &caption_styles,
        uncertain_caption_words,
        music_violations,
        level_jump_db,
        exposure_jump,
    });

    let mut applied: Vec<Value> = Vec::new();
    if let Some(confirm) = &confirm {
        let mut batch: Vec<&ContFlag> = Vec::new();
        for entry in confirm {
            let id = entry.get("id").and_then(Value::as_str).ok_or_else(|| bad(cmd, "`confirm` entries need an `id`"))?;
            let Some(flag) = flags.iter().find(|f| f.id == id) else {
                return Err(bad(cmd, format!("no flag `{id}` in the current check; preview again and confirm from the current flags")));
            };
            if !batch.iter().any(|f| f.id == flag.id) {
                batch.push(flag);
            }
        }
        if !batch.is_empty() {
            let before = s.history.undo.len();
            for flag in &batch {
                match s.execute(flag.fix_command, flag.fix_payload.clone()) {
                    Ok(result) => applied.push(json!({"id": flag.id, "kind": flag.kind, "command": flag.fix_command, "result": result})),
                    Err(e) => {
                        fold_undo(s, before, "Continuity: Apply Fixes");
                        if s.history.undo.len() > before {
                            let _ = s.execute("edit.undo", json!({}));
                        }
                        return Err(bad(cmd, format!("fix for flag `{}` ({}) failed and the batch was rolled back: {e}", flag.id, flag.fix_command)));
                    }
                }
            }
            fold_undo(s, before, "Continuity: Apply Fixes");
            s.toast(format!("Continuity: {} fix(es) applied (one undo step)", applied.len()));
        }
    }
    let by_kind = {
        let mut m: BTreeMap<&str, usize> = BTreeMap::new();
        for f in &flags {
            *m.entry(f.kind).or_default() += 1;
        }
        m
    };
    Ok(json!({
        "dryRun": dry_run,
        "mode": "assisted",
        "engine": "rule-based",
        "note": "Continuity v1: measured loudness/brightness, clip/caption metadata and the no-music guard only. Character appearance, clothing, environment identity and motion direction need a vision model (future external-cost decision) and are not claimed.",
        "summary": {"flags": flags.len(), "byKind": by_kind},
        "warnings": warnings,
        "applied": applied.len(),
        "appliedFixes": applied,
        "flags": flags.iter().map(ContFlag::json).collect::<Vec<_>>(),
    }))
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "scene.analyze",
            label: "Scene Analysis Report…",
            menu: &["Sequence"],
            shortcut: None,
            params: r#"{"sampleFrames":bool=true (one sampled frame per scene: dominant colours, brightness, anonymous face boxes when a detector is available; never downloads a model),"measureAudio":bool=true (source-audio loudness of overlapping narration clips),"staticSeconds":5..300=20,"markdown":bool? (include a Markdown report)}"#,
            enabled: has_seq,
            run: scene_cmd,
            journal: false,
            named: crate::commands::NamedKeys::NONE,
        },
        CommandSpec {
            id: "thumbnail.propose",
            label: "Thumbnail Generator…",
            menu: &["Sequence"],
            shortcut: None,
            params: r#"{"dryRun":bool? (sample and score candidate frames and change nothing),"maxCandidates":1..12=6,"confirm":[{"id":str,"headline":str? (defaults to the opening spoken words verbatim),"layout":"faceRightTextLeft|faceLeftTextRight|centre"?,"shorts":bool? (1080x1920 instead of 1280x720),"path":str? (write the PNG there; omitted returns pngBase64)}]? (accepted candidates only)}"#,
            enabled: has_seq,
            run: thumbnail_cmd,
            journal: true,
            named: crate::commands::NamedKeys::NONE,
        },
        CommandSpec {
            id: "continuity.check",
            label: "Continuity Check…",
            menu: &["Sequence"],
            shortcut: None,
            params: r#"{"dryRun":bool? (check and report and change nothing),"sampleFrames":bool=true,"measureAudio":bool=true,"levelJumpDb":1..24=6,"exposureJump":0.05..0.9=0.25,"confirm":[{"id":str}]? (accepted flags only; fixes applied as ONE grouped undo and rolled back whole if any fails)}"#,
            enabled: has_seq,
            run: continuity_cmd,
            journal: true,
            named: crate::commands::NamedKeys::NONE,
        },
    ]
}

#[cfg(test)]
mod tests;
