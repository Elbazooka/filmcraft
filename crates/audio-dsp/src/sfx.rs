//! Procedurally synthesized sound effects (spec §9, SFX Intelligence v1).
//!
//! Every sound here is **original DSP generated in this module** — filtered noise,
//! pitch-dropping sines, deterministic chirp schedules. No third-party sample is
//! bundled, so there is no licence to verify and nothing to attribute; each asset is
//! labelled `synthesized/original` in its catalogue entry. External libraries
//! (Pixabay / Mixkit / Freesound) are a future decision: they need API keys and
//! per-file licence verification before a single file may be used commercially
//! (spec §9/§31), and are deliberately not faked here.
//!
//! **No music, structurally:** [`SfxCategory`] has exactly two variants — `Sfx` and
//! `Ambience`. There is no music kind to propose, render or place (§32 absolute rule).
//!
//! Rendering is deterministic: same kind + params + seed → identical samples, so a
//! proposal preview and its applied asset match, and tests can pin the output.
//! Each render is peak-normalized to an intensity-derived ceiling and tagged with
//! its measured peak/RMS so the engine can place it at a stated level relative to
//! the narration (and duck it under speech — never covering the narrator).

use crate::biquad::{Biquad, Coeffs, FilterType};

/// The only two categories SFX Intelligence may ever emit. No `Music` variant exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SfxCategory {
    Sfx,
    Ambience,
}

impl SfxCategory {
    pub fn label(self) -> &'static str {
        match self {
            SfxCategory::Sfx => "SFX",
            SfxCategory::Ambience => "Ambience",
        }
    }
}

/// One synthesizable sound. Beds are loop-crossfaded so consecutive tiles join cleanly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SfxKind {
    /// Band-passed noise sweep — scene transitions.
    Whoosh,
    /// Rising noise + tone ending exactly at the reveal (the hit point is the clip end).
    Riser,
    /// Sub sine drop + noise transient — emphasis / reveal impact.
    Hit,
    /// Lub-dub thumps, rate rising slightly with intensity — suspense under a line.
    Heartbeat,
    /// Slow-filtered pink noise with wandering cutoff — exterior ambience bed.
    WindBed,
    /// Very low filtered noise — interior room-tone bed (synthesized, not a recording).
    RoomToneBed,
    /// Quiet noise bed + deterministic synthesized chirps — night exterior bed.
    NightBed,
}

impl SfxKind {
    pub const ALL: [SfxKind; 7] =
        [SfxKind::Whoosh, SfxKind::Riser, SfxKind::Hit, SfxKind::Heartbeat, SfxKind::WindBed, SfxKind::RoomToneBed, SfxKind::NightBed];

    pub fn id(self) -> &'static str {
        match self {
            SfxKind::Whoosh => "whoosh",
            SfxKind::Riser => "riser",
            SfxKind::Hit => "hit",
            SfxKind::Heartbeat => "heartbeat",
            SfxKind::WindBed => "windBed",
            SfxKind::RoomToneBed => "roomToneBed",
            SfxKind::NightBed => "nightBed",
        }
    }

    pub fn from_id(id: &str) -> Option<SfxKind> {
        SfxKind::ALL.iter().copied().find(|k| k.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            SfxKind::Whoosh => "Whoosh (synthesized)",
            SfxKind::Riser => "Riser (synthesized)",
            SfxKind::Hit => "Impact Hit (synthesized)",
            SfxKind::Heartbeat => "Heartbeat (synthesized)",
            SfxKind::WindBed => "Wind Bed (synthesized)",
            SfxKind::RoomToneBed => "Room Tone Bed (synthesized)",
            SfxKind::NightBed => "Night Bed with Chirps (synthesized)",
        }
    }

    pub fn category(self) -> SfxCategory {
        match self {
            SfxKind::WindBed | SfxKind::RoomToneBed | SfxKind::NightBed => SfxCategory::Ambience,
            _ => SfxCategory::Sfx,
        }
    }

    pub fn is_bed(self) -> bool {
        self.category() == SfxCategory::Ambience
    }

    /// (min, default, max) duration in seconds; renders clamp into this range.
    pub fn duration_range(self) -> (f64, f64, f64) {
        match self {
            SfxKind::Whoosh => (0.3, 0.9, 3.0),
            SfxKind::Riser => (0.8, 2.5, 8.0),
            SfxKind::Hit => (0.4, 1.6, 4.0),
            SfxKind::Heartbeat => (1.5, 6.0, 30.0),
            _ => (4.0, 30.0, 120.0),
        }
    }

    /// Licence label carried into the project: these are generated, never sampled.
    pub fn licence(self) -> &'static str {
        "synthesized/original (FilmCraft DSP, no third-party sample)"
    }
}

