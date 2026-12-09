//! Clip ▸ Smart Reframe… (AI Video Editing Studio, spec §14, slices F3+F4).
//!
//! `clip.smartReframe {clips?, aspect="9:16"|"1:1"|"4:5"|"16:9", subject="auto"|"group"|trackId,
//! motion="calm"|"default"|"responsive", keepOutTop=0, keepOutBottom=0, keepOutRight=0,
//! downloadModel=false, dryRun=false, wait=false}` analyses the selected (or named) video clips:
//! frames are sampled from the original media (~640 px wide, 4 samples/second), faces are
//! detected locally on the CPU (YuNet via tract, [`filmcraft_vision`]) and tracked anonymously,
//! and the pure crop-path engine composes a smoothed reframing proposal. Applying writes ordinary
//! editable Motion keyframes — Position keyframes following the crop centre plus a static Scale
//! (the crop size is constant per proposal; there is no animated zoom yet) — as exactly one undo
//! step ("Smart Reframe"). The crop is fitted inside the sequence frame, so a 9:16 proposal in a
//! 16:9 sequence pillarboxes until the sequence/export is set to 9:16; nothing is cut off silently.
//!
//! Preview before applying (§26 assisted mode): `dryRun: true` (with `wait: true`) returns the
//! proposal — tracks found with screen-time, proposed keyframes, per-segment confidence (never
//! 100%) and warnings, including keep-out bands that cannot be satisfied — and changes nothing.
//! The subject is chosen per shot automatically by default, or explicitly by the track id a
//! preview reported, or as group framing over every track found. Analysis runs as a cancellable
//! background job (`jobs.list` / `jobs.cancel`); if a target clip changed while analysis ran,
//! nothing is applied.
//!
//! The face model (YuNet, MIT licence, ~232 KB) is downloaded on first use into
//! `<data dir>/models/yunet-face/`, SHA-256 verified, never bundled — the same store pattern as
//! the speech models. `vision.models` reports size/source/licence/installed; hosts ask the user
//! before `vision.downloadModel` or `downloadModel: true`. Detection only: anonymous boxes, no
//! identification, no embeddings, ever. Tracking runs on the user's own real footage and outputs
//! keyframes only; it must never feed generation of imagery that violates the project's modesty
//! rule. No music is involved anywhere in this workflow.
//!
//! Refusals, all before anything changes: offline/missing media, locked track, disabled clip,
//! reversed or frame-held clips, animated/non-identity time remapping, nested sequences,
//! multicam, adjustment/graphic clips, missing video stream, animated Motion Scale/Anchor or a
//! rotated clip (the crop math is axis-aligned), and a build without the `face-tracking` feature
//! (unless a host installed a detector factory, which is also the test seam).

use std::sync::{Arc, Mutex};

use filmcraft_project::{ClipId, ItemId, ItemKind, Keyframe, Param, ParamValue, TrackId, TrackKind};
use filmcraft_time::{TICKS_PER_SECOND, Tick};
use filmcraft_vision::track::{AssocConfig, CropConfig, CropProposal, KeepOut, MotionPreset, Sample, Subject, TrackSummary, associate, crop_path, summarize};
use filmcraft_vision::{FaceBox, FaceDetector};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, bool_p, f64_p, has_seq, str_p, target_clips_p};
use crate::{EngineError, Result, Session};

const CMD: &str = "clip.smartReframe";

/// Longest side of analysed frames. YuNet's default input is 640; decoding wider only costs time.
const ANALYSIS_WIDTH: f64 = 640.0;
/// Samples per timeline second.
const SAMPLES_PER_SECOND: f64 = 4.0;
/// Most samples one job analyses (6 hours at the sample rate): a decode-time bound.
const MAX_SAMPLES: usize = 6 * 3600 * 4;
/// Mean absolute luma difference (0..=1) between consecutive samples that counts as a shot cut.
const SHOT_CUT_DIFF: f64 = 0.35;

