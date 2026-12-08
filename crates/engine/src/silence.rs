//! Clip ▸ Remove Silence… (AI Video Editing Studio, spec §3).
//!
//! `clip.removeSilence {clips?, thresholdMode="fixed"|"adaptive", thresholdDb=-45,
//! minSilenceSeconds=0.7, keepSeconds=0.15, minSpeechSeconds=0.03, removeLeading=true,
//! removeTrailing=true, ripple=true, dryRun=false, wait=false}` analyses the decoded source
//! audio of the selected (or named) clips with the energy detector in
//! [`filmcraft_audio_dsp::silence`] — no transcript needed — and removes the qualifying silent
//! ranges. Selected clips expand to their link group, so selecting only the video half of a
//! linked pair works; ranges are extracted (ripple, the default) from the selected/linked
//! tracks and every unlocked sync-locked track and caption track, or lifted (gaps left) with
//! `ripple: false`. Non-sync-locked tracks are never cut; when one would fall out of sync the
//! result carries a warning naming it.
//!
//! Analysis runs as a cancellable background job (`jobs.list` / `jobs.cancel`), reading the
//! original media (never a proxy, never the offline slate) in bounded chunks. `wait: true`
//! runs it synchronously and returns the full result; `dryRun: true` (with `wait: true`)
//! reports the proposed cuts with a confidence per range and changes nothing, so cuts can be
//! previewed before they are applied. Applying is exactly one undo step ("Remove Silence");
//! if a target clip changed while analysis ran, nothing is applied.
//!
//! MVP refusals, all before anything changes: offline/missing media, locked selected/linked
//! tracks, disabled audio, reversed or frame-held clips, animated/non-identity time remapping,
//! nested sequences, multicam, adjustment/graphic clips, missing audio streams or source
//! channels, and audio targets that overlap each other in time (intersection semantics are a
//! follow-up). Positive clip speed is supported by mapping ranges through the speed. Clip
//! gain, effects and mixer state are not applied: this measures the source audio the clip
//! plays. No music is involved anywhere in this workflow — silence is measured, not scored.

use std::sync::{Arc, Mutex};

use filmcraft_audio_dsp::silence::{SilenceAnalyzer, SilenceOptions, ThresholdMode};
use filmcraft_project::{ClipId, ItemId, ItemKind, TrackId, TrackKind};
use filmcraft_time::{FrameRate, TICKS_PER_SECOND, Tick, TimeRange};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, bool_p, has_seq, str_p, target_clips_p};
use crate::{EngineError, Result, Session};

const CMD: &str = "clip.removeSilence";

/// Most source audio one job analyses (6 hours): a decode-time bound, reported as an error
/// rather than truncating silently.
const MAX_ANALYSED_SECONDS: f64 = 6.0 * 3600.0;

/// Analysis reads at most this rate; faster sources are resampled down by the media source.
const MAX_ANALYSIS_RATE: u32 = 48_000;

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "Remove Silence…",
        menu: &["Clip"],
        shortcut: None,
        params: r#"{"clips":[id]?,"thresholdMode":"fixed"|"adaptive"="fixed","thresholdDb":-90..-5=-45,"minSilenceSeconds":0.05..60=0.7,"keepSeconds":0..10=0.15,"minSpeechSeconds":0..2=0.03,"removeLeading":bool=true,"removeTrailing":bool=true,"ripple":bool=true,"dryRun":bool=false,"wait":bool=false}"#,
        enabled: has_audio_selection,
        run: remove_silence,
        journal: true,
        named: crate::commands::NamedKeys::NONE,
    }]
}

fn has_audio_selection(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    let q = s.active_sequence().ok_or("no sequence is open")?;
    let links: Vec<u64> = s.state.selection.iter().filter_map(|c| q.find_item(*c)).filter_map(|(_, it)| it.link).collect();
    let any = q.audio_tracks.iter().flat_map(|t| t.items.iter()).any(|it| {
        it.enabled && (s.state.selection.contains(&it.id) || it.link.is_some_and(|l| links.contains(&l)))
    });
    if any { Ok(()) } else { Err("select a clip with linked audio".into()) }
}

