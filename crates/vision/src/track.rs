//! Tracking + smart-reframe crop-path engine (spec §14, slice F2).
//!
//! Pure functions over sampled detections: no video decode, no inference, no UI.
//! The pipeline is:
//!
//! 1. [`associate`] — greedy IoU + predicted-centre matching of detections across samples
//!    into anonymous tracks, with birth/death hysteresis (a face must appear in
//!    `min_hits` samples to become a track; a track survives `max_missed` missed samples
//!    so brief occlusions and look-downs do not fragment it). **No identification, ever:**
//!    tracks are anonymous ids with screen-time statistics for subject selection.
//! 2. [`crop_path`] — for a chosen subject (one track, auto-picked, or a group), compose
//!    a desired crop window per sample (eye-line, headroom, look-room, caption/platform
//!    keep-out bands), smooth it (One-Euro filter → dead-zone hold → velocity/acceleration
//!    caps, with instant resets at shot cuts), and decimate to editable keyframes with
//!    per-segment confidence (§29). Low-confidence segments are flagged, never guessed.

use serde::Serialize;

use crate::FaceBox;

/// One sampled frame's detections, clip-relative time in seconds.
#[derive(Clone, Debug)]
pub struct Sample {
    pub time: f64,
    pub faces: Vec<FaceBox>,
}

/// One observation of a track.
#[derive(Clone, Copy, Debug)]
pub struct Observation {
    pub time: f64,
    pub face: FaceBox,
}

/// An anonymous face track across samples.
#[derive(Clone, Debug)]
pub struct Track {
    pub id: u32,
    pub observations: Vec<Observation>,
}

impl Track {
    pub fn first_time(&self) -> f64 {
        self.observations.first().map_or(0.0, |o| o.time)
    }

    pub fn last_time(&self) -> f64 {
        self.observations.last().map_or(0.0, |o| o.time)
    }

    /// Interpolated face box at `time` (clamped to the nearest observation outside the
    /// track's span). `None` only for an empty track.
    pub fn face_at(&self, time: f64) -> Option<FaceBox> {
        let obs = &self.observations;
        if obs.is_empty() {
            return None;
        }
        if time <= obs[0].time {
            return Some(obs[0].face);
        }
        if time >= obs[obs.len() - 1].time {
            return Some(obs[obs.len() - 1].face);
        }
        let idx = obs.partition_point(|o| o.time < time);
        let (a, b) = (obs[idx - 1], obs[idx]);
        let span = (b.time - a.time).max(1e-9);
        let t = ((time - a.time) / span) as f32;
        let lerp = |u: f32, v: f32| u + (v - u) * t;
        Some(FaceBox {
            x: lerp(a.face.x, b.face.x),
            y: lerp(a.face.y, b.face.y),
            w: lerp(a.face.w, b.face.w),
            h: lerp(a.face.h, b.face.h),
            landmarks: std::array::from_fn(|i| (lerp(a.face.landmarks[i].0, b.face.landmarks[i].0), lerp(a.face.landmarks[i].1, b.face.landmarks[i].1))),
            confidence: lerp(a.face.confidence, b.face.confidence),
        })
    }

    /// Whether the track has an actual observation near `time` (within `tolerance`
    /// seconds), as opposed to an interpolated/held position.
    pub fn observed_near(&self, time: f64, tolerance: f64) -> bool {
        self.observations.iter().any(|o| (o.time - time).abs() <= tolerance)
    }
}

/// Subject-selection statistics for one track (shown in the proposal dialog).
#[derive(Clone, Copy, Debug, Serialize)]
pub struct TrackSummary {
    pub id: u32,
    /// Seconds between first and last observation.
    pub span_s: f64,
    /// Fraction of sampled time the face was observed (0..=1).
    pub screen_time_frac: f64,
    pub observations: usize,
    pub mean_confidence: f64,
    /// Mean face area as a fraction of frame area.
    pub mean_area_frac: f64,
    /// Mean centre, normalised to frame dimensions.
    pub mean_center: (f64, f64),
}

pub fn summarize(track: &Track, total_time_s: f64, frame_w: f32, frame_h: f32) -> TrackSummary {
    let n = track.observations.len().max(1) as f64;
    let frame_area = (frame_w * frame_h).max(1.0) as f64;
    let (mut conf, mut area, mut cx, mut cy) = (0.0, 0.0, 0.0, 0.0);
    for o in &track.observations {
        conf += o.face.confidence as f64;
        area += o.face.area() as f64 / frame_area;
        let c = o.face.center();
        cx += c.0 as f64 / frame_w.max(1.0) as f64;
        cy += c.1 as f64 / frame_h.max(1.0) as f64;
    }
    TrackSummary {
        id: track.id,
        span_s: (track.last_time() - track.first_time()).max(0.0),
        screen_time_frac: if total_time_s > 0.0 { ((track.last_time() - track.first_time()) / total_time_s).clamp(0.0, 1.0) } else { 0.0 },
        observations: track.observations.len(),
        mean_confidence: conf / n,
        mean_area_frac: area / n,
        mean_center: (cx / n, cy / n),
    }
}

/// Association tuning.
#[derive(Clone, Copy, Debug)]
pub struct AssocConfig {
    /// Minimum IoU (against the velocity-predicted box) for a match candidate.
    pub min_iou: f32,
    /// Or: maximum centre distance, as a multiple of the mean box diagonal.
    pub max_center_dist_diag: f32,
    /// Observations required before a track is confirmed (birth hysteresis).
    pub min_hits: usize,
    /// Consecutive missed samples a track survives (death hysteresis).
    pub max_missed: usize,
}