/// Builds a fresh face detector for one analysis job. Hosts and tests install one on the session
/// ([`Session::face_detector`]); `None` means the YuNet model from the model store (feature
/// `face-tracking`). This is the seam that lets engine tests run with a fake detector — no real
/// model or face footage in CI.
pub type DetectorFactory = Arc<dyn Fn() -> std::result::Result<Box<dyn FaceDetector + Send>, String> + Send + Sync>;

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: CMD,
            label: "Smart Reframe…",
            menu: &["Clip"],
            shortcut: None,
            params: r#"{"clips":[id]?,"aspect":"9:16"|"1:1"|"4:5"|"16:9"="9:16","subject":"auto"|"group"|trackId="auto","motion":"calm"|"default"|"responsive"="calm","keepOutTop":0..0.9=0,"keepOutBottom":0..0.9=0,"keepOutRight":0..0.9=0,"downloadModel":bool=false,"dryRun":bool=false,"wait":bool=false}"#,
            enabled: has_video_selection,
            run: smart_reframe,
            journal: true,
            named: crate::commands::NamedKeys::NONE,
        },
        CommandSpec {
            id: "vision.models",
            label: "List Vision Models",
            menu: &[],
            shortcut: None,
            params: "{}",
            enabled: always,
            run: models,
            journal: false,
            named: crate::commands::NamedKeys::NONE,
        },
        CommandSpec {
            id: "vision.downloadModel",
            label: "Download Vision Model",
            menu: &[],
            shortcut: None,
            params: r#"{"model":"yunet-face"?}"#,
            enabled: can_download,
            run: download_model,
            journal: true,
            named: crate::commands::NamedKeys::NONE,
        },
    ]
}