/// Validated command options. Durations are timeline (output) seconds.
#[derive(Clone, Copy, Debug)]
struct Opts {
    mode: ThresholdMode,
    threshold_db: f64,
    min_silence_s: f64,
    keep_s: f64,
    min_speech_s: f64,
    remove_leading: bool,
    remove_trailing: bool,
    ripple: bool,
    dry_run: bool,
    wait: bool,
}

fn num_p(p: &Value, key: &str, default: f64, min: f64, max: f64) -> Result<f64> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => {
            let x = v.as_f64().ok_or_else(|| bad(CMD, format!("`{key}` must be a number")))?;
            if !x.is_finite() || !(min..=max).contains(&x) {
                return Err(bad(CMD, format!("`{key}` must be between {min} and {max}, got {x}")));
            }
            Ok(x)
        }
    }
}

fn parse_opts(p: &Value) -> Result<Opts> {
    let mode = match str_p(p, "thresholdMode") {
        None | Some("fixed") => ThresholdMode::Fixed,
        Some("adaptive") => ThresholdMode::Adaptive,
        Some(other) => return Err(bad(CMD, format!("`thresholdMode` must be \"fixed\" or \"adaptive\", got \"{other}\""))),
    };
    let opts = Opts {
        mode,
        threshold_db: num_p(p, "thresholdDb", -45.0, -90.0, -5.0)?,
        min_silence_s: num_p(p, "minSilenceSeconds", 0.7, 0.05, 60.0)?,
        keep_s: num_p(p, "keepSeconds", 0.15, 0.0, 10.0)?,
        min_speech_s: num_p(p, "minSpeechSeconds", 0.03, 0.0, 2.0)?,
        remove_leading: bool_p(p, "removeLeading").unwrap_or(true),
        remove_trailing: bool_p(p, "removeTrailing").unwrap_or(true),
        ripple: bool_p(p, "ripple").unwrap_or(true),
        dry_run: bool_p(p, "dryRun").unwrap_or(false),
        wait: bool_p(p, "wait").unwrap_or(false),
    };
    if opts.dry_run && !opts.wait {
        return Err(bad(CMD, "`dryRun` needs `wait: true` (there is no stored preview to apply later yet)"));
    }
    Ok(opts)
}

/// One audio clip to analyse, with everything the worker needs captured up front.
#[derive(Clone)]
struct Target {
    clip: ClipId,
    track: TrackId,
    name: String,
    /// The track item's project item (may be a subclip).
    item: ItemId,
    source: filmcraft_media::SharedSource,
    audio_stream: usize,
    stream_rate: u32,
    channels: Vec<usize>,
    start: Tick,
    duration: Tick,
    source_in: Tick,
    speed: f64,
    link: Option<u64>,
    source_channels: Vec<u16>,
}

/// Everything captured before analysis starts, so the worker never borrows the session and the
/// apply step can verify nothing changed under it.
#[derive(Clone)]
struct Captured {
    seq: ItemId,
    frame_rate: FrameRate,
    targets: Vec<Target>,
    /// Tracks holding a selected or linked clip: the tracks ranges are cut from.
    target_tracks: Vec<TrackId>,
    /// Timeline spans of every selected/linked clip (whole-clip removal guard).
    spans: Vec<TimeRange>,
    opts: Opts,
}

/// A running Remove Silence job; applied by [`poll`] when it finishes.
pub struct PendingSilence {
    pub job: u64,
    pub seq: ItemId,
    captured: Arc<Captured>,
    results: Arc<Mutex<Option<Analysis>>>,
    /// `Session::document_epoch` when the job started: ids mean something else in another project.
    pub epoch: u64,
}

