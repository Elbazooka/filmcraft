//! Silence detection for automatic pause removal (Clip ▸ Remove Silence…).
//!
//! The detector works on 10 ms RMS frames: for each frame it takes the loudest selected
//! channel's level in dBFS, so a range only counts as silent when *every* selected channel is
//! quiet (speech present on one channel of a multichannel recording is never diluted away by a
//! mixdown). Audio is pushed in chunks of any size ([`SilenceAnalyzer::push_planar`]); only one
//! quantized level per frame is retained, so memory stays bounded however long the clip is
//! (about 0.72 MB per analysed hour). Range detection is a pure second pass over those levels
//! ([`silent_frame_ranges`]), which makes it easy to unit-test and lets the threshold be chosen
//! adaptively from the clip's own noise floor.
//!
//! A silent run starts when a frame falls below the threshold and ends only after
//! `min_speech_frames` consecutive frames at or above `threshold + hysteresis_db`, so a level
//! hovering at the threshold does not fragment one pause into many cuts, and clicks shorter
//! than `min_speech_frames` inside a pause do not end it. Runs shorter than
//! `min_silence_frames` are kept; qualifying runs are shrunk by `keep_frames` of padding on
//! each speech side, so word onsets and endings (letters, breaths) are never cut into. If the
//! whole analysed stream is silent the analysis reports `all_silent` and no removal ranges:
//! deleting an entire clip because it contains no speech is never the right edit.
//!
//! This module knows nothing about timelines or files: it returns sample ranges in the analysed
//! stream and the threshold actually used. The engine maps them to timeline time.

use std::fmt;
use std::ops::Range;

/// Level reported for digital silence (and the floor every level is clamped to), in dBFS.
/// A finite floor keeps percentile and storage logic simple.
pub const SILENCE_FLOOR_DB: f32 = -120.0;

/// How the silence threshold is chosen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThresholdMode {
    /// Use [`SilenceOptions::threshold_db`] as given.
    #[default]
    Fixed,
    /// Derive the threshold from the clip's own frame levels (see [`adaptive_threshold_db`]),
    /// clamped to a conservative band; falls back to the fixed threshold when speech and noise
    /// cannot be told apart.
    Adaptive,
}

/// Detector settings. Durations are in analysis frames; at the usual 10 ms frame
/// (`frame_samples` = sample rate / 100) the defaults are a −45 dBFS threshold, a 0.7 s minimum
/// silence, 0.15 s of padding kept around speech and a 30 ms minimum speech excursion.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SilenceOptions {
    /// Samples per analysis frame (10 ms of audio: sample rate / 100). Must be at least 1.
    pub frame_samples: usize,
    pub threshold_mode: ThresholdMode,
    /// Fixed RMS threshold in dBFS (also the adaptive fallback).
    pub threshold_db: f32,
    /// A silent run ends only above `threshold_db + hysteresis_db`.
    pub hysteresis_db: f32,
    /// Shortest silent run that qualifies for removal, measured before padding is kept.
    pub min_silence_frames: usize,
    /// Padding kept on each speech side of a qualifying run.
    pub keep_frames: usize,
    /// Loud excursions shorter than this inside a silent run do not end it (clicks).
    pub min_speech_frames: usize,
    /// Remove silence touching the start of the analysed stream.
    pub remove_leading: bool,
    /// Remove silence touching the end of the analysed stream.
    pub remove_trailing: bool,
}

impl Default for SilenceOptions {
    fn default() -> Self {
        SilenceOptions {
            frame_samples: 480,
            threshold_mode: ThresholdMode::Fixed,
            threshold_db: -45.0,
            hysteresis_db: 6.0,
            min_silence_frames: 70,
            keep_frames: 15,
            min_speech_frames: 3,
            remove_leading: true,
            remove_trailing: true,
        }
    }
}

/// One proposed removal: a half-open sample range in the analysed stream, with a heuristic
/// confidence in `0.0..=1.0` (how far below the threshold the removed frames sit; digital
/// silence scores near 1, material just under the threshold near 0.5). It is a review aid, not
/// a probability.
#[derive(Clone, Debug, PartialEq)]
pub struct SilenceRange {
    pub range: Range<u64>,
    pub confidence: f32,
}