impl Default for AssocConfig {
    fn default() -> Self {
        AssocConfig { min_iou: 0.1, max_center_dist_diag: 0.75, min_hits: 2, max_missed: 3 }
    }
}

struct LiveTrack {
    track: Track,
    missed: usize,
    closed: bool,
}

impl LiveTrack {
    /// Velocity-predicted box at `time` from the last two observations.
    fn predicted(&self, time: f64) -> FaceBox {
        let obs = &self.track.observations;
        let last = obs[obs.len() - 1];
        if obs.len() < 2 {
            return last.face;
        }
        let prev = obs[obs.len() - 2];
        let dt = (last.time - prev.time).max(1e-9);
        let ahead = (time - last.time).clamp(0.0, 2.0 * dt);
        let vx = (last.face.center().0 - prev.face.center().0) as f64 / dt;
        let vy = (last.face.center().1 - prev.face.center().1) as f64 / dt;
        let mut face = last.face;
        face.x += (vx * ahead) as f32;
        face.y += (vy * ahead) as f32;
        face
    }
}

/// Associate sampled detections into tracks. Samples must be time-ordered.
/// Unconfirmed tracks (fewer than `min_hits` observations) are dropped, unless the
/// whole input is shorter than `min_hits` samples (a very short clip still gets tracks).
pub fn associate(samples: &[Sample], config: &AssocConfig) -> Vec<Track> {
    let mut live: Vec<LiveTrack> = Vec::new();
    let mut next_id = 0u32;
    for sample in samples {
        // Candidate matches, best score first (greedy assignment).
        let mut candidates: Vec<(f32, usize, usize)> = Vec::new(); // (score, live idx, face idx)
        for (li, lt) in live.iter().enumerate() {
            if lt.closed {
                continue;
            }
            let predicted = lt.predicted(sample.time);
            let pc = predicted.center();
            for (fi, face) in sample.faces.iter().enumerate() {
                let iou = predicted.iou(face);
                let fc = face.center();
                let dist = ((pc.0 - fc.0).powi(2) + (pc.1 - fc.1).powi(2)).sqrt();
                let diag = ((face.w.powi(2) + face.h.powi(2)).sqrt() + (predicted.w.powi(2) + predicted.h.powi(2)).sqrt()) / 2.0;
                let dist_norm = if diag > 0.0 { dist / diag } else { f32::INFINITY };
                if iou >= config.min_iou || dist_norm <= config.max_center_dist_diag {
                    // IoU dominates; distance breaks ties and carries fast movers.
                    candidates.push((iou - 0.25 * dist_norm.min(2.0), li, fi));
                }
            }
        }
        candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut used_live = vec![false; live.len()];
        let mut used_face = vec![false; sample.faces.len()];
        for (_, li, fi) in candidates {
            if used_live[li] || used_face[fi] {
                continue;
            }
            used_live[li] = true;
            used_face[fi] = true;
            live[li].track.observations.push(Observation { time: sample.time, face: sample.faces[fi] });
            live[li].missed = 0;
        }
        for (li, lt) in live.iter_mut().enumerate() {
            if !lt.closed && !used_live[li] {
                lt.missed += 1;
                if lt.missed > config.max_missed {
                    lt.closed = true;
                }
            }
        }
        for (fi, face) in sample.faces.iter().enumerate() {
            if !used_face[fi] {
                live.push(LiveTrack {
                    track: Track { id: next_id, observations: vec![Observation { time: sample.time, face: *face }] },
                    missed: 0,
                    closed: false,
                });
                next_id += 1;
            }
        }
    }
    let min_hits = config.min_hits.min(samples.len().max(1));
    live.into_iter().map(|lt| lt.track).filter(|t| t.observations.len() >= min_hits).collect()
}

/// Which subject the crop follows.
#[derive(Clone, Debug, PartialEq)]
pub enum Subject {
    /// Largest × longest-present × most-central track (the presenter heuristic).
    Auto,
    Track(u32),
    /// Frame all listed tracks together (group framing).
    Group(Vec<u32>),
}

/// Pick the auto subject: score = screen-time × √area × centrality.
pub fn auto_subject(tracks: &[Track], total_time_s: f64, frame_w: f32, frame_h: f32) -> Option<u32> {
    tracks
        .iter()
        .map(|t| {
            let s = summarize(t, total_time_s, frame_w, frame_h);
            let centrality = 1.0 - ((s.mean_center.0 - 0.5).abs() + (s.mean_center.1 - 0.5).abs()).min(1.0);
            (t.id, s.screen_time_frac * s.mean_area_frac.max(0.0).sqrt() * (0.25 + centrality))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(id, _)| id)
}

/// Motion feel presets (One-Euro + dead-zone + caps). Default is calm: a locked-off
/// crop that occasionally reframes looks professional; constant micro-panning does not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotionPreset {
    Calm,
    Default,
    Responsive,
}

#[derive(Clone, Copy, Debug)]
struct MotionParams {
    min_cutoff_hz: f64,
    beta: f64,
    /// Dead-zone as a fraction of frame width.
    dead_zone_frac: f64,
    /// Max crop-centre speed, fraction of frame width per second.
    max_velocity_frac: f64,
    /// Max crop-centre acceleration, fraction of frame width per second².
    max_accel_frac: f64,
}