/// Proposed cuts for one clip (timeline ranges, before the edit).
#[derive(Clone, Debug)]
struct ClipCuts {
    clip: ClipId,
    name: String,
    threshold_db: f32,
    all_silent: bool,
    ranges: Vec<(TimeRange, f32)>,
}

#[derive(Clone, Debug)]
struct Analysis {
    clips: Vec<ClipCuts>,
    /// All proposed ranges merged, timeline time before the edit.
    ranges: Vec<TimeRange>,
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
    // Expand to full link groups so selecting one half of a linked pair is enough.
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
        return Err(refuse("select a clip with linked audio"));
    }
    let mut target_tracks: Vec<TrackId> = Vec::new();
    let mut spans = Vec::new();
    for c in &expanded {
        let (tid, it) = q.find_item(*c).ok_or_else(|| refuse("a selected clip is no longer in the sequence"))?;
        let track = q.track(tid).ok_or_else(|| refuse("a selected clip's track is missing"))?;
        if track.locked {
            return Err(refuse(format!("track {} is locked; unlock it to remove silence", track.name)));
        }
        if it.reverse || it.frame_hold.is_some() {
            return Err(refuse(format!("\"{}\" is reversed or frame-held; Remove Silence does not support that yet", it.name)));
        }
        if !it.speed.is_finite() || it.speed <= 0.0 {
            return Err(refuse(format!("\"{}\" has an unsupported speed", it.name)));
        }
        if it.multicam.is_some() {
            return Err(refuse(format!("\"{}\" is a multicam clip; Remove Silence does not support multicam yet", it.name)));
        }
        if it.graphic.is_some() {
            return Err(refuse(format!("\"{}\" is a graphic clip; Remove Silence needs recorded audio", it.name)));
        }
        if let Some(remap) = it.effect("time_remap")
            && remap.enabled
            && remap.param("speed").is_some_and(|sp| sp.is_animated() || (remap.f64_at("speed", Tick::ZERO) - 100.0).abs() > f64::EPSILON)
        {
            return Err(refuse(format!("\"{}\" has time remapping; Remove Silence does not support that yet", it.name)));
        }
        if !target_tracks.contains(&tid) {
            target_tracks.push(tid);
        }
        spans.push(it.range());
    }
    // Audio targets: the audio-track items of the expanded set.
    let mut targets: Vec<Target> = Vec::new();
    let mut saw_audio = false;
    for c in &expanded {
        let (tid, it) = q.find_item(*c).ok_or_else(|| refuse("a selected clip is no longer in the sequence"))?;
        let track = q.track(tid).ok_or_else(|| refuse("a selected clip's track is missing"))?;
        if track.kind != TrackKind::Audio {
            continue;
        }
        saw_audio = true;
        if !it.enabled {
            return Err(refuse(format!("\"{}\" is disabled; enable it to remove silence", it.name)));
        }
        let Some((root, media, _)) = s.project.resolve_media(it.item) else {
            let what = match s.project.item(it.item).map(|i| &i.kind) {
                Some(ItemKind::Sequence(_)) => "a nested sequence",
                Some(ItemKind::AdjustmentLayer { .. }) => "an adjustment layer",
                Some(ItemKind::Graphic { .. }) => "a graphic clip",
                _ => "not recorded media",
            };
            return Err(refuse(format!("\"{}\" is {what}; Remove Silence needs a media clip with audio", it.name)));
        };
        if media.offline {
            return Err(refuse(format!("\"{}\" is offline; relink its media before removing silence", it.name)));
        }
        if let Some(st) = s.media.offline_status(root)
            && st.reason != filmcraft_render::offline::OfflineReason::Unreadable
        {
            return Err(refuse(format!("\"{}\" is offline ({}); relink its media before removing silence", it.name, st.error)));
        }
        // The original media, never a proxy: prefer an own source so the job does not fight the
        // monitors for one decoder.
        let source = s
            .media
            .own_source(&s.project, root, &*s.services)
            .or_else(|| s.media.full_res_source(&s.project, root, &*s.services))
            .ok_or_else(|| refuse(format!("\"{}\": the original media can't be opened", it.name)))?;
        let stream = source
            .info()
            .audio_streams
            .get(it.audio_stream)
            .ok_or_else(|| refuse(format!("\"{}\" has no audio stream {}", it.name, it.audio_stream)))?;
        if stream.sample_rate == 0 || stream.channels == 0 {
            return Err(refuse(format!("\"{}\": its audio stream reports no samples", it.name)));
        }
        let stream_rate = stream.sample_rate;
        let stream_channels = stream.channels;
        let channels: Vec<usize> = if it.source_channels.is_empty() {
            (0..stream.channels.min(2) as usize).collect()
        } else {
            let mut v: Vec<usize> = Vec::new();
            for &ch in &it.source_channels {
                if u32::from(ch) >= stream_channels {
                    return Err(refuse(format!(
                        "\"{}\" plays source channel {ch} but its audio stream has {} channel(s)",
                        it.name, stream_channels
                    )));
                }
                if !v.contains(&(ch as usize)) {
                    v.push(ch as usize);
                }
            }
            v
        };
        targets.push(Target {
            clip: *c,
            track: tid,
            name: it.name.clone(),
            item: it.item,
            source,
            audio_stream: it.audio_stream,
            stream_rate: stream_rate,
            channels,
            start: it.start,
            duration: it.duration,
            source_in: it.source_in,
            speed: it.speed,
            link: it.link,
            source_channels: it.source_channels.clone(),
        });
    }
    if !saw_audio || targets.is_empty() {
        return Err(refuse("select a clip with linked audio"));
    }
    // Overlapping audio targets need intersection semantics (only cut where every playing
    // selected track is silent); refuse rather than approximating with a union.
    let mut spans_sorted: Vec<(Tick, Tick, &str)> = targets.iter().map(|t| (t.start, t.start + t.duration, t.name.as_str())).collect();
    spans_sorted.sort_by_key(|x| x.0);
    for w in spans_sorted.windows(2) {
        if w[1].0 < w[0].1 {
            return Err(refuse(format!(
                "\"{}\" and \"{}\" overlap in time; Remove Silence does not support overlapping audio clips yet",
                w[0].2, w[1].2
            )));
        }
    }
    let total_source_seconds: f64 = targets.iter().map(|t| t.duration.0 as f64 / TICKS_PER_SECOND as f64 * t.speed).sum();
    if total_source_seconds > MAX_ANALYSED_SECONDS {
        return Err(refuse("the selected clips are too long to analyse in one job; select fewer or shorter clips"));
    }
    Ok(Captured { seq: seq_id, frame_rate: q.settings.frame_rate, targets, target_tracks, spans, opts })
}