/// The result of analysing one stream.
#[derive(Clone, Debug, PartialEq)]
pub struct SilenceAnalysis {
    /// The threshold actually used (the adaptive value in adaptive mode).
    pub threshold_db: f32,
    /// Analysis frames seen.
    pub frame_count: usize,
    /// Every frame was below the threshold: `ranges` is empty by design.
    pub all_silent: bool,
    /// Proposed removals, in stream order, padding already kept.
    pub ranges: Vec<SilenceRange>,
}

/// Why analysis refused its input. A corrupt decode must never be read as silence, so these are
/// errors, not empty results.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SilenceError {
    /// No channels were given.
    EmptyChannels,
    /// A chunk carried a different channel count than the analyzer was built for.
    ChannelMismatch { expected: usize, got: usize },
    /// Channels in one chunk had different lengths.
    RaggedChannels,
    /// A sample was NaN or infinite.
    NonFiniteSample,
    /// The options cannot analyse anything (zero frame size, non-finite threshold…).
    InvalidOptions(&'static str),
}

impl fmt::Display for SilenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SilenceError::EmptyChannels => write!(f, "no audio channels to analyse"),
            SilenceError::ChannelMismatch { expected, got } => write!(f, "expected {expected} audio channels, got {got}"),
            SilenceError::RaggedChannels => write!(f, "audio channels have different lengths"),
            SilenceError::NonFiniteSample => write!(f, "audio contains a non-finite sample"),
            SilenceError::InvalidOptions(why) => write!(f, "invalid silence options: {why}"),
        }
    }
}

impl std::error::Error for SilenceError {}

fn validate(options: &SilenceOptions) -> Result<(), SilenceError> {
    if options.frame_samples == 0 {
        return Err(SilenceError::InvalidOptions("frame_samples must be at least 1"));
    }
    if !options.threshold_db.is_finite() {
        return Err(SilenceError::InvalidOptions("threshold_db must be finite"));
    }
    if !options.hysteresis_db.is_finite() || options.hysteresis_db < 0.0 {
        return Err(SilenceError::InvalidOptions("hysteresis_db must be finite and not negative"));
    }
    Ok(())
}

/// RMS level of one frame in dBFS: the loudest channel wins, so the frame is only quiet when
/// every channel is. Digital silence (or an empty frame) reads [`SILENCE_FLOOR_DB`].
pub fn frame_level_db(channels: &[&[f32]]) -> f32 {
    let mut best = SILENCE_FLOOR_DB;
    for ch in channels {
        if ch.is_empty() {
            continue;
        }
        let mean_square = ch.iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>() / ch.len() as f64;
        if mean_square > 0.0 {
            best = best.max((10.0 * mean_square.log10()) as f32);
        }
    }
    best.max(SILENCE_FLOOR_DB)
}

/// An adaptive threshold from frame levels, following the speech VAD's idea: ignore
/// digital-silence frames (at or below −100 dBFS), take the noise floor as the 10th percentile
/// of the rest and the speech level as the 95th, and put the threshold 30 % of the way up, at
/// least 6 dB above the floor. For a destructive edit the result is clamped to −60..=−30 dBFS;
/// when the floor-to-speech spread is too small to tell speech from noise this returns `None`
/// and the caller falls back to its fixed threshold.
pub fn adaptive_threshold_db(levels_db: &[f32]) -> Option<f32> {
    let mut audible: Vec<f32> = levels_db.iter().copied().filter(|&l| l.is_finite() && l > -100.0).collect();
    if audible.len() < 10 {
        return None;
    }
    audible.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let percentile = |p: f32| audible[((audible.len() - 1) as f32 * p).round() as usize];
    let floor = percentile(0.10);
    let speech = percentile(0.95);
    if speech - floor < 12.0 {
        return None;
    }
    Some((floor + 0.30 * (speech - floor)).max(floor + 6.0).clamp(-60.0, -30.0))
}