impl MotionPreset {
    fn params(self) -> MotionParams {
        match self {
            MotionPreset::Calm => MotionParams { min_cutoff_hz: 0.6, beta: 0.02, dead_zone_frac: 0.02, max_velocity_frac: 0.25, max_accel_frac: 0.6 },
            MotionPreset::Default => MotionParams { min_cutoff_hz: 1.0, beta: 0.05, dead_zone_frac: 0.015, max_velocity_frac: 0.4, max_accel_frac: 1.0 },
            MotionPreset::Responsive => MotionParams { min_cutoff_hz: 1.8, beta: 0.1, dead_zone_frac: 0.008, max_velocity_frac: 0.7, max_accel_frac: 1.8 },
        }
    }
}

/// Keep-out bands as fractions of the crop window: the face should not sit under
/// burned-in captions (bottom), platform UI (right rail, top), etc.
#[derive(Clone, Copy, Debug, Default)]
pub struct KeepOut {
    pub top_frac: f32,
    pub bottom_frac: f32,
    pub right_frac: f32,
}

/// Crop-path configuration.
#[derive(Clone, Copy, Debug)]
pub struct CropConfig {
    pub frame_w: f32,
    pub frame_h: f32,
    /// Target aspect as width/height (9:16 = 0.5625, 1:1 = 1.0, 4:5 = 0.8).
    pub target_aspect: f32,
    pub motion: MotionPreset,
    pub keep_out: KeepOut,
    /// Face centre height within the crop, as a fraction of crop height (eye-line).
    pub eye_line_frac: f32,
    /// Horizontal look-room offset toward gaze, fraction of crop width.
    pub look_room_frac: f32,
}

impl CropConfig {
    pub fn new(frame_w: f32, frame_h: f32, target_aspect: f32) -> Self {
        CropConfig { frame_w, frame_h, target_aspect, motion: MotionPreset::Calm, keep_out: KeepOut::default(), eye_line_frac: 0.40, look_room_frac: 0.06 }
    }

    /// Largest crop window of the target aspect that fits the frame.
    pub fn crop_size(&self) -> (f32, f32) {
        let aspect = self.target_aspect.max(0.01);
        if self.frame_w / self.frame_h > aspect { (self.frame_h * aspect, self.frame_h) } else { (self.frame_w, self.frame_w / aspect) }
    }
}

/// A crop rectangle in frame pixels.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct CropRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl CropRect {
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    pub fn contains(&self, face: &FaceBox) -> bool {
        face.x >= self.x && face.y >= self.y && face.x + face.w <= self.x + self.w && face.y + face.h <= self.y + self.h
    }
}

/// One decimated, editable crop keyframe.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct CropKeyframe {
    pub time: f64,
    pub crop: CropRect,
}

/// Confidence level for a segment (§29: confirmed / likely / uncertain / needs review).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ConfidenceLevel {
    High,
    Medium,
    Low,
}

/// Per-segment confidence with human-readable reasons.
#[derive(Clone, Debug, Serialize)]
pub struct SegmentConfidence {
    pub start: f64,
    pub end: f64,
    /// 0..=0.99 — never 100% without evidence.
    pub confidence: f64,
    pub level: ConfidenceLevel,
    pub reasons: Vec<String>,
}

/// The crop-path proposal: keyframes + confidence + warnings, for preview/approval
/// before anything is applied (§26 assisted mode).
#[derive(Clone, Debug, Serialize)]
pub struct CropProposal {
    pub keyframes: Vec<CropKeyframe>,
    pub segments: Vec<SegmentConfidence>,
    pub warnings: Vec<String>,
    /// Track ids actually followed (after auto resolution).
    pub subject_tracks: Vec<u32>,
}

/// Desired crop centre for a subject box, applying composition rules.
/// Returns (centre, warnings).
fn desired_center(subject: &FaceBox, config: &CropConfig) -> ((f32, f32), Vec<String>) {
    let (crop_w, crop_h) = config.crop_size();
    let mut warnings = Vec::new();
    let fc = subject.center();
    // Look-room: nose offset from the eye midpoint gives a crude gaze sign.
    let eye_mid_x = (subject.landmarks[0].0 + subject.landmarks[1].0) / 2.0;
    let gaze = (subject.landmarks[2].0 - eye_mid_x).clamp(-subject.w, subject.w);
    let look = if subject.w > 0.0 { (gaze / subject.w).clamp(-1.0, 1.0) } else { 0.0 };
    let mut cx = fc.0 + look * config.look_room_frac * crop_w;
    // Eye-line: face centre at eye_line_frac of crop height.
    let mut cy = fc.1 + (0.5 - config.eye_line_frac) * crop_h;
    // Headroom: keep at least half a face-height above the forehead when possible.
    let min_top = subject.y - 0.5 * subject.h;
    if cy - crop_h / 2.0 > min_top {
        cy = min_top + crop_h / 2.0;
    }
    // Keep-out bands: shift the window so the face clears caption/platform zones.
    let ko = config.keep_out;
    if ko.bottom_frac > 0.0 {
        let limit = cy + crop_h / 2.0 - ko.bottom_frac * crop_h;
        if subject.y + subject.h > limit {
            cy += (subject.y + subject.h) - limit;
        }
    }
    if ko.top_frac > 0.0 {
        let limit = cy - crop_h / 2.0 + ko.top_frac * crop_h;
        if subject.y < limit {
            cy -= limit - subject.y;
        }
    }
    if ko.right_frac > 0.0 {
        let limit = cx + crop_w / 2.0 - ko.right_frac * crop_w;
        if fc.0 > limit {
            cx += fc.0 - limit;
        }
    }
    if subject.w > 0.85 * crop_w || subject.h > 0.85 * crop_h {
        warnings.push("subject is very large for the target aspect; crop may cut the head or shoulders".into());
    }
    // Clamp the window inside the frame.
    cx = cx.clamp(crop_w / 2.0, (config.frame_w - crop_w / 2.0).max(crop_w / 2.0));
    cy = cy.clamp(crop_h / 2.0, (config.frame_h - crop_h / 2.0).max(crop_h / 2.0));
    // If clamping undid a keep-out shift, say so instead of silently covering the face.
    if ko.bottom_frac > 0.0 && subject.y + subject.h > cy + crop_h / 2.0 - ko.bottom_frac * crop_h {
        warnings.push("face sits in the bottom keep-out band (captions may cover it); the crop cannot shift further".into());
    }
    if ko.top_frac > 0.0 && subject.y < cy - crop_h / 2.0 + ko.top_frac * crop_h {
        warnings.push("face sits in the top keep-out band; the crop cannot shift further".into());
    }
    if ko.right_frac > 0.0 && fc.0 > cx + crop_w / 2.0 - ko.right_frac * crop_w {
        warnings.push("face sits in the right keep-out band (platform UI may cover it); the crop cannot shift further".into());
    }
    ((cx, cy), warnings)
}