/// Sample index of media time `t` at `rate`, rounding down (`ceil` rounds up), clamped at 0.
fn sample_at(t: Tick, rate: u32, ceil: bool) -> i64 {
    let num = t.0 as i128 * rate as i128;
    let den = TICKS_PER_SECOND as i128;
    let v = if ceil && num % den != 0 && num > 0 { num / den + 1 } else { num.div_euclid(den) };
    v.clamp(0, i64::MAX as i128) as i64
}

/// Media tick of sample index `sample` at `rate`, rounded to the nearest tick.
fn tick_at_sample(sample: i64, rate: u32) -> Tick {
    let num = sample as i128 * TICKS_PER_SECOND as i128;
    let den = rate.max(1) as i128;
    Tick(((num + den / 2) / den).clamp(i64::MIN as i128, i64::MAX as i128) as i64)
}

/// Snap `t` up/down to a sequence frame boundary (inward snapping keeps the requested padding).
fn snap_up(t: Tick, fd: Tick) -> Tick {
    let fd = fd.0.max(1);
    Tick(t.0.div_euclid(fd) * fd + if t.0.rem_euclid(fd) == 0 { 0 } else { fd })
}
fn snap_down(t: Tick, fd: Tick) -> Tick {
    let fd = fd.0.max(1);
    Tick(t.0.div_euclid(fd) * fd)
}