/// Render parameters. `intensity` 0..1 scales level and internal energy;
/// `seed` makes the noise/chirp schedule reproducible.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SfxParams {
    pub duration_s: f64,
    pub intensity: f64,
    pub seed: u64,
}

impl SfxParams {
    pub fn new(duration_s: f64, intensity: f64, seed: u64) -> Self {
        SfxParams { duration_s, intensity: intensity.clamp(0.0, 1.0), seed }
    }
}

/// One rendered stereo clip, planar, with measured level tags.
#[derive(Clone, Debug)]
pub struct SfxClip {
    pub kind: SfxKind,
    pub sample_rate: u32,
    pub channels: [Vec<f32>; 2],
    pub peak_dbfs: f64,
    pub rms_dbfs: f64,
}

impl SfxClip {
    pub fn frames(&self) -> usize {
        self.channels[0].len()
    }
    pub fn duration_s(&self) -> f64 {
        self.frames() as f64 / self.sample_rate.max(1) as f64
    }
    /// Interleaved samples for WAV writing.
    pub fn interleaved(&self) -> Vec<f32> {
        let mut out = Vec::with_capacity(self.frames() * 2);
        for i in 0..self.frames() {
            out.push(self.channels[0][i]);
            out.push(self.channels[1][i]);
        }
        out
    }
}

/// Deterministic xorshift64* noise source, white in −1..1.
struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        // splitmix64 finalizer so neighbouring seeds decorrelate fully.
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        Rng((z ^ (z >> 31)) | 1)
    }
    fn next(&mut self) -> f64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        let v = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
        ((v >> 40) as f64 / (1u64 << 24) as f64) * 2.0 - 1.0
    }
}

/// One-pole pinkish/brownish colouring of white noise.
struct Colour {
    lp: f64,
    coef: f64,
}
impl Colour {
    fn new(coef: f64) -> Self {
        Colour { lp: 0.0, coef }
    }
    fn tick(&mut self, white: f64) -> f64 {
        self.lp += self.coef * (white - self.lp);
        self.lp
    }
}

/// Run `src` through a biquad whose frequency follows `freq_at(t01)` (recomputed per block).
fn swept(src: &[f64], sr: f64, kind: FilterType, q: f64, freq_at: impl Fn(f64) -> f64) -> Vec<f64> {
    let mut out = vec![0.0f64; src.len()];
    let mut filt = Biquad::default();
    let block = 128usize;
    let n = src.len().max(1);
    let mut i = 0;
    while i < src.len() {
        let end = (i + block).min(src.len());
        let t01 = i as f64 / n as f64;
        let c = Coeffs::design(kind, sr, freq_at(t01), q, 0.0);
        for j in i..end {
            out[j] = filt.tick(&c, src[j]);
        }
        i = end;
    }
    out
}

fn noise(rng: &mut Rng, frames: usize) -> Vec<f64> {
    (0..frames).map(|_| rng.next()).collect()
}

fn coloured(rng: &mut Rng, frames: usize, coef: f64) -> Vec<f64> {
    let mut c = Colour::new(coef);
    (0..frames).map(|_| c.tick(rng.next())).collect()
}

/// Raised-cosine fade in/out applied in place (seconds each side).
fn fades(x: &mut [f64], sr: f64, fade_in_s: f64, fade_out_s: f64) {
    let n = x.len();
    let fi = ((fade_in_s * sr) as usize).min(n);
    let fo = ((fade_out_s * sr) as usize).min(n);
    for i in 0..fi {
        let g = 0.5 - 0.5 * (std::f64::consts::PI * i as f64 / fi.max(1) as f64).cos();
        x[i] *= g;
    }
    for i in 0..fo {
        let g = 0.5 - 0.5 * (std::f64::consts::PI * i as f64 / fo.max(1) as f64).cos();
        x[n - 1 - i] *= g;
    }
}