/// The threshold an analysis with `options` uses over `levels_db`, and whether every frame is
/// below it.
fn resolve_threshold(levels_db: &[f32], options: &SilenceOptions) -> f32 {
    match options.threshold_mode {
        ThresholdMode::Fixed => options.threshold_db,
        ThresholdMode::Adaptive => adaptive_threshold_db(levels_db).unwrap_or(options.threshold_db),
    }
}

/// Silent frame ranges in `levels_db` under `options`, padding already kept, with the threshold
/// actually used. Pure: the streaming analyzer is a thin wrapper that collects levels and calls
/// this. An all-silent input yields no ranges (see the module docs).
pub fn silent_frame_ranges(levels_db: &[f32], options: &SilenceOptions) -> (f32, Vec<Range<usize>>) {
    let threshold = resolve_threshold(levels_db, options);
    if levels_db.iter().all(|&l| l < threshold) {
        return (threshold, Vec::new());
    }
    let exit = threshold + options.hysteresis_db.max(0.0);
    let min_speech = options.min_speech_frames.max(1);
    // Raw silent runs [start, end): a run starts below the threshold and ends after
    // `min_speech` consecutive frames at or above the exit level. Frames between the two
    // levels neither start a run nor end one.
    let mut runs: Vec<Range<usize>> = Vec::new();
    let mut start: Option<usize> = None;
    let mut loud = 0usize;
    for (i, &level) in levels_db.iter().enumerate() {
        match start {
            None => {
                if level < threshold {
                    start = Some(i);
                    loud = 0;
                }
            }
            Some(_) => {
                if level >= exit {
                    loud += 1;
                    if loud >= min_speech {
                        // The run ends where the confirming loud stretch began.
                        runs.push(start.take().unwrap_or(i)..i + 1 - loud);
                        loud = 0;
                    }
                } else if level < threshold {
                    loud = 0;
                }
                // Between threshold and exit: neither proof of speech nor a reset.
            }
        }
    }
    if let Some(s) = start {
        runs.push(s..levels_db.len());
    }
    let n = levels_db.len();
    let mut out = Vec::new();
    for run in runs {
        if run.end - run.start < options.min_silence_frames.max(1) {
            continue;
        }
        if run.start == 0 && !options.remove_leading {
            continue;
        }
        if run.end == n && !options.remove_trailing {
            continue;
        }
        // Keep padding on each speech side; a run touching a stream edge has only one.
        let lo = if run.start == 0 { 0 } else { run.start + options.keep_frames };
        let hi = if run.end == n { n } else { run.end.saturating_sub(options.keep_frames) };
        if lo < hi {
            out.push(lo..hi);
        }
    }
    (threshold, out)
}

/// Confidence of removing frames `range`: how far their mean level sits below the threshold.
fn confidence(levels_db: &[f32], range: &Range<usize>, threshold: f32) -> f32 {
    let slice = &levels_db[range.clone()];
    if slice.is_empty() {
        return 0.5;
    }
    let mean = slice.iter().sum::<f32>() / slice.len() as f32;
    (0.5 + (threshold - mean) / 40.0).clamp(0.5, 0.99)
}

/// Streaming silence analyzer: push planar chunks of any size, then [`SilenceAnalyzer::finish`].
/// Chunk boundaries need not align with analysis frames; partial-frame sums are carried over,
/// so the result is identical however the stream is cut into chunks.
pub struct SilenceAnalyzer {
    options: SilenceOptions,
    channels: usize,
    /// Quantized frame levels (centi-dB), one per analysis frame.
    levels: Vec<i16>,
    /// Per-channel sum of squares of the frame being filled, and its sample count.
    sums: Vec<f64>,
    filled: usize,
    total_samples: u64,
}

impl SilenceAnalyzer {
    pub fn new(options: SilenceOptions, channels: usize) -> Result<Self, SilenceError> {
        validate(&options)?;
        if channels == 0 {
            return Err(SilenceError::EmptyChannels);
        }
        Ok(SilenceAnalyzer { options, channels, levels: Vec::new(), sums: vec![0.0; channels], filled: 0, total_samples: 0 })
    }