/// Analyse every target. Runs on the job thread (or synchronously for `wait`); reports progress
/// in analysed samples and honours cancellation between chunks.
fn analyse(captured: &Captured, progress: &filmcraft_export::Progress) -> std::result::Result<Analysis, String> {
    use std::sync::atomic::Ordering;
    let opts = captured.opts;
    let fd = captured.frame_rate.frame_duration();
    let mut clips = Vec::new();
    let mut all_ranges: Vec<TimeRange> = Vec::new();
    let mut done_samples: u64 = 0;
    for target in &captured.targets {
        let rate = target.stream_rate.min(MAX_ANALYSIS_RATE).max(1);
        let source_out = target.source_in + Tick((target.duration.0 as f64 * target.speed).round() as i64);
        let first = sample_at(target.source_in, rate, false);
        let last = sample_at(source_out, rate, true).max(first);
        // Durations in the options are timeline seconds; the detector sees source audio, which
        // runs `speed` times longer.
        let frames = |seconds: f64| (seconds * target.speed * 100.0).round().max(0.0) as usize;
        let detector_opts = SilenceOptions {
            frame_samples: (rate / 100).max(1) as usize,
            threshold_mode: opts.mode,
            threshold_db: opts.threshold_db as f32,
            hysteresis_db: 6.0,
            min_silence_frames: frames(opts.min_silence_s).max(1),
            keep_frames: frames(opts.keep_s),
            min_speech_frames: frames(opts.min_speech_s).max(1),
            remove_leading: opts.remove_leading,
            remove_trailing: opts.remove_trailing,
        };
        let mut analyzer = SilenceAnalyzer::new(detector_opts, target.channels.len()).map_err(|e| format!("{}: {e}", target.name))?;
        filmcraft_media::pending::take();
        let chunk = (rate as usize * 5).max(1);
        let mut pos = first;
        while pos < last {
            if progress.cancel.load(Ordering::Relaxed) {
                return Err("stopped".into());
            }
            let want = ((last - pos) as usize).min(chunk);
            let buf = target
                .source
                .audio_stream(target.audio_stream, pos, want, rate)
                .map_err(|e| format!("{}: can't decode audio at sample {pos}: {e}", target.name))?;
            if filmcraft_media::pending::take() {
                return Err(format!("{}: its media is still loading; try again once it has loaded", target.name));
            }
            if buf.sample_rate != rate {
                return Err(format!("{}: decoder returned {} Hz audio, expected {rate} Hz", target.name, buf.sample_rate));
            }
            if buf.frames() < want {
                return Err(format!("{}: its media ends inside the clip (short audio read)", target.name));
            }
            let slices: Vec<&[f32]> = target
                .channels
                .iter()
                .map(|&ch| buf.channels.get(ch).map(|c| &c[..]).ok_or_else(|| format!("{}: decoded audio has no channel {ch}", target.name)))
                .collect::<std::result::Result<_, _>>()?;
            analyzer.push_planar(&slices).map_err(|e| format!("{}: {e}", target.name))?;
            pos += want as i64;
            done_samples += want as u64;
            progress.done.store(done_samples, Ordering::Relaxed);
            *lock(&progress.status) = format!("{}: analysing silence", target.name);
        }
        let analysis = analyzer.finish();
        let mut ranges = Vec::new();
        for r in &analysis.ranges {
            // Sample range → media ticks → timeline ticks through the clip's speed, clamped to
            // the clip, then frame-snapped inward so rounding never eats the padding.
            let media_lo = tick_at_sample(first + r.range.start as i64, rate).max(target.source_in);
            let media_hi = tick_at_sample(first + r.range.end as i64, rate).min(source_out);
            let to_timeline = |media: Tick| target.start + Tick(((media - target.source_in).0 as f64 / target.speed).round() as i64);
            let lo = snap_up(to_timeline(media_lo).max(target.start), fd);
            let hi = snap_down(to_timeline(media_hi).min(target.start + target.duration), fd);
            if hi - lo >= fd {
                ranges.push((TimeRange::from_bounds(lo, hi), r.confidence));
            }
        }
        all_ranges.extend(ranges.iter().map(|(r, _)| *r));
        clips.push(ClipCuts { clip: target.clip, name: target.name.clone(), threshold_db: analysis.threshold_db, all_silent: analysis.all_silent, ranges });
    }
    Ok(Analysis { clips, ranges: filmcraft_edit::transcript::merge_ranges(all_ranges) })
}