/// Equal-power loop crossfade: the tail folds into the head so tiles join seamlessly.
/// `x` must hold `frames + xf` samples; returns exactly `frames`.
fn loop_fold(x: &[f64], frames: usize, xf: usize) -> Vec<f64> {
    let mut out = x[..frames].to_vec();
    for i in 0..xf.min(frames) {
        let g = i as f64 / xf.max(1) as f64;
        out[i] = out[i] * g.sqrt() + x[frames + i] * (1.0 - g).sqrt();
    }
    out
}

fn render_channel(kind: SfxKind, p: &SfxParams, sr: f64, frames: usize, seed: u64) -> Vec<f64> {
    let inten = p.intensity;
    let dur = frames as f64 / sr;
    let mut rng = Rng::new(seed);
    match kind {
        SfxKind::Whoosh => {
            let src = noise(&mut rng, frames);
            let peak_hz = 1400.0 + 1600.0 * inten;
            let mut x = swept(&src, sr, FilterType::BandPass, 1.1, |t| {
                // 300 Hz → peak at 55% → 500 Hz: the pass-by shape.
                if t < 0.55 {
                    300.0 * (peak_hz / 300.0).powf(t / 0.55)
                } else {
                    peak_hz * (500.0 / peak_hz).powf((t - 0.55) / 0.45)
                }
            });
            for (i, v) in x.iter_mut().enumerate() {
                let t = i as f64 / frames.max(1) as f64;
                *v *= (std::f64::consts::PI * t).sin().powi(2);
            }
            x
        }
        SfxKind::Riser => {
            let src = noise(&mut rng, frames);
            let top = 2600.0 + 2400.0 * inten;
            let mut x = swept(&src, sr, FilterType::BandPass, 2.2, |t| 380.0 * (top / 380.0).powf(t * t));
            let mut phase = 0.0f64;
            for (i, v) in x.iter_mut().enumerate() {
                let t = i as f64 / frames.max(1) as f64;
                let f = 85.0 * (4.2f64).powf(t);
                phase += f / sr;
                let tone = (2.0 * std::f64::consts::PI * phase).sin() * 0.35;
                // Exponential rise; the clip END is the hit point, so no long fade-out.
                *v = (*v * 1.6 + tone) * (0.04 + 0.96 * t.powf(2.6));
            }
            fades(&mut x, sr, 0.05, 0.02);
            x
        }
        SfxKind::Hit => {
            let src = noise(&mut rng, frames);
            let transient = swept(&src, sr, FilterType::LowPass, 0.7, |_| 900.0);
            let mut phase = 0.0f64;
            let start_hz = 105.0 + 35.0 * inten;
            (0..frames)
                .map(|i| {
                    let t = i as f64 / sr;
                    let f = 36.0 + (start_hz - 36.0) * (-t * 9.0).exp();
                    phase += f / sr;
                    let body = (2.0 * std::f64::consts::PI * phase).sin() * (-t * (2.2 + 1.5 * (1.0 - inten))).exp();
                    let crack = transient[i] * (-t * 55.0).exp() * 0.8;
                    body + crack
                })
                .collect()
        }
        SfxKind::Heartbeat => {
            let bpm = 52.0 + 34.0 * inten + ((seed % 5) as f64 - 2.0);
            let beat = 60.0 / bpm;
            let mut out = vec![0.0f64; frames];
            let thump = |out: &mut [f64], at_s: f64, amp: f64, hz: f64| {
                let start = (at_s * sr) as usize;
                let len = (0.28 * sr) as usize;
                let mut phase = 0.0f64;
                for i in 0..len {
                    if start + i >= out.len() {
                        break;
                    }
                    let t = i as f64 / sr;
                    let f = hz * (1.0 - 0.35 * (t / 0.28));
                    phase += f / sr;
                    out[start + i] += amp * (2.0 * std::f64::consts::PI * phase).sin() * (-t * 16.0).exp();
                }
            };
            let mut t = 0.15;
            while t < dur - 0.3 {
                thump(&mut out, t, 1.0, 58.0);
                thump(&mut out, t + beat * 0.32, 0.62, 50.0);
                t += beat;
            }
            fades(&mut out, sr, 0.3, 0.5);
            out
        }
        SfxKind::WindBed | SfxKind::RoomToneBed | SfxKind::NightBed => {
            let xf = (0.8 * sr) as usize;
            let total = frames + xf;
            let mut x = match kind {
                SfxKind::WindBed => {
                    let src = coloured(&mut rng, total, 0.08);
                    let seed_phase = (seed % 628) as f64 / 100.0;
                    let mut y = swept(&src, sr, FilterType::LowPass, 0.6, |t| {
                        let lfo = 0.5 + 0.5 * (2.0 * std::f64::consts::PI * (0.07 * dur) * t + seed_phase).sin();
                        280.0 + (500.0 + 500.0 * inten) * lfo
                    });
                    for (i, v) in y.iter_mut().enumerate() {
                        let t = i as f64 / sr;
                        *v *= 0.75 + 0.25 * (2.0 * std::f64::consts::PI * 0.05 * t + seed_phase).sin();
                    }
                    y
                }
                SfxKind::RoomToneBed => {
                    let src = coloured(&mut rng, total, 0.02);
                    swept(&src, sr, FilterType::LowPass, 0.5, |_| 240.0)
                }
                _ => {
                    // Night: quiet low bed + deterministic chirp schedule.
                    let src = coloured(&mut rng, total, 0.04);
                    let mut y = swept(&src, sr, FilterType::LowPass, 0.5, |_| 420.0);
                    for v in y.iter_mut() {
                        *v *= 0.5;
                    }
                    let mut chirp_rng = Rng::new(seed ^ 0xC11C_9E37);
                    let mut t = 0.4 + (chirp_rng.next() * 0.5 + 0.5);
                    while t < dur + 0.8 {
                        let chirp_len = 0.35 + 0.3 * (chirp_rng.next() * 0.5 + 0.5);
                        let hz = 3900.0 + 700.0 * (chirp_rng.next() * 0.5 + 0.5);
                        let start = (t * sr) as usize;
                        let len = (chirp_len * sr) as usize;
                        for i in 0..len {
                            if start + i >= y.len() {
                                break;
                            }
                            let tt = i as f64 / sr;
                            let am = if (tt * 24.0).fract() < 0.55 { 1.0 } else { 0.05 };
                            let env = (std::f64::consts::PI * i as f64 / len.max(1) as f64).sin();
                            y[start + i] += 0.16 * env * am * (2.0 * std::f64::consts::PI * hz * tt).sin();
                        }
                        t += chirp_len + 0.8 + 2.2 * (chirp_rng.next() * 0.5 + 0.5);
                    }
                    y
                }
            };
            let mut folded = loop_fold(&x, frames, xf);
            x.clear();
            // Beds still get a breath of fade so a single placement never clicks.
            fades(&mut folded, sr, 0.05, 0.05);
            folded
        }
    }
}