fn has_video_selection(s: &Session) -> std::result::Result<(), String> {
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

/// Why face tracking can't run in this build.
pub(crate) const NO_FACE_TRACKING: &str = "face tracking is not available in this build (built without the `face-tracking` feature)";

fn can_download(_: &Session) -> std::result::Result<(), String> {
    if cfg!(feature = "vision-download") {
        Ok(())
    } else {
        Err("model downloads are not available in this build (built without the `vision-download` feature)".into())
    }
}

fn models(_: &mut Session, _: &Value) -> Result<Value> {
    let dir = crate::transcript::models_dir();
    Ok(json!({
        "available": filmcraft_vision::available(),
        "default": filmcraft_vision::models::DEFAULT_MODEL,
        "dir": dir.as_ref().map(|d| d.to_string_lossy().to_string()),
        "models": filmcraft_vision::models::catalogue().iter().map(|m| json!({
            "id": m.id, "name": m.name, "description": m.description,
            "license": m.license, "licenseUrl": m.license_url, "author": m.author,
            "source": m.source, "size": m.size(),
            "installed": dir.as_ref().is_some_and(|d| filmcraft_vision::models::installed(d, m)),
        })).collect::<Vec<_>>(),
    }))
}

/// Download a catalogue vision model into `<data dir>/models` (feature `vision-download`).
/// Hosts show the size, source and licence (`vision.models`) and ask before running this.
fn download_model(_: &mut Session, p: &Value) -> Result<Value> {
    let id = str_p(p, "model").unwrap_or(filmcraft_vision::models::DEFAULT_MODEL);
    let m = filmcraft_vision::models::find(id).ok_or_else(|| EngineError::Other(format!("unknown vision model \"{id}\"")))?;
    let dir = crate::transcript::models_dir().ok_or_else(|| EngineError::Other("no data directory for vision models".into()))?;
    #[cfg(feature = "vision-download")]
    {
        filmcraft_vision::models::download(&dir, m, &mut |_, _, _| true).map_err(|e| EngineError::Other(e.to_string()))?;
        Ok(json!({"model": m.id, "dir": filmcraft_vision::models::model_dir(&dir, m).to_string_lossy()}))
    }
    #[cfg(not(feature = "vision-download"))]
    {
        let _ = (m, dir);
        Err(EngineError::Other("model downloads are not available in this build (built without the `vision-download` feature)".into()))
    }
}

/// Which subject the crop follows, as asked for (group ids resolve after tracking).
#[derive(Clone, Copy, Debug, PartialEq)]
enum SubjectSel {
    Auto,
    Group,
    Track(u32),
}

#[derive(Clone, Copy, Debug)]
struct Opts {
    aspect: f32,
    aspect_name: &'static str,
    subject: SubjectSel,
    motion: MotionPreset,
    keep_out: KeepOut,
    download_model: bool,
    dry_run: bool,
    wait: bool,
}

fn parse_opts(p: &Value) -> Result<Opts> {
    let (aspect, aspect_name) = match str_p(p, "aspect") {
        None | Some("9:16") => (9.0 / 16.0, "9:16"),
        Some("1:1") => (1.0, "1:1"),
        Some("4:5") => (4.0 / 5.0, "4:5"),
        Some("16:9") => (16.0 / 9.0, "16:9"),
        Some(other) => return Err(bad(CMD, format!("`aspect` must be \"9:16\", \"1:1\", \"4:5\" or \"16:9\", got \"{other}\""))),
    };
    let subject = match p.get("subject") {
        None | Some(Value::Null) => SubjectSel::Auto,
        Some(Value::String(s)) if s == "auto" => SubjectSel::Auto,
        Some(Value::String(s)) if s == "group" => SubjectSel::Group,
        Some(v) => match v.as_u64().and_then(|n| u32::try_from(n).ok()) {
            Some(id) => SubjectSel::Track(id),
            None => return Err(bad(CMD, "`subject` must be \"auto\", \"group\" or a track id from a preview")),
        },
    };
    let motion = match str_p(p, "motion") {
        None | Some("calm") => MotionPreset::Calm,
        Some("default") => MotionPreset::Default,
        Some("responsive") => MotionPreset::Responsive,
        Some(other) => return Err(bad(CMD, format!("`motion` must be \"calm\", \"default\" or \"responsive\", got \"{other}\""))),
    };
    let keep = |key: &str| -> Result<f32> {
        match f64_p(p, key) {
            None => Ok(0.0),
            Some(x) if x.is_finite() && (0.0..=0.9).contains(&x) => Ok(x as f32),
            Some(x) => Err(bad(CMD, format!("`{key}` must be between 0 and 0.9, got {x}"))),
        }
    };
    let opts = Opts {
        aspect,
        aspect_name,
        subject,
        motion,
        keep_out: KeepOut { top_frac: keep("keepOutTop")?, bottom_frac: keep("keepOutBottom")?, right_frac: keep("keepOutRight")? },
        download_model: bool_p(p, "downloadModel").unwrap_or(false),
        dry_run: bool_p(p, "dryRun").unwrap_or(false),
        wait: bool_p(p, "wait").unwrap_or(false),
    };
    if opts.dry_run && !opts.wait {
        return Err(bad(CMD, "`dryRun` needs `wait: true` (there is no stored preview to apply later yet)"));
    }
    Ok(opts)
}

/// One video clip to analyse, with everything the worker needs captured up front.
#[derive(Clone)]
struct Target {
    clip: ClipId,
    track: TrackId,
    name: String,
    item: ItemId,
    source: filmcraft_media::SharedSource,
    src_w: u32,
    src_h: u32,
    start: Tick,
    duration: Tick,
    source_in: Tick,
    speed: f64,
    scale_to_frame: bool,
    /// Motion anchor in source pixels (NaN "auto" resolved to the source centre).
    anchor: (f64, f64),
    had_position_keys: bool,
    had_auto_reframe: bool,
}

/// Everything captured before analysis starts, so the worker never borrows the session and the
/// apply step can verify nothing changed under it.
#[derive(Clone)]
struct Captured {
    seq: ItemId,
    seq_w: u32,
    seq_h: u32,
    targets: Vec<Target>,
    opts: Opts,
}

/// A running Smart Reframe job; applied by [`poll`] when it finishes.
pub struct PendingReframe {
    pub job: u64,
    pub seq: ItemId,
    captured: Arc<Captured>,
    results: Arc<Mutex<Option<Analysis>>>,
    /// `Session::document_epoch` when the job started: ids mean something else in another project.
    pub epoch: u64,
}

/// The proposal for one clip: tracks, crop path, and the Motion values that realise it.
#[derive(Clone, Debug)]
struct ClipProposal {
    clip: ClipId,
    name: String,
    tracks: Vec<TrackSummary>,
    proposal: CropProposal,
    /// Static Motion Scale (percent) that fits the constant crop window inside the sequence frame.
    scale_pct: f64,
    /// (media time, Motion Position in sequence pixels) keyframes.
    position_keys: Vec<(Tick, (f64, f64))>,
    warnings: Vec<String>,
}

#[derive(Clone, Debug)]
struct Analysis {
    clips: Vec<ClipProposal>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn refuse(msg: impl Into<String>) -> EngineError {
    EngineError::Other(msg.into())
}

/// Collect and validate the targets. All-or-nothing: any unsupported target fails the command
/// before a job starts and nothing changes.
fn collect(s: &Session, p: &Value, opts: Opts) -> Result<Captured> {
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let chosen = match target_clips_p(s, p, CMD)? {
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
            return Err(refuse(format!("track {} is locked; unlock it to smart-reframe", track.name)));
        }
        if !it.enabled {
            return Err(refuse(format!("\"{}\" is disabled; enable it to smart-reframe", it.name)));
        }
        if it.reverse || it.frame_hold.is_some() {
            return Err(refuse(format!("\"{}\" is reversed or frame-held; Smart Reframe does not support that yet", it.name)));
        }
        if !it.speed.is_finite() || it.speed <= 0.0 {
            return Err(refuse(format!("\"{}\" has an unsupported speed", it.name)));
        }
        if it.multicam.is_some() {
            return Err(refuse(format!("\"{}\" is a multicam clip; Smart Reframe does not support multicam yet", it.name)));
        }
        if it.graphic.is_some() {
            return Err(refuse(format!("\"{}\" is a graphic clip; Smart Reframe needs recorded footage", it.name)));
        }
        if let Some(remap) = it.effect("time_remap")
            && remap.enabled
            && remap.param("speed").is_some_and(|sp| sp.is_animated() || (remap.f64_at("speed", Tick::ZERO) - 100.0).abs() > f64::EPSILON)
        {
            return Err(refuse(format!("\"{}\" has time remapping; Smart Reframe does not support that yet", it.name)));
        }
        let Some((root, media, _)) = s.project.resolve_media(it.item) else {
            let what = match s.project.item(it.item).map(|i| &i.kind) {
                Some(ItemKind::Sequence(_)) => "a nested sequence",
                Some(ItemKind::AdjustmentLayer { .. }) => "an adjustment layer",
                Some(ItemKind::Graphic { .. }) => "a graphic clip",
                _ => "not recorded media",
            };
            return Err(refuse(format!("\"{}\" is {what}; Smart Reframe needs a media clip with video", it.name)));
        };
        if media.offline {
            return Err(refuse(format!("\"{}\" is offline; relink its media before smart-reframing", it.name)));
        }
        if let Some(st) = s.media.offline_status(root)
            && st.reason != filmcraft_render::offline::OfflineReason::Unreadable
        {
            return Err(refuse(format!("\"{}\" is offline ({}); relink its media before smart-reframing", it.name, st.error)));
        }
        // The original media, never a proxy: prefer an own source so the job does not fight the
        // monitors for one decoder.
        let source = s
            .media
            .own_source(&s.project, root, &*s.services)
            .or_else(|| s.media.full_res_source(&s.project, root, &*s.services))
            .ok_or_else(|| refuse(format!("\"{}\": the original media can't be opened", it.name)))?;
        let video = source.info().video.clone().ok_or_else(|| refuse(format!("\"{}\" has no video stream", it.name)))?;
        if video.width == 0 || video.height == 0 {
            return Err(refuse(format!("\"{}\": its video stream reports no picture", it.name)));
        }
        // Motion state the apply step relies on. Animated Scale/Anchor or rotation would make
        // the constant-crop math wrong; refuse rather than silently flattening the user's work.
        let motion = it.effect("motion");
        let animated = |id: &str| motion.and_then(|m| m.param(id)).is_some_and(Param::is_animated);
        if animated("scale") || animated("scale_width") || animated("anchor") {
            return Err(refuse(format!("\"{}\" has animated Motion Scale/Anchor; Smart Reframe writes a static scale and does not support that yet", it.name)));
        }
        let rotation = motion.map_or(0.0, |m| m.f64_at("rotation", Tick::ZERO));
        if rotation.abs() > f64::EPSILON {
            return Err(refuse(format!("\"{}\" is rotated; Smart Reframe does not support rotated clips yet", it.name)));
        }
        let anchor = motion.map_or((f64::NAN, f64::NAN), |m| {
            let a = m.vec2_at("anchor", Tick::ZERO);
            (a.x, a.y)
        });
        let anchor =
            (if anchor.0.is_finite() { anchor.0 } else { video.width as f64 / 2.0 }, if anchor.1.is_finite() { anchor.1 } else { video.height as f64 / 2.0 });
        targets.push(Target {
            clip: *c,
            track: tid,
            name: it.name.clone(),
            item: it.item,
            source,
            src_w: video.width,
            src_h: video.height,
            start: it.start,
            duration: it.duration,
            source_in: it.source_in,
            speed: it.speed,
            scale_to_frame: it.scale_to_frame,
            anchor,
            had_position_keys: animated("position"),
            had_auto_reframe: it.effect("auto_reframe").is_some_and(|e| e.enabled),
        });
    }
    if targets.is_empty() {
        return Err(refuse("select a video clip in the timeline"));
    }
    let total_samples: usize = targets.iter().map(|t| sample_count(t)).sum();
    if total_samples > MAX_SAMPLES {
        return Err(refuse("the selected clips are too long to analyse in one job; select fewer or shorter clips"));
    }
    Ok(Captured { seq: seq_id, seq_w: q.settings.width, seq_h: q.settings.height, targets, opts })
}

fn duration_seconds(t: &Target) -> f64 {
    t.duration.0 as f64 / TICKS_PER_SECOND as f64
}

fn sample_count(t: &Target) -> usize {
    ((duration_seconds(t) * SAMPLES_PER_SECOND).ceil() as usize).max(1)
}

/// The detector for one job: the host-installed factory when present, else the YuNet model from
/// the store — downloaded first when the caller confirmed (`downloadModel`), with progress and
/// cancellation surfaced through the job.
fn make_detector(
    factory: &Option<DetectorFactory>,
    opts: &Opts,
    progress: &filmcraft_export::Progress,
) -> std::result::Result<Box<dyn FaceDetector + Send>, String> {
    if let Some(factory) = factory {
        return factory();
    }
    if !filmcraft_vision::available() {
        return Err(NO_FACE_TRACKING.into());
    }
    let dir = crate::transcript::models_dir().ok_or("no data directory for vision models")?;
    let m = filmcraft_vision::models::find(filmcraft_vision::models::DEFAULT_MODEL).ok_or("the face model is missing from the catalogue")?;
    if !filmcraft_vision::models::installed(&dir, m) {
        if !opts.download_model {
            return Err(format!(
                "the face model ({}, {} bytes, {} licence) is not downloaded yet; confirm the download to continue",
                m.name,
                m.size(),
                m.license
            ));
        }
        #[cfg(feature = "vision-download")]
        {
            use std::sync::atomic::Ordering;
            *lock(&progress.status) = format!("Downloading {} ({} bytes, {} licence)", m.name, m.size(), m.license);
            filmcraft_vision::models::download(&dir, m, &mut |done, total, _file| {
                if total > 0 {
                    *lock(&progress.status) = format!("Downloading face model: {}%", done * 100 / total.max(1));
                }
                !progress.cancel.load(Ordering::Relaxed)
            })
            .map_err(|e| e.to_string())?;
        }
        #[cfg(not(feature = "vision-download"))]
        {
            let _ = progress;
            return Err("model downloads are not available in this build (built without the `vision-download` feature)".into());
        }
    }
    filmcraft_vision::load(&dir, m.id).map_err(|e| e.to_string())
}

/// Analyse every target. Runs on the job thread (or synchronously for `wait`); honours
/// cancellation between samples.
fn analyse(captured: &Captured, factory: &Option<DetectorFactory>, progress: &filmcraft_export::Progress) -> std::result::Result<Analysis, String> {
    use std::sync::atomic::Ordering;
    let mut detector = make_detector(factory, &captured.opts, progress)?;
    let mut clips = Vec::new();
    let mut done: u64 = 0;
    for target in &captured.targets {
        let n = sample_count(target);
        let scale = (ANALYSIS_WIDTH / target.src_w.max(1) as f64).min(1.0) as f32;
        let mut samples: Vec<Sample> = Vec::with_capacity(n);
        let mut shot_cuts: Vec<f64> = Vec::new();
        let mut prev_luma: Option<Vec<f32>> = None;
        filmcraft_media::pending::take();
        for k in 0..n {
            if progress.cancel.load(Ordering::Relaxed) {
                return Err("stopped".into());
            }
            // Clip-relative timeline seconds of this sample (the crop path's clock).
            let t = (k as f64 / SAMPLES_PER_SECOND).min(duration_seconds(target));
            let media = target.source_in + Tick((t * target.speed * TICKS_PER_SECOND as f64).round() as i64);
            let frame = target
                .source
                .video_frame(filmcraft_media::FrameRequest { time: media, scale })
                .map_err(|e| format!("{}: can't decode frame at {t:.2}s: {e}", target.name))?;
            if filmcraft_media::pending::take() {
                return Err(format!("{}: its media is still loading; try again once it has loaded", target.name));
            }
            let rgba = frame.to_rgba8();
            let (fw, fh) = (frame.width, frame.height);
            if fw == 0 || fh == 0 || rgba.len() < fw as usize * fh as usize * 4 {
                return Err(format!("{}: decoder returned an empty frame at {t:.2}s", target.name));
            }
            // Packed RGB for the detector; boxes come back in analysis-frame pixels and are
            // scaled up to source pixels, the crop path's coordinate space.
            let mut rgb = Vec::with_capacity(fw as usize * fh as usize * 3);
            let mut luma = Vec::with_capacity((fw as usize * fh as usize).div_ceil(16));
            for (i, px) in rgba.chunks_exact(4).enumerate() {
                rgb.extend_from_slice(&px[..3]);
                if i % 16 == 0 {
                    luma.push((0.2126 * px[0] as f32 + 0.7152 * px[1] as f32 + 0.0722 * px[2] as f32) / 255.0);
                }
            }
            if let Some(prev) = &prev_luma
                && prev.len() == luma.len()
                && !luma.is_empty()
            {
                let diff = prev.iter().zip(&luma).map(|(a, b)| (a - b).abs() as f64).sum::<f64>() / luma.len() as f64;
                if diff > SHOT_CUT_DIFF {
                    shot_cuts.push(t);
                }
            }
            prev_luma = Some(luma);
            let sx = target.src_w as f32 / fw as f32;
            let sy = target.src_h as f32 / fh as f32;
            let faces: Vec<FaceBox> = detector
                .detect(&rgb, fw, fh)
                .map_err(|e| format!("{}: face detection failed at {t:.2}s: {e}", target.name))?
                .into_iter()
                .map(|f| FaceBox {
                    x: f.x * sx,
                    y: f.y * sy,
                    w: f.w * sx,
                    h: f.h * sy,
                    landmarks: f.landmarks.map(|(x, y)| (x * sx, y * sy)),
                    confidence: f.confidence,
                })
                .collect();
            samples.push(Sample { time: t, faces });
            done += 1;
            progress.done.store(done, Ordering::Relaxed);
            *lock(&progress.status) = format!("{}: analysing faces ({} of {})", target.name, k + 1, n);
        }
        clips.push(propose(captured, target, &samples, &shot_cuts));
    }
    Ok(Analysis { clips })
}

/// Turn one clip's samples into a proposal plus the Motion values that realise it.
fn propose(captured: &Captured, target: &Target, samples: &[Sample], shot_cuts: &[f64]) -> ClipProposal {
    let opts = &captured.opts;
    let tracks = associate(samples, &AssocConfig::default());
    let total = duration_seconds(target);
    let summaries: Vec<TrackSummary> = tracks.iter().map(|t| summarize(t, total, target.src_w as f32, target.src_h as f32)).collect();
    let subject = match opts.subject {
        SubjectSel::Auto => Subject::Auto,
        SubjectSel::Group => Subject::Group(tracks.iter().map(|t| t.id).collect()),
        SubjectSel::Track(id) => Subject::Track(id),
    };
    let mut config = CropConfig::new(target.src_w as f32, target.src_h as f32, opts.aspect);
    config.motion = opts.motion;
    config.keep_out = opts.keep_out;
    let proposal = crop_path(samples, &tracks, &subject, shot_cuts, &config);
    let (crop_w, crop_h) = config.crop_size();
    // Fit the constant crop window inside the sequence frame (pillar/letterbox when the target
    // aspect differs from the sequence's). Motion Scale is a percent; Scale to Frame Size
    // multiplies by its own fit factor in the renderer, so divide it back out.
    let fit =
        if target.scale_to_frame { (captured.seq_w as f64 / target.src_w.max(1) as f64).min(captured.seq_h as f64 / target.src_h.max(1) as f64) } else { 1.0 };
    let scale = ((captured.seq_w as f64 / crop_w as f64).min(captured.seq_h as f64 / crop_h as f64) / fit.max(1e-9)).max(0.0);
    let (seq_cx, seq_cy) = (captured.seq_w as f64 / 2.0, captured.seq_h as f64 / 2.0);
    let position_keys: Vec<(Tick, (f64, f64))> = proposal
        .keyframes
        .iter()
        .map(|k| {
            // Keyframe times are media time (effects evaluate at effect_time_at).
            let media = target.source_in + Tick((k.time * target.speed * TICKS_PER_SECOND as f64).round() as i64);
            let (cx, cy) = k.crop.center();
            let pos = (seq_cx - (cx as f64 - target.anchor.0) * scale * fit, seq_cy - (cy as f64 - target.anchor.1) * scale * fit);
            (media, pos)
        })
        .collect();
    let mut warnings = proposal.warnings.clone();
    if target.had_position_keys {
        warnings.push(format!("\"{}\" already has Motion Position keyframes; applying replaces them", target.name));
    }
    if target.had_auto_reframe {
        warnings.push(format!("\"{}\" has the Auto Reframe effect enabled; disable it so the two do not fight", target.name));
    }
    if (opts.aspect as f64 - captured.seq_w as f64 / captured.seq_h.max(1) as f64).abs() > 0.01 {
        warnings.push(format!(
            "target {} differs from the sequence frame ({}x{}); the crop is fitted inside it — set the sequence/export to {} to fill the frame",
            opts.aspect_name, captured.seq_w, captured.seq_h, opts.aspect_name
        ));
    }
    ClipProposal { clip: target.clip, name: target.name.clone(), tracks: summaries, proposal, scale_pct: scale * 100.0, position_keys, warnings }
}

fn result_json(job: u64, captured: &Captured, analysis: &Analysis, applied: bool) -> Value {
    json!({
        "job": job,
        "dryRun": captured.opts.dry_run,
        "applied": applied,
        "aspect": captured.opts.aspect_name,
        "clips": analysis.clips.iter().map(|c| json!({
            "clip": c.clip.0,
            "name": c.name,
            "tracks": c.tracks.iter().map(|t| json!({
                "id": t.id,
                "spanSeconds": t.span_s,
                "screenTime": t.screen_time_frac,
                "observations": t.observations,
                "meanConfidence": t.mean_confidence.min(0.99),
                "meanArea": t.mean_area_frac,
                "meanCenter": [t.mean_center.0, t.mean_center.1],
            })).collect::<Vec<_>>(),
            "subjectTracks": c.proposal.subject_tracks,
            "keyframes": c.proposal.keyframes.iter().zip(&c.position_keys).map(|(k, (media, pos))| json!({
                "time": k.time,
                "mediaTime": media.0,
                "crop": {"x": k.crop.x, "y": k.crop.y, "w": k.crop.w, "h": k.crop.h},
                "position": [pos.0, pos.1],
            })).collect::<Vec<_>>(),
            "scale": c.scale_pct,
            "segments": c.proposal.segments.iter().map(|s| json!({
                "start": s.start, "end": s.end,
                "confidence": s.confidence.min(0.99),
                "level": s.level,
                "reasons": s.reasons,
            })).collect::<Vec<_>>(),
            "warnings": c.warnings,
        })).collect::<Vec<_>>(),
        "warnings": analysis.clips.iter().flat_map(|c| c.warnings.iter().cloned()).collect::<Vec<_>>(),
    })
}

/// Verify the captured targets are unchanged and write the Motion keyframes as one undo step.
/// Returns the number of clips reframed.
fn apply(s: &mut Session, captured: &Captured, analysis: &Analysis) -> Result<usize> {
    let q = s.project.sequence(captured.seq).ok_or(EngineError::NoSequence)?;
    if q.settings.width != captured.seq_w || q.settings.height != captured.seq_h {
        return Err(refuse("the sequence frame size changed while analysing; nothing was changed"));
    }
    for target in &captured.targets {
        let Some((tid, it)) = q.find_item(target.clip) else {
            return Err(refuse(format!("\"{}\" changed while analysing; nothing was changed", target.name)));
        };
        let unchanged = tid == target.track
            && it.item == target.item
            && it.start == target.start
            && it.duration == target.duration
            && it.source_in == target.source_in
            && it.speed.to_bits() == target.speed.to_bits()
            && !it.reverse
            && it.frame_hold.is_none()
            && it.scale_to_frame == target.scale_to_frame
            && it.enabled;
        if !unchanged {
            return Err(refuse(format!("\"{}\" changed while analysing; nothing was changed", target.name)));
        }
        if q.track(tid).is_some_and(|t| t.locked) {
            return Err(refuse(format!("track {} is locked; nothing was changed", q.track(tid).map(|t| t.name.as_str()).unwrap_or("?"))));
        }
    }
    let reframed: Vec<&ClipProposal> = analysis.clips.iter().filter(|c| !c.position_keys.is_empty()).collect();
    if reframed.is_empty() {
        return Ok(0);
    }
    let writes: Vec<(ClipId, f64, Vec<(Tick, (f64, f64))>)> = reframed.iter().map(|c| (c.clip, c.scale_pct, c.position_keys.clone())).collect();
    let seq_id = captured.seq;
    let n = writes.len();
    s.edit("Smart Reframe", move |pr, _state| {
        let q = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
        for (clip, scale_pct, keys) in &writes {
            let Some((_, it)) = q.find_item_mut(*clip) else {
                return Err(refuse("a clip changed while analysing; nothing was changed"));
            };
            if it.effect("motion").is_none() {
                if let Some(def) = filmcraft_project::find_effect("motion") {
                    it.effects.insert(0, def.instance());
                }
            }
            let Some(motion) = it.effect_mut("motion") else {
                return Err(refuse("a clip has no Motion effect; nothing was changed"));
            };
            motion.enabled = true;
            if let Some(scale) = motion.param_mut("scale") {
                *scale = Param::new(ParamValue::Float(*scale_pct));
            }
            if let Some(uniform) = motion.param_mut("uniform_scale") {
                *uniform = Param::new(ParamValue::Bool(true));
            }
            if let Some(position) = motion.param_mut("position") {
                let mut keyframes: Vec<Keyframe> = keys
                    .iter()
                    .map(|(t, pos)| {
                        let mut k = Keyframe::new(*t, ParamValue::Vec2(filmcraft_geom::Vec2::new(pos.0, pos.1)));
                        k.interp = filmcraft_project::Interpolation::AutoBezier;
                        k
                    })
                    .collect();
                keyframes.sort_by_key(|k| k.time);
                keyframes.dedup_by_key(|k| k.time);
                position.value = keyframes.first().map(|k| k.value.clone()).unwrap_or(position.value.clone());
                position.keyframes = keyframes;
            }
        }
        pr.sequence(seq_id).ok_or(EngineError::NoSequence)?.check().map_err(EngineError::Other)?;
        Ok(())
    })?;
    Ok(n)
}

fn smart_reframe(s: &mut Session, p: &Value) -> Result<Value> {
    let opts = parse_opts(p)?;
    if s.face_detector.is_none() && !filmcraft_vision::available() {
        return Err(refuse(NO_FACE_TRACKING));
    }
    let captured = Arc::new(collect(s, p, opts)?);
    if s.reframe_jobs.iter().any(|j| j.seq == captured.seq) {
        return Err(refuse("Smart Reframe is already running on this sequence"));
    }
    let total: usize = captured.targets.iter().map(sample_count).sum();
    let id = s.next_job_id();
    let label = format!("Smart Reframe ({} clip{})", captured.targets.len(), if captured.targets.len() == 1 { "" } else { "s" });
    let job = crate::Job::new(id, label, crate::JobKind::Other);
    job.progress.total.store(total as u64, std::sync::atomic::Ordering::Relaxed);
    let results: Arc<Mutex<Option<Analysis>>> = Arc::default();
    let factory = s.face_detector.clone();
    let (prog, res, out, cap) = (job.progress.clone(), job.result.clone(), results.clone(), captured.clone());
    let run = move || {
        use std::sync::atomic::Ordering;
        let t0 = web_time::Instant::now();
        let analysed = analyse(&cap, &factory, &prog);
        let secs = t0.elapsed().as_secs_f64();
        let r = match analysed {
            Ok(analysis) => {
                let n_tracks: usize = analysis.clips.iter().map(|c| c.tracks.len()).sum();
                let n_keys: usize = analysis.clips.iter().map(|c| c.position_keys.len()).sum();
                *lock(&prog.status) = format!("Found {n_tracks} face track(s), {n_keys} keyframe(s) proposed ({secs:.1}s)");
                *lock(&out) = Some(analysis);
                Ok(filmcraft_export::Report { path: String::new(), frames: prog.done.load(Ordering::Relaxed), seconds: secs, bytes: 0, ..Default::default() })
            }
            Err(e) => {
                *lock(&prog.status) = if e == "stopped" { "Stopped: nothing was changed".into() } else { e.clone() };
                Err(e)
            }
        };
        *lock(&res) = Some(r);
        prog.finished.store(true, Ordering::Relaxed);
    };
    let run = crate::export_tools::guard_job(job.progress.clone(), job.result.clone(), run);
    s.jobs.push(job);
    if opts.dry_run || opts.wait || cfg!(target_arch = "wasm32") {
        run();
        if let Some(Err(e)) = s.jobs.iter().find(|j| j.id == id).and_then(|j| lock(&j.result).clone()) {
            return Err(refuse(e));
        }
        let analysis = lock(&results).take().ok_or_else(|| refuse("face analysis produced no result"))?;
        if opts.dry_run {
            return Ok(result_json(id, &captured, &analysis, false));
        }
        let n = apply(s, &captured, &analysis)?;
        report(s, &analysis, n);
        return Ok(result_json(id, &captured, &analysis, n > 0));
    }
    s.reframe_jobs.push(PendingReframe { job: id, seq: captured.seq, captured, results, epoch: s.document_epoch });
    std::thread::Builder::new().name("filmcraft-smart-reframe".into()).spawn(run).map_err(|e| EngineError::Other(e.to_string()))?;
    Ok(json!({"job": id, "samples": total}))
}

fn report(s: &mut Session, analysis: &Analysis, reframed: usize) {
    if reframed == 0 {
        s.toast("Smart Reframe: no face track found; nothing was changed");
    } else {
        let keys: usize = analysis.clips.iter().map(|c| c.position_keys.len()).sum();
        s.toast(format!("Smart Reframe: reframed {reframed} clip(s) with {keys} Motion keyframe(s)"));
    }
    for w in analysis.clips.iter().flat_map(|c| c.warnings.iter()) {
        s.toast(w.clone());
    }
}

/// Apply finished jobs (one undo step each) and drop finished / cancelled ones. Called once per
/// UI frame from [`Session::poll_persistence`].
pub fn poll(s: &mut Session) {
    use std::sync::atomic::Ordering;
    let mut i = 0;
    while i < s.reframe_jobs.len() {
        let job = s.jobs.iter().find(|j| j.id == s.reframe_jobs[i].job);
        let finished = job.is_none_or(|j| j.progress.finished.load(Ordering::Relaxed));
        let cancelled = job.is_some_and(|j| j.progress.cancel.load(Ordering::Relaxed));
        if !finished {
            i += 1;
            continue;
        }
        let pj = s.reframe_jobs.remove(i);
        let Some(analysis) = lock(&pj.results).take().filter(|_| !cancelled) else { continue };
        if pj.epoch != s.document_epoch {
            s.error_toast(CMD, "Smart Reframe: the project was replaced; nothing was changed");
            continue;
        }
        match apply(s, &pj.captured, &analysis) {
            Ok(n) => report(s, &analysis, n),
            Err(e) => s.error_toast(CMD, format!("Smart Reframe: {e}")),
        }
    }
}

#[cfg(test)]
mod tests;