/// One-Euro filter for one scalar channel (adaptive low-pass: heavy smoothing when
/// still, responsive when moving).
struct OneEuro {
    min_cutoff: f64,
    beta: f64,
    x_prev: Option<f64>,
    dx_prev: f64,
    t_prev: f64,
}

impl OneEuro {
    fn new(min_cutoff: f64, beta: f64) -> Self {
        OneEuro { min_cutoff, beta, x_prev: None, dx_prev: 0.0, t_prev: 0.0 }
    }

    fn reset(&mut self) {
        self.x_prev = None;
        self.dx_prev = 0.0;
    }

    fn filter(&mut self, x: f64, t: f64) -> f64 {
        let Some(x_prev) = self.x_prev else {
            self.x_prev = Some(x);
            self.t_prev = t;
            return x;
        };
        let dt = (t - self.t_prev).max(1e-6);
        self.t_prev = t;
        let alpha = |cutoff: f64| {
            let tau = 1.0 / (2.0 * std::f64::consts::PI * cutoff.max(1e-6));
            1.0 / (1.0 + tau / dt)
        };
        let dx = (x - x_prev) / dt;
        let dx_hat = self.dx_prev + alpha(1.0) * (dx - self.dx_prev);
        self.dx_prev = dx_hat;
        let cutoff = self.min_cutoff + self.beta * dx_hat.abs();
        let x_hat = x_prev + alpha(cutoff) * (x - x_prev);
        self.x_prev = Some(x_hat);
        x_hat
    }
}