/// Render one SFX clip (stereo, decorrelated noise per channel; hits stay centred).
pub fn render(kind: SfxKind, params: &SfxParams, sample_rate: u32) -> SfxClip {
    let sr = sample_rate.max(8_000) as f64;
    let (min, _def, max) = kind.duration_range();
    let dur = params.duration_s.clamp(min, max);
    let frames = ((dur * sr).round() as usize).max(1);
    let seed = params.seed;
    let left = render_channel(kind, params, sr, frames, seed);
    let right = match kind {
        // Centred body with a whisper of width from a second transient seed.
        SfxKind::Hit | SfxKind::Heartbeat => {
            let r = render_channel(kind, params, sr, frames, seed ^ 0x9E37_79B9);
            left.iter().zip(&r).map(|(l, r)| l * 0.92 + r * 0.08).collect()
        }
        _ => render_channel(kind, params, sr, frames, seed ^ 0x9E37_79B9),
    };
    // Peak-normalize to the intensity ceiling: beds sit far under narration by design.
    let ceiling_db = if kind.is_bed() { -27.0 + 9.0 * params.intensity } else { -15.0 + 11.0 * params.intensity };
    let peak = left.iter().chain(&right).fold(0.0f64, |m, v| m.max(v.abs())).max(1e-9);
    let gain = 10f64.powf(ceiling_db / 20.0) / peak;
    let to_f32 = |x: &[f64]| x.iter().map(|v| (v * gain).clamp(-1.0, 1.0) as f32).collect::<Vec<f32>>();
    let channels = [to_f32(&left), to_f32(&right)];
    let peak_dbfs = 20.0 * channels.iter().flatten().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-9).log10() as f64;
    let power: f64 = channels.iter().flatten().map(|v| (*v as f64).powi(2)).sum::<f64>() / (frames * 2).max(1) as f64;
    let rms_dbfs = 10.0 * power.max(1e-12).log10();
    SfxClip { kind, sample_rate: sample_rate.max(8_000), channels, peak_dbfs, rms_dbfs }
}