    /// Feed one planar chunk (one slice per channel, all the same length).
    pub fn push_planar(&mut self, channels: &[&[f32]]) -> Result<(), SilenceError> {
        if channels.len() != self.channels {
            return Err(SilenceError::ChannelMismatch { expected: self.channels, got: channels.len() });
        }
        let len = channels.first().map_or(0, |c| c.len());
        if channels.iter().any(|c| c.len() != len) {
            return Err(SilenceError::RaggedChannels);
        }
        let mut at = 0;
        while at < len {
            let take = (self.options.frame_samples - self.filled).min(len - at);
            for (ci, ch) in channels.iter().enumerate() {
                let mut sum = self.sums[ci];
                for &s in &ch[at..at + take] {
                    if !s.is_finite() {
                        return Err(SilenceError::NonFiniteSample);
                    }
                    sum += (s as f64) * (s as f64);
                }
                self.sums[ci] = sum;
            }
            self.filled += take;
            at += take;
            if self.filled == self.options.frame_samples {
                self.flush_frame();
            }
        }
        self.total_samples += len as u64;
        Ok(())
    }

    fn flush_frame(&mut self) {
        let n = self.filled.max(1) as f64;
        let mut best = SILENCE_FLOOR_DB;
        for &sum in &self.sums {
            let mean_square = sum / n;
            if mean_square > 0.0 {
                best = best.max((10.0 * mean_square.log10()) as f32);
            }
        }
        let centi = (best.max(SILENCE_FLOOR_DB) * 100.0).round().clamp(-12_000.0, 12_000.0) as i16;
        self.levels.push(centi);
        self.sums.iter_mut().for_each(|s| *s = 0.0);
        self.filled = 0;
    }