/// Build the crop-path proposal for `subject` over the sampled timeline.
///
/// `shot_cuts` are clip-relative times where the path may jump instantly instead of
/// panning across the cut. Returns an empty-keyframe proposal with a warning when no
/// subject track exists (caller falls back to saliency/held crop and says so).
pub fn crop_path(samples: &[Sample], tracks: &[Track], subject: &Subject, shot_cuts: &[f64], config: &CropConfig) -> CropProposal {
    let total_time = samples.last().map_or(0.0, |s| s.time) - samples.first().map_or(0.0, |s| s.time);
    let subject_ids: Vec<u32> = match subject {
        Subject::Auto => auto_subject(tracks, total_time, config.frame_w, config.frame_h).into_iter().collect(),
        Subject::Track(id) => vec![*id],
        Subject::Group(ids) => ids.clone(),
    };
    let chosen: Vec<&Track> = tracks.iter().filter(|t| subject_ids.contains(&t.id)).collect();
    if (chosen.is_empty() && !matches!(subject, Subject::Auto)) || samples.is_empty() {
        return CropProposal {
            keyframes: Vec::new(),
            segments: Vec::new(),
            warnings: vec!["no face track found; smart reframe unavailable for this clip".into()],
            subject_tracks: Vec::new(),
        };
    }
    let params = config.motion.params();
    let (crop_w, crop_h) = config.crop_size();
    let dead_zone = params.dead_zone_frac * config.frame_w as f64;
    let max_vel = params.max_velocity_frac * config.frame_w as f64;
    let max_accel = params.max_accel_frac * config.frame_w as f64;

    // Auto subject is resolved per shot segment: after a cut, the presenter may be a
    // different track (new shot, new composition). Explicit Track/Group stay fixed.
    let mut seg_bounds: Vec<f64> = shot_cuts.to_vec();
    seg_bounds.sort_by(|a, b| a.total_cmp(b));
    let segment_subjects: Vec<Vec<&Track>> = if matches!(subject, Subject::Auto) {
        let mut bounds = vec![f64::NEG_INFINITY];
        bounds.extend(seg_bounds.iter().copied());
        bounds.push(f64::INFINITY);
        bounds
            .windows(2)
            .map(|w| {
                let present: Vec<&Track> = tracks.iter().filter(|t| t.observations.iter().any(|o| o.time >= w[0] && o.time < w[1])).collect();
                let seg_time = samples.iter().filter(|s| s.time >= w[0] && s.time < w[1]).count() as f64;
                let refs: Vec<Track> = present.iter().map(|t| (*t).clone()).collect();
                match auto_subject(&refs, seg_time.max(1.0), config.frame_w, config.frame_h) {
                    Some(id) => present.into_iter().filter(|t| t.id == id).collect(),
                    None => Vec::new(),
                }
            })
            .collect()
    } else {
        Vec::new()
    };
    if matches!(subject, Subject::Auto) && segment_subjects.iter().all(|v| v.is_empty()) {
        return CropProposal {
            keyframes: Vec::new(),
            segments: Vec::new(),
            warnings: vec!["no face track found; smart reframe unavailable for this clip".into()],
            subject_tracks: Vec::new(),
        };
    }
    let mut warnings: Vec<String> = Vec::new();
    let mut fx = OneEuro::new(params.min_cutoff_hz, params.beta);
    let mut fy = OneEuro::new(params.min_cutoff_hz, params.beta);
    let mut held: Option<(f64, f64)> = None;
    let mut velocity = (0.0f64, 0.0f64);
    let mut prev_time: Option<f64> = None;
    let mut cuts: Vec<f64> = shot_cuts.to_vec();
    cuts.sort_by(|a, b| a.total_cmp(b));
    let mut next_cut = 0usize;
    // (time, centre, observed?, mean detection confidence)
    let mut path: Vec<(f64, (f64, f64), bool, f64)> = Vec::new();

    for sample in samples {
        let t = sample.time;
        // Subject box at this time: single track, or union for a group.
        let seg_idx = seg_bounds.iter().filter(|c| **c <= t).count();
        let chosen_now: &[&Track] = if matches!(subject, Subject::Auto) { segment_subjects.get(seg_idx).map_or(&[], |v| v.as_slice()) } else { &chosen };
        let mut subject_box: Option<FaceBox> = None;
        let mut observed = false;
        let mut conf_sum = 0.0f64;
        let mut conf_n = 0usize;
        for track in chosen_now {
            if let Some(face) = track.face_at(t) {
                subject_box = Some(match subject_box {
                    None => face,
                    Some(u) => {
                        let x0 = u.x.min(face.x);
                        let y0 = u.y.min(face.y);
                        let x1 = (u.x + u.w).max(face.x + face.w);
                        let y1 = (u.y + u.h).max(face.y + face.h);
                        FaceBox { x: x0, y: y0, w: x1 - x0, h: y1 - y0, landmarks: face.landmarks, confidence: u.confidence.min(face.confidence) }
                    }
                });
            }
            if track.observed_near(t, 0.3) {
                observed = true;
            }
            if let Some(o) = track.observations.iter().min_by(|a, b| (a.time - t).abs().total_cmp(&(b.time - t).abs()))
                && (o.time - t).abs() <= 0.3
            {
                conf_sum += o.face.confidence as f64;
                conf_n += 1;
            }
        }
        let Some(subject_box) = subject_box else { continue };
        if chosen_now.len() > 1 && (subject_box.w > crop_w || subject_box.h > crop_h) {
            let msg = "group does not fit the target aspect; framing centres the group and may cut members at the edges".to_string();
            if !warnings.contains(&msg) {
                warnings.push(msg);
            }
        }
        let (desired, mut w) = desired_center(&subject_box, config);
        for msg in w.drain(..) {
            if !warnings.contains(&msg) {
                warnings.push(msg);
            }
        }
        // Shot cut between previous sample and this one: reset, jump instantly.
        let mut cut_here = false;
        while next_cut < cuts.len() && cuts[next_cut] <= t {
            if prev_time.is_some_and(|p| cuts[next_cut] > p) {
                cut_here = true;
            }
            next_cut += 1;
        }
        if cut_here {
            fx.reset();
            fy.reset();
            held = None;
            velocity = (0.0, 0.0);
        }
        let filtered = (fx.filter(desired.0 as f64, t), fy.filter(desired.1 as f64, t));
        let dt = prev_time.map_or(0.0, |p| (t - p).max(0.0));
        let centre = match held {
            None => {
                held = Some(filtered);
                filtered
            }
            Some(h) => {
                let dx = filtered.0 - h.0;
                let dy = filtered.1 - h.1;
                if (dx * dx + dy * dy).sqrt() < dead_zone && !cut_here {
                    h // dead-zone hold: locked-off crop
                } else if dt <= 0.0 {
                    h
                } else {
                    // Move toward the filtered centre under velocity/acceleration caps.
                    let want_v = (dx / dt, dy / dt);
                    let cap = |v: f64, prev: f64| {
                        let dv = (v - prev).clamp(-max_accel * dt, max_accel * dt);
                        (prev + dv).clamp(-max_vel, max_vel)
                    };
                    velocity = (cap(want_v.0, velocity.0), cap(want_v.1, velocity.1));
                    // Never overshoot the filtered centre.
                    let step = ((velocity.0 * dt).clamp(dx.min(0.0), dx.max(0.0)), (velocity.1 * dt).clamp(dy.min(0.0), dy.max(0.0)));
                    let next = (h.0 + step.0, h.1 + step.1);
                    held = Some(next);
                    next
                }
            }
        };
        let mean_conf = if conf_n > 0 { conf_sum / conf_n as f64 } else { 0.0 };
        path.push((t, centre, observed, mean_conf));
        prev_time = Some(t);
    }

    // Decimate: Ramer–Douglas–Peucker on (time, centre) with spatial epsilon,
    // always keeping endpoints and shot-cut boundaries.
    let epsilon = 0.004 * config.frame_w as f64;
    let keep = decimate(&path, &cuts, epsilon);
    let keyframes: Vec<CropKeyframe> = keep
        .iter()
        .map(|&i| {
            let (t, centre, _, _) = path[i];
            CropKeyframe {
                time: t,
                crop: CropRect {
                    x: (centre.0 as f32 - crop_w / 2.0).clamp(0.0, (config.frame_w - crop_w).max(0.0)),
                    y: (centre.1 as f32 - crop_h / 2.0).clamp(0.0, (config.frame_h - crop_h).max(0.0)),
                    w: crop_w,
                    h: crop_h,
                },
            }
        })
        .collect();

    let segments = segment_confidence(&path, &cuts);
    let mut subject_tracks: Vec<u32> = if matches!(subject, Subject::Auto) {
        segment_subjects.iter().flat_map(|v| v.iter().map(|t| t.id)).collect()
    } else {
        chosen.iter().map(|t| t.id).collect()
    };
    subject_tracks.sort_unstable();
    subject_tracks.dedup();
    CropProposal { keyframes, segments, warnings, subject_tracks }
}