/// Catalogue entry for UI/docs: everything the user needs to judge a sound before use.
#[derive(Clone, Copy, Debug)]
pub struct SfxCatalogueEntry {
    pub id: &'static str,
    pub label: &'static str,
    pub category: &'static str,
    pub licence: &'static str,
    pub default_duration_s: f64,
}

pub fn catalogue() -> Vec<SfxCatalogueEntry> {
    SfxKind::ALL
        .iter()
        .map(|k| SfxCatalogueEntry {
            id: k.id(),
            label: k.label(),
            category: k.category().label(),
            licence: k.licence(),
            default_duration_s: k.duration_range().1,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    #[test]
    fn catalogue_has_no_music_and_labels_licence() {
        let cat = catalogue();
        assert_eq!(cat.len(), 7);
        for e in &cat {
            assert!(e.category == "SFX" || e.category == "Ambience", "no music category: {e:?}");
            assert!(e.licence.contains("synthesized/original"), "{e:?}");
            assert!(!e.label.to_lowercase().contains("music"));
        }
    }

    #[test]
    fn renders_are_deterministic_and_bounded() {
        for kind in SfxKind::ALL {
            let p = SfxParams::new(kind.duration_range().1, 0.6, 42);
            let a = render(kind, &p, SR);
            let b = render(kind, &p, SR);
            assert!(a.channels == b.channels, "{} deterministic", kind.id());
            assert!((a.duration_s() - kind.duration_range().1).abs() < 0.01, "{} duration", kind.id());
            assert!(a.peak_dbfs <= -3.9 && a.peak_dbfs > -30.0, "{} peak {}", kind.id(), a.peak_dbfs);
            assert!(a.rms_dbfs < a.peak_dbfs && a.rms_dbfs > -60.0, "{} rms {}", kind.id(), a.rms_dbfs);
            assert!(a.channels.iter().flatten().all(|v| v.is_finite() && v.abs() <= 1.0));
            // A different seed is a different noise realization (except pure-tone bodies differ too).
            let c = render(kind, &SfxParams::new(kind.duration_range().1, 0.6, 43), SR);
            assert!(a.channels[0] != c.channels[0], "{} seed matters", kind.id());
        }
    }

    #[test]
    fn duration_clamps_and_intensity_scales_level() {
        let short = render(SfxKind::Whoosh, &SfxParams::new(0.01, 0.5, 7), SR);
        assert!((short.duration_s() - 0.3).abs() < 0.01);
        let long = render(SfxKind::Hit, &SfxParams::new(99.0, 0.5, 7), SR);
        assert!((long.duration_s() - 4.0).abs() < 0.01);
        let quiet = render(SfxKind::Hit, &SfxParams::new(1.6, 0.0, 7), SR);
        let loud = render(SfxKind::Hit, &SfxParams::new(1.6, 1.0, 7), SR);
        assert!(loud.peak_dbfs - quiet.peak_dbfs > 9.0, "intensity is level: {} vs {}", quiet.peak_dbfs, loud.peak_dbfs);
        let bed = render(SfxKind::WindBed, &SfxParams::new(10.0, 1.0, 7), SR);
        assert!(bed.peak_dbfs <= -17.9, "beds stay under narration: {}", bed.peak_dbfs);
    }

    #[test]
    fn riser_ends_loud_hit_starts_loud_bed_loops() {
        let riser = render(SfxKind::Riser, &SfxParams::new(2.5, 0.7, 3), SR);
        let head = riser.channels[0][..SR as usize / 4].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let tail = riser.channels[0][riser.frames() - SR as usize / 4..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(tail > head * 3.0, "riser rises to its end: {head} -> {tail}");
        let hit = render(SfxKind::Hit, &SfxParams::new(1.6, 0.7, 3), SR);
        let h_head = hit.channels[0][..SR as usize / 10].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let h_tail = hit.channels[0][hit.frames() - SR as usize / 10..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(h_head > h_tail * 3.0, "hit decays: {h_head} -> {h_tail}");
        // Loop fold: first and last samples are both near the bed's local level, no click step
        // larger than the bed's own sample-to-sample movement.
        let bed = render(SfxKind::NightBed, &SfxParams::new(8.0, 0.5, 3), SR);
        let step = (bed.channels[0][0] - bed.channels[0][bed.frames() - 1]).abs();
        assert!(step < 0.05, "bed tiles without a click: step {step}");
    }
}