    /// Finish the stream (a trailing partial frame is analysed with its actual sample count)
    /// and return the proposed removals as sample ranges.
    pub fn finish(mut self) -> SilenceAnalysis {
        if self.filled > 0 {
            self.flush_frame();
        }
        let levels: Vec<f32> = self.levels.iter().map(|&c| c as f32 / 100.0).collect();
        let (threshold, frame_ranges) = silent_frame_ranges(&levels, &self.options);
        let frame_samples = self.options.frame_samples as u64;
        let ranges = frame_ranges
            .iter()
            .map(|r| SilenceRange {
                range: (r.start as u64 * frame_samples)..((r.end as u64 * frame_samples).min(self.total_samples)),
                confidence: confidence(&levels, r, threshold),
            })
            .filter(|r| r.range.start < r.range.end)
            .collect();
        SilenceAnalysis {
            threshold_db: threshold,
            frame_count: levels.len(),
            all_silent: !levels.is_empty() && levels.iter().all(|&l| l < threshold),
            ranges,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Options in frames, for readable tests: 10 ms frames at a nominal 100 samples each.
    fn opts() -> SilenceOptions {
        SilenceOptions { frame_samples: 100, min_silence_frames: 10, keep_frames: 2, min_speech_frames: 3, ..Default::default() }
    }

    /// Mono audio from (level, frames) segments; level is a constant amplitude (RMS = amplitude).
    fn audio(segments: &[(f32, usize)]) -> Vec<f32> {
        segments.iter().flat_map(|&(amp, frames)| std::iter::repeat_n(amp, frames * 100)).collect()
    }

    fn analyse(segments: &[(f32, usize)], options: SilenceOptions) -> SilenceAnalysis {
        let a = audio(segments);
        let mut an = SilenceAnalyzer::new(options, 1).unwrap();
        an.push_planar(&[&a]).unwrap();
        an.finish()
    }

    const LOUD: f32 = 0.5; // ≈ −6 dBFS
    const QUIET: f32 = 0.0;

    #[test]
    fn tone_silence_tone_cuts_the_pause_with_padding_kept() {
        // 1 s tone, 1 s silence, 1 s tone; keep 2 frames (20 ms) each side of the pause.
        let r = analyse(&[(LOUD, 100), (QUIET, 100), (LOUD, 100)], opts());
        assert_eq!(r.frame_count, 300);
        assert!(!r.all_silent);
        assert_eq!(r.ranges.len(), 1);
        assert_eq!(r.ranges[0].range, 10_200..19_800);
        assert!(r.ranges[0].confidence > 0.9, "digital silence is a confident cut: {}", r.ranges[0].confidence);
    }

    #[test]
    fn a_pause_shorter_than_the_minimum_is_kept_and_one_at_the_minimum_is_cut() {
        let kept = analyse(&[(LOUD, 50), (QUIET, 9), (LOUD, 50)], opts());
        assert!(kept.ranges.is_empty(), "{kept:?}");
        let cut = analyse(&[(LOUD, 50), (QUIET, 10), (LOUD, 50)], opts());
        assert_eq!(cut.ranges.len(), 1);
        assert_eq!(cut.ranges[0].range, 5_200..5_800);
    }

    #[test]
    fn padding_that_consumes_the_run_removes_nothing() {
        let mut o = opts();
        o.keep_frames = 6; // 12 frames of padding over a 10-frame pause
        assert!(analyse(&[(LOUD, 50), (QUIET, 10), (LOUD, 50)], o).ranges.is_empty());
    }

    #[test]
    fn leading_and_trailing_silence_follow_their_options() {
        let segs = [(QUIET, 50), (LOUD, 50), (QUIET, 50)];
        let both = analyse(&segs, opts());
        assert_eq!(both.ranges.iter().map(|r| r.range.clone()).collect::<Vec<_>>(), vec![0..4_800, 10_200..15_000]);
        let mut o = opts();
        o.remove_leading = false;
        let r = analyse(&segs, o);
        assert_eq!(r.ranges.iter().map(|r| r.range.clone()).collect::<Vec<_>>(), vec![10_200..15_000]);
        o.remove_leading = true;
        o.remove_trailing = false;
        let r = analyse(&segs, o);
        assert_eq!(r.ranges.iter().map(|r| r.range.clone()).collect::<Vec<_>>(), vec![0..4_800]);
    }

    #[test]
    fn an_all_silent_stream_proposes_no_removal() {
        let r = analyse(&[(QUIET, 200)], opts());
        assert!(r.all_silent);
        assert!(r.ranges.is_empty());
        let r = analyse(&[(LOUD, 200)], opts());
        assert!(!r.all_silent && r.ranges.is_empty());
    }

    #[test]
    fn a_click_inside_a_pause_does_not_split_it_but_a_short_word_does() {
        // 2 loud frames (< min_speech 3) inside the pause: still one cut.
        let r = analyse(&[(LOUD, 50), (QUIET, 40), (LOUD, 2), (QUIET, 40), (LOUD, 50)], opts());
        assert_eq!(r.ranges.len(), 1, "{r:?}");
        // 5 loud frames: a real word, so the pause is two cuts around it.
        let r = analyse(&[(LOUD, 50), (QUIET, 40), (LOUD, 5), (QUIET, 40), (LOUD, 50)], opts());
        assert_eq!(r.ranges.len(), 2, "{r:?}");
    }

    #[test]
    fn hysteresis_keeps_a_hovering_level_from_fragmenting_a_pause() {
        // Levels: speech, then frames alternating just below the threshold (−46) and between
        // threshold and exit (−42; exit is −39), then speech. One pause, not many.
        let mut levels = vec![-10.0f32; 20];
        for i in 0..60 {
            levels.push(if i % 2 == 0 { -46.0 } else { -42.0 });
        }
        levels.extend([-10.0; 20]);
        let (threshold, ranges) = silent_frame_ranges(&levels, &opts());
        assert_eq!(threshold, -45.0);
        assert_eq!(ranges, vec![22..78]);
    }

    #[test]
    fn speech_on_any_channel_prevents_a_cut() {
        let left = audio(&[(LOUD, 50), (QUIET, 50), (LOUD, 50)]);
        let right = audio(&[(LOUD, 150)]);
        let mut an = SilenceAnalyzer::new(opts(), 2).unwrap();
        an.push_planar(&[&left, &right]).unwrap();
        assert!(an.finish().ranges.is_empty());
        // Both channels quiet together: the pause cuts.
        let mut an = SilenceAnalyzer::new(opts(), 2).unwrap();
        an.push_planar(&[&left, &left]).unwrap();
        assert_eq!(an.finish().ranges.len(), 1);
    }

    #[test]
    fn chunk_boundaries_do_not_change_the_result() {
        let a = audio(&[(LOUD, 37), (QUIET, 53), (LOUD, 41), (QUIET, 29), (LOUD, 60)]);
        let whole = {
            let mut an = SilenceAnalyzer::new(opts(), 1).unwrap();
            an.push_planar(&[&a]).unwrap();
            an.finish()
        };
        for chunk in [1usize, 7, 99, 100, 101, 1_000, 4_096] {
            let mut an = SilenceAnalyzer::new(opts(), 1).unwrap();
            for piece in a.chunks(chunk) {
                an.push_planar(&[piece]).unwrap();
            }
            assert_eq!(an.finish(), whole, "chunk size {chunk}");
        }
    }

    #[test]
    fn adaptive_threshold_sits_between_room_tone_and_speech() {
        // Room tone at −55 dBFS, speech at −15: fixed −45 also works, adaptive must land between.
        let room = 10f32.powf(-55.0 / 20.0);
        let speech = 10f32.powf(-15.0 / 20.0);
        let mut o = opts();
        o.threshold_mode = ThresholdMode::Adaptive;
        let r = analyse(&[(speech, 100), (room, 100), (speech, 100)], o);
        assert!(r.threshold_db > -55.0 && r.threshold_db < -15.0, "threshold {}", r.threshold_db);
        assert_eq!(r.ranges.len(), 1);
        // Constant noise: no spread to learn from, falls back to the fixed threshold, no cut
        // invented out of material above it.
        let r = analyse(&[(room, 200)], o);
        assert_eq!(r.threshold_db, -45.0);
        assert!(r.all_silent && r.ranges.is_empty());
    }

    #[test]
    fn hostile_input_is_an_error_not_silence() {
        assert_eq!(SilenceAnalyzer::new(opts(), 0).err(), Some(SilenceError::EmptyChannels));
        let mut bad = opts();
        bad.frame_samples = 0;
        assert!(matches!(SilenceAnalyzer::new(bad, 1), Err(SilenceError::InvalidOptions(_))));
        bad = opts();
        bad.threshold_db = f32::NAN;
        assert!(matches!(SilenceAnalyzer::new(bad, 1), Err(SilenceError::InvalidOptions(_))));
        let mut an = SilenceAnalyzer::new(opts(), 2).unwrap();
        assert_eq!(an.push_planar(&[&[0.0; 10]]), Err(SilenceError::ChannelMismatch { expected: 2, got: 1 }));
        assert_eq!(an.push_planar(&[&[0.0; 10], &[0.0; 9]]), Err(SilenceError::RaggedChannels));
        assert_eq!(an.push_planar(&[&[f32::NAN; 10], &[0.0; 10]]), Err(SilenceError::NonFiniteSample));
        assert_eq!(an.push_planar(&[&[f32::INFINITY; 10], &[0.0; 10]]), Err(SilenceError::NonFiniteSample));
        // Empty pushes are fine.
        let mut an = SilenceAnalyzer::new(opts(), 1).unwrap();
        an.push_planar(&[&[]]).unwrap();
        let r = an.finish();
        assert_eq!(r.frame_count, 0);
        assert!(r.ranges.is_empty() && !r.all_silent);
    }

    #[test]
    fn frame_level_is_the_loudest_channel() {
        assert_eq!(frame_level_db(&[&[0.0; 100]]), SILENCE_FLOOR_DB);
        let quiet = [0.001f32; 100]; // −60 dBFS
        let loud = [0.5f32; 100];
        assert!((frame_level_db(&[&quiet, &loud]) - 20.0 * 0.5f32.log10()).abs() < 0.01);
    }
}