/// Indices to keep after RDP simplification; shot-cut-adjacent points are forced.
fn decimate(path: &[(f64, (f64, f64), bool, f64)], cuts: &[f64], epsilon: f64) -> Vec<usize> {
    if path.len() <= 2 {
        return (0..path.len()).collect();
    }
    let mut keep = vec![false; path.len()];
    keep[0] = true;
    keep[path.len() - 1] = true;
    for &c in cuts {
        if let Some(i) = path.iter().position(|p| p.0 >= c) {
            keep[i] = true;
            if i > 0 {
                keep[i - 1] = true;
            }
        }
    }
    // RDP over each span between forced keeps.
    let forced: Vec<usize> = (0..path.len()).filter(|&i| keep[i]).collect();
    for span in forced.windows(2) {
        rdp(path, span[0], span[1], epsilon, &mut keep);
    }
    (0..path.len()).filter(|&i| keep[i]).collect()
}

fn rdp(path: &[(f64, (f64, f64), bool, f64)], start: usize, end: usize, epsilon: f64, keep: &mut [bool]) {
    if end <= start + 1 {
        return;
    }
    let (t0, a, _, _) = path[start];
    let (t1, b, _, _) = path[end];
    let mut worst = 0.0;
    let mut worst_i = start;
    for (i, p) in path.iter().enumerate().take(end).skip(start + 1) {
        let f = if t1 > t0 { (p.0 - t0) / (t1 - t0) } else { 0.0 };
        let interp = (a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f);
        let err = ((p.1.0 - interp.0).powi(2) + (p.1.1 - interp.1).powi(2)).sqrt();
        if err > worst {
            worst = err;
            worst_i = i;
        }
    }
    if worst > epsilon {
        keep[worst_i] = true;
        rdp(path, start, worst_i, epsilon, keep);
        rdp(path, worst_i, end, epsilon, keep);
    }
}

/// Split the path at shot cuts; score each segment by coverage and detection confidence.
fn segment_confidence(path: &[(f64, (f64, f64), bool, f64)], cuts: &[f64]) -> Vec<SegmentConfidence> {
    let mut segments = Vec::new();
    if path.is_empty() {
        return segments;
    }
    let mut boundaries: Vec<usize> = Vec::new();
    for i in 1..path.len() {
        if cuts.iter().any(|c| *c > path[i - 1].0 && *c <= path[i].0) {
            boundaries.push(i);
        }
    }
    boundaries.push(path.len());
    let mut start = 0usize;
    for end in boundaries {
        let slice = &path[start..end];
        if !slice.is_empty() {
            let observed: Vec<&(f64, (f64, f64), bool, f64)> = slice.iter().filter(|p| p.2).collect();
            let coverage = observed.len() as f64 / slice.len() as f64;
            let mean_conf = if observed.is_empty() { 0.0 } else { observed.iter().map(|p| p.3).sum::<f64>() / observed.len() as f64 };
            let confidence = (mean_conf * (0.5 + 0.5 * coverage)).min(0.99);
            let mut reasons = Vec::new();
            if coverage < 0.6 {
                reasons.push(format!("face observed in only {:.0}% of samples; crop held/interpolated elsewhere", coverage * 100.0));
            }
            if mean_conf > 0.0 && mean_conf < 0.75 {
                reasons.push(format!("mean detection confidence {mean_conf:.2} is low (profile, occlusion or low light?)"));
            }
            if reasons.is_empty() {
                reasons.push("face tracked consistently".into());
            }
            let level = if confidence >= 0.8 {
                ConfidenceLevel::High
            } else if confidence >= 0.55 {
                ConfidenceLevel::Medium
            } else {
                ConfidenceLevel::Low
            };
            segments.push(SegmentConfidence { start: slice[0].0, end: slice[slice.len() - 1].0, confidence, level, reasons });
        }
        start = end;
    }
    segments
}