fn result_json(job: u64, captured: &Captured, analysis: &Analysis, removed: Tick, warnings: &[String]) -> Value {
    let removed_seconds = removed.0 as f64 / TICKS_PER_SECOND as f64;
    json!({
        "job": job,
        "dryRun": captured.opts.dry_run,
        "ripple": captured.opts.ripple,
        "clips": analysis.clips.iter().map(|c| json!({
            "clip": c.clip.0,
            "name": c.name,
            "thresholdDb": c.threshold_db,
            "allSilent": c.all_silent,
            "ranges": c.ranges.iter().map(|(r, conf)| json!({"start": r.start.0, "end": r.end().0, "confidence": (f64::from(*conf) * 1000.0).round() / 1000.0})).collect::<Vec<_>>(),
            "removedTicks": c.ranges.iter().map(|(r, _)| r.duration.0).sum::<i64>(),
        })).collect::<Vec<_>>(),
        "ranges": analysis.ranges.iter().map(|r| json!({"start": r.start.0, "end": r.end().0})).collect::<Vec<_>>(),
        "removed": analysis.ranges.len(),
        "removedTicks": removed.0,
        "removedSeconds": removed_seconds,
        "warnings": warnings,
    })
}

/// Tracks that would fall out of sync: not targeted, not sync-locked, with material at or after
/// a removed range. Only meaningful in ripple mode.
fn desync_warnings(q: &filmcraft_project::Sequence, captured: &Captured, ranges: &[TimeRange]) -> Vec<String> {
    if !captured.opts.ripple || ranges.is_empty() {
        return Vec::new();
    }
    let first = ranges.iter().map(|r| r.start).min().unwrap_or(Tick::ZERO);
    let mut names: Vec<String> = Vec::new();
    for t in q.all_tracks() {
        if captured.target_tracks.contains(&t.id) || t.sync_lock {
            continue;
        }
        if t.items.iter().any(|i| i.end() > first) {
            names.push(t.name.clone());
        }
    }
    for ct in &q.caption_tracks {
        if !ct.sync_lock && ct.captions.iter().any(|c| c.end() > first) {
            names.push(ct.name.clone());
        }
    }
    if names.is_empty() {
        Vec::new()
    } else {
        vec![format!(
            "track(s) {} are not sync-locked and were not cut; they are now out of sync after the first removed silence",
            names.join(", ")
        )]
    }
}

/// Verify the captured targets are unchanged and apply the cuts as one undo step.
/// Returns (removed ticks, warnings).
fn apply(s: &mut Session, captured: &Captured, analysis: &Analysis) -> Result<(Tick, Vec<String>)> {
    let q = s.project.sequence(captured.seq).ok_or(EngineError::NoSequence)?;
    if q.settings.frame_rate != captured.frame_rate {
        return Err(refuse("the sequence frame rate changed while analysing; nothing was changed"));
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
            && it.link == target.link
            && it.audio_stream == target.audio_stream
            && it.source_channels == target.source_channels
            && it.enabled;
        if !unchanged {
            return Err(refuse(format!("\"{}\" changed while analysing; nothing was changed", target.name)));
        }
        if q.track(tid).is_some_and(|t| t.locked) {
            return Err(refuse(format!("track {} is locked; nothing was changed", q.track(tid).map(|t| t.name.as_str()).unwrap_or("?"))));
        }
    }
    if analysis.ranges.is_empty() {
        return Ok((Tick::ZERO, Vec::new()));
    }
    // A locked sync-locked track with material in a removed range would silently break sync.
    if captured.opts.ripple {
        for t in q.all_tracks() {
            if t.locked && t.sync_lock && !captured.target_tracks.contains(&t.id)
                && t.items.iter().any(|i| analysis.ranges.iter().any(|r| i.range().overlaps(r)))
            {
                return Err(refuse(format!("track {} is locked and sync-locked with material in a silent range; nothing was changed", t.name)));
            }
        }
        for ct in &q.caption_tracks {
            if ct.locked && ct.sync_lock && ct.captions.iter().any(|c| analysis.ranges.iter().any(|r| c.range().overlaps(r))) {
                return Err(refuse(format!("caption track {} is locked and sync-locked with captions in a silent range; nothing was changed", ct.name)));
            }
        }
        // Final safety net: never remove a whole selected clip.
        for span in &captured.spans {
            let covered: i64 = analysis
                .ranges
                .iter()
                .map(|r| (r.end().min(span.end()) - r.start.max(span.start)).0.max(0))
                .sum();
            if covered >= span.duration.0 {
                return Err(refuse("the proposed cuts would remove a whole clip; nothing was changed"));
            }
        }
    }
    let warnings = desync_warnings(q, captured, &analysis.ranges);
    let media = s.media.clone();
    let seq_id = captured.seq;
    let ranges = analysis.ranges.clone();
    let tracks = captured.target_tracks.clone();
    let ripple = captured.opts.ripple;
    let removed = s.edit("Remove Silence", move |pr, state| {
        let snapshot = pr.clone();
        let durations = move |id: ItemId| crate::media_duration(&snapshot, &media, id);
        let mut next = pr.next_id;
        let q = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
        let min = q.settings.frame_rate.frame_duration();
        let mut ctx = filmcraft_edit::EditCtx { next_id: &mut next, media_duration: &durations, media_start: &|_| Tick::ZERO, min_duration: min };
        let removed = if ripple {
            filmcraft_edit::transcript::extract_ranges(q, &tracks, ranges.clone(), &mut ctx)
        } else {
            filmcraft_edit::transcript::lift_ranges(q, &tracks, ranges.clone(), &mut ctx)
        };
        if ripple {
            // Marks and the work area follow the ripple; a mark inside removed material lands
            // on the cut point.
            let shift = |t: Tick| {
                let mut out = t;
                for r in &ranges {
                    if t >= r.end() {
                        out -= r.duration;
                    } else if t > r.start {
                        out -= t - r.start;
                    }
                }
                out
            };
            q.mark_in = q.mark_in.map(shift);
            q.mark_out = q.mark_out.map(shift);
            q.work_area = q.work_area.map(|w| TimeRange::from_bounds(shift(w.start), shift(w.end())));
            if let Some(ph) = state.playheads.get_mut(&seq_id) {
                *ph = shift(*ph).max(Tick::ZERO);
            }
        }
        pr.next_id = next;
        pr.sequence(seq_id).ok_or(EngineError::NoSequence)?.check().map_err(EngineError::Other)?;
        Ok(removed)
    })?;
    Ok((removed, warnings))
}