/// Mean absolute crop-centre acceleration (px/s²) over keyframes — the jitter metric
/// for tests and the §24 inspector. Lower is smoother; a held crop is 0.
pub fn jitter_metric(keyframes: &[CropKeyframe]) -> f64 {
    if keyframes.len() < 3 {
        return 0.0;
    }
    let mut total = 0.0;
    let mut n = 0usize;
    for w in keyframes.windows(3) {
        let dt1 = (w[1].time - w[0].time).max(1e-9);
        let dt2 = (w[2].time - w[1].time).max(1e-9);
        let c: Vec<(f64, f64)> = w.iter().map(|k| (k.crop.center().0 as f64, k.crop.center().1 as f64)).collect();
        let v1 = ((c[1].0 - c[0].0) / dt1, (c[1].1 - c[0].1) / dt1);
        let v2 = ((c[2].0 - c[1].0) / dt2, (c[2].1 - c[1].1) / dt2);
        let dt = (dt1 + dt2) / 2.0;
        total += (((v2.0 - v1.0) / dt).powi(2) + ((v2.1 - v1.1) / dt).powi(2)).sqrt();
        n += 1;
    }
    total / n.max(1) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(cx: f32, cy: f32, w: f32, conf: f32) -> FaceBox {
        let h = w * 1.25;
        FaceBox {
            x: cx - w / 2.0,
            y: cy - h / 2.0,
            w,
            h,
            landmarks: [
                (cx - w * 0.18, cy - h * 0.1),
                (cx + w * 0.18, cy - h * 0.1),
                (cx, cy + h * 0.08),
                (cx - w * 0.15, cy + h * 0.3),
                (cx + w * 0.15, cy + h * 0.3),
            ],
            confidence: conf,
        }
    }

    /// Samples at 4 fps for `seconds`, faces from a closure over time.
    fn samples(seconds: f64, mut f: impl FnMut(f64) -> Vec<FaceBox>) -> Vec<Sample> {
        let n = (seconds * 4.0) as usize + 1;
        (0..n)
            .map(|i| {
                let t = i as f64 / 4.0;
                Sample { time: t, faces: f(t) }
            })
            .collect()
    }

    fn config() -> CropConfig {
        CropConfig::new(1920.0, 1080.0, 9.0 / 16.0)
    }

    #[test]
    fn still_face_locked_off_crop() {
        let s = samples(5.0, |_| vec![face(960.0, 450.0, 300.0, 0.95)]);
        let tracks = associate(&s, &AssocConfig::default());
        assert_eq!(tracks.len(), 1);
        let p = crop_path(&s, &tracks, &Subject::Auto, &[], &config());
        assert!(p.keyframes.len() <= 2, "{:?}", p.keyframes);
        let first = p.keyframes.first().unwrap().crop;
        let last = p.keyframes.last().unwrap().crop;
        assert!((first.x - last.x).abs() < 1.0 && (first.y - last.y).abs() < 1.0);
        assert!(first.contains(&face(960.0, 450.0, 300.0, 0.95)));
        assert_eq!(p.segments.len(), 1);
        assert_eq!(p.segments[0].level, ConfidenceLevel::High);
    }

    #[test]
    fn jittery_detections_do_not_jitter_crop() {
        // Detection centre noise ±6 px alternating at 4 fps (typical detector jitter).
        let mut i = 0;
        let s = samples(6.0, |_| {
            i += 1;
            let n = if i % 2 == 0 { 6.0 } else { -6.0 };
            vec![face(960.0 + n, 450.0 - n, 300.0, 0.9)]
        });
        let tracks = associate(&s, &AssocConfig::default());
        let p = crop_path(&s, &tracks, &Subject::Auto, &[], &config());
        let xs: Vec<f32> = p.keyframes.iter().map(|k| k.crop.x).collect();
        let spread = xs.iter().cloned().fold(f32::MIN, f32::max) - xs.iter().cloned().fold(f32::MAX, f32::min);
        assert!(spread < 20.0, "crop wandered {spread}px under detector jitter");
        assert!(jitter_metric(&p.keyframes) < 100.0, "jitter {}", jitter_metric(&p.keyframes));
    }

    #[test]
    fn linear_walk_smooth_pan_within_velocity_cap() {
        let s = samples(6.0, |t| vec![face(500.0 + 150.0 * t as f32, 450.0, 280.0, 0.93)]);
        let tracks = associate(&s, &AssocConfig::default());
        assert_eq!(tracks.len(), 1);
        let p = crop_path(&s, &tracks, &Subject::Auto, &[], &config());
        assert!(p.keyframes.len() >= 2);
        let first = p.keyframes.first().unwrap().crop.center();
        let last = p.keyframes.last().unwrap().crop;
        assert!(last.center().0 > first.0 + 400.0);
        assert!(last.contains(&face(1400.0, 450.0, 280.0, 0.93)));
        for w in p.keyframes.windows(2) {
            let dt = (w[1].time - w[0].time).max(1e-9);
            let v = (w[1].crop.center().0 - w[0].crop.center().0).abs() as f64 / dt;
            assert!(v <= 0.25 * 1920.0 * 1.5, "velocity {v}");
        }
    }

    #[test]
    fn long_dropout_no_crop_jump() {
        // Face present 0-2s, gone 2-4s, back 4-6s at the same place. Death hysteresis
        // fragments this into two tracks (honest), and the crop must not jump around.
        let s = samples(6.0, |t| if (2.0..4.0).contains(&t) { vec![] } else { vec![face(800.0, 450.0, 300.0, 0.92)] });
        let tracks = associate(&s, &AssocConfig::default());
        let p = crop_path(&s, &tracks, &Subject::Auto, &[], &config());
        assert!(!p.keyframes.is_empty());
        let xs: Vec<f32> = p.keyframes.iter().map(|k| k.crop.x).collect();
        let spread = xs.iter().cloned().fold(f32::MIN, f32::max) - xs.iter().cloned().fold(f32::MAX, f32::min);
        assert!(spread < 30.0, "crop jumped {spread}px across dropout");
    }

    #[test]
    fn brief_dropout_stays_one_track() {
        let s = samples(5.0, |t| if (2.0..2.5).contains(&t) { vec![] } else { vec![face(800.0, 450.0, 300.0, 0.92)] });
        let tracks = associate(&s, &AssocConfig::default());
        assert_eq!(tracks.len(), 1);
    }

    #[test]
    fn crossing_faces_keep_identity() {
        let s = samples(6.0, |t| vec![face(500.0 + 155.0 * t as f32, 430.0, 260.0, 0.94), face(1420.0 - 155.0 * t as f32, 470.0, 260.0, 0.94)]);
        let tracks = associate(&s, &AssocConfig::default());
        assert_eq!(tracks.len(), 2);
        let mut ends: Vec<(f32, f32)> =
            tracks.iter().map(|t| (t.observations.first().unwrap().face.center().0, t.observations.last().unwrap().face.center().0)).collect();
        ends.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert!(ends[0].1 > 1200.0, "left-starting track ended at {}", ends[0].1);
        assert!(ends[1].1 < 720.0, "right-starting track ended at {}", ends[1].1);
    }

    #[test]
    fn shot_cut_resets_instead_of_panning() {
        let s = samples(6.0, |t| vec![face(if t < 3.0 { 450.0 } else { 1470.0 }, 450.0, 300.0, 0.95)]);
        let tracks = associate(&s, &AssocConfig::default());
        let p = crop_path(&s, &tracks, &Subject::Auto, &[3.0], &config());
        assert_eq!(p.segments.len(), 2);
        let before = p.keyframes.iter().filter(|k| k.time < 3.0).last().unwrap();
        let after = p.keyframes.iter().find(|k| k.time >= 3.0).unwrap();
        assert!(before.crop.contains(&face(450.0, 450.0, 300.0, 0.95)));
        assert!(after.crop.contains(&face(1470.0, 450.0, 300.0, 0.95)));
        assert!(p.keyframes.iter().all(|k| k.crop.center().0 < 800.0 || k.crop.center().0 > 1120.0));
    }

    #[test]
    fn group_framing_contains_both() {
        let s = samples(4.0, |_| vec![face(750.0, 450.0, 260.0, 0.93), face(1170.0, 450.0, 260.0, 0.93)]);
        let tracks = associate(&s, &AssocConfig::default());
        assert_eq!(tracks.len(), 2);
        let ids: Vec<u32> = tracks.iter().map(|t| t.id).collect();
        let cfg = CropConfig::new(1920.0, 1080.0, 1.0);
        let p = crop_path(&s, &tracks, &Subject::Group(ids), &[], &cfg);
        let crop = p.keyframes.first().unwrap().crop;
        assert!(crop.contains(&face(750.0, 450.0, 260.0, 0.93)));
        assert!(crop.contains(&face(1170.0, 450.0, 260.0, 0.93)));
    }

    #[test]
    fn keep_out_bottom_shifts_face_above_captions() {
        // Portrait source, square crop: the window can shift vertically.
        let s = samples(3.0, |_| vec![face(540.0, 1400.0, 300.0, 0.95)]);
        let tracks = associate(&s, &AssocConfig::default());
        let mut cfg = CropConfig::new(1080.0, 1920.0, 1.0);
        cfg.keep_out.bottom_frac = 0.25;
        let p = crop_path(&s, &tracks, &Subject::Auto, &[], &cfg);
        let crop = p.keyframes.first().unwrap().crop;
        let face_bottom_in_crop = (1400.0 + 187.5) - crop.y;
        assert!(face_bottom_in_crop <= 0.75 * crop.h + 1.0, "face bottom {face_bottom_in_crop} of {}", crop.h);
        assert!(crop.contains(&face(540.0, 1400.0, 300.0, 0.95)));
    }

    #[test]
    fn keep_out_unsatisfiable_warns() {
        // 16:9 -> 9:16 crop is full-height: a low face cannot clear the caption band.
        let s = samples(3.0, |_| vec![face(960.0, 800.0, 300.0, 0.95)]);
        let tracks = associate(&s, &AssocConfig::default());
        let mut cfg = config();
        cfg.keep_out.bottom_frac = 0.25;
        let p = crop_path(&s, &tracks, &Subject::Auto, &[], &cfg);
        assert!(p.warnings.iter().any(|w| w.contains("keep-out")), "{:?}", p.warnings);
    }

    #[test]
    fn no_faces_empty_proposal_with_warning() {
        let s = samples(3.0, |_| vec![]);
        let tracks = associate(&s, &AssocConfig::default());
        assert!(tracks.is_empty());
        let p = crop_path(&s, &tracks, &Subject::Auto, &[], &config());
        assert!(p.keyframes.is_empty());
        assert!(!p.warnings.is_empty());
    }

    #[test]
    fn spurious_single_detection_dropped() {
        let s = samples(4.0, |t| {
            let mut v = vec![face(960.0, 450.0, 300.0, 0.95)];
            if (t - 2.0).abs() < 1e-9 {
                v.push(face(200.0, 200.0, 120.0, 0.65));
            }
            v
        });
        let tracks = associate(&s, &AssocConfig::default());
        assert_eq!(tracks.len(), 1);
    }

    #[test]
    fn auto_subject_prefers_presenter() {
        let s = samples(6.0, |t| {
            let mut v = vec![face(960.0, 450.0, 340.0, 0.95)];
            if t < 2.0 {
                v.push(face(250.0, 400.0, 130.0, 0.9));
            }
            v
        });
        let tracks = associate(&s, &AssocConfig::default());
        let id = auto_subject(&tracks, 6.0, 1920.0, 1080.0).unwrap();
        let chosen = tracks.iter().find(|t| t.id == id).unwrap();
        assert!(chosen.observations.len() > 20);
    }
}