fn remove_silence(s: &mut Session, p: &Value) -> Result<Value> {
    let opts = parse_opts(p)?;
    let captured = Arc::new(collect(s, p, opts)?);
    if s.silence_jobs.iter().any(|j| j.seq == captured.seq) {
        return Err(refuse("Remove Silence is already running on this sequence"));
    }
    let total_samples: u64 = captured
        .targets
        .iter()
        .map(|t| {
            let rate = t.stream_rate.min(MAX_ANALYSIS_RATE).max(1);
            let out = t.source_in + Tick((t.duration.0 as f64 * t.speed).round() as i64);
            (sample_at(out, rate, true) - sample_at(t.source_in, rate, false)).max(0) as u64
        })
        .sum();
    let id = s.next_job_id();
    let label = format!("Remove Silence ({} clip{})", captured.targets.len(), if captured.targets.len() == 1 { "" } else { "s" });
    let job = crate::Job::new(id, label, crate::JobKind::Other);
    job.progress.total.store(total_samples, std::sync::atomic::Ordering::Relaxed);
    let results: Arc<Mutex<Option<Analysis>>> = Arc::default();
    let (prog, res, out, cap) = (job.progress.clone(), job.result.clone(), results.clone(), captured.clone());
    let run = move || {
        use std::sync::atomic::Ordering;
        let t0 = web_time::Instant::now();
        let analysed = analyse(&cap, &prog);
        let secs = t0.elapsed().as_secs_f64();
        let r = match analysed {
            Ok(analysis) => {
                let n = analysis.ranges.len();
                let removed: i64 = analysis.ranges.iter().map(|r| r.duration.0).sum();
                *lock(&prog.status) = format!(
                    "Found {n} silent range(s), {:.2} s ({secs:.1}s)",
                    removed as f64 / TICKS_PER_SECOND as f64
                );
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
        let analysis = lock(&results).take().ok_or_else(|| refuse("silence analysis produced no result"))?;
        if opts.dry_run {
            let removed = Tick(analysis.ranges.iter().map(|r| r.duration.0).sum());
            let warnings = s
                .project
                .sequence(captured.seq)
                .map(|q| desync_warnings(q, &captured, &analysis.ranges))
                .unwrap_or_default();
            return Ok(result_json(id, &captured, &analysis, removed, &warnings));
        }
        let (removed, warnings) = apply(s, &captured, &analysis)?;
        report(s, &analysis, removed, &warnings);
        return Ok(result_json(id, &captured, &analysis, removed, &warnings));
    }
    s.silence_jobs.push(PendingSilence { job: id, seq: captured.seq, captured, results, epoch: s.document_epoch });
    std::thread::Builder::new().name("filmcraft-remove-silence".into()).spawn(run).map_err(|e| EngineError::Other(e.to_string()))?;
    Ok(json!({"job": id, "samples": total_samples}))
}

fn report(s: &mut Session, analysis: &Analysis, removed: Tick, warnings: &[String]) {
    if analysis.ranges.is_empty() {
        s.toast("Remove Silence: no silence found");
    } else {
        s.toast(format!(
            "Remove Silence: removed {} silent range(s), {:.2} s",
            analysis.ranges.len(),
            removed.0 as f64 / TICKS_PER_SECOND as f64
        ));
    }
    for w in warnings {
        s.toast(w.clone());
    }
}

/// Apply finished jobs (one undo step each) and drop finished / cancelled ones. Called once per
/// UI frame from [`Session::poll_persistence`].
pub fn poll(s: &mut Session) {
    use std::sync::atomic::Ordering;
    let mut i = 0;
    while i < s.silence_jobs.len() {
        let job = s.jobs.iter().find(|j| j.id == s.silence_jobs[i].job);
        let finished = job.is_none_or(|j| j.progress.finished.load(Ordering::Relaxed));
        let cancelled = job.is_some_and(|j| j.progress.cancel.load(Ordering::Relaxed));
        if !finished {
            i += 1;
            continue;
        }
        let pj = s.silence_jobs.remove(i);
        let Some(analysis) = lock(&pj.results).take().filter(|_| !cancelled) else { continue };
        if pj.epoch != s.document_epoch {
            s.error_toast(CMD, "Remove Silence: the project was replaced; nothing was changed");
            continue;
        }
        match apply(s, &pj.captured, &analysis) {
            Ok((removed, warnings)) => report(s, &analysis, removed, &warnings),
            Err(e) => s.error_toast(CMD, format!("Remove Silence: {e}")),
        }
    }
}

#[cfg(test)]
mod tests;
