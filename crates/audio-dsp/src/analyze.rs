//! Measured audio analysis for Audio Intelligence (spec §10): one streaming pass over
//! source audio producing the numbers the voice-chain proposal is built from — BS.1770
//! loudness / true peak (via [`LoudnessMeter`]), noise-floor and speech-level estimates
//! from a 10 ms frame-level histogram, SNR estimate, silence ratio, clipping count,
//! crest factor, DC offset, and coarse band energies (rumble / body / presence /
//! sibilance) from biquad filters on the mono mixdown.
//!
//! Everything here is measured, never guessed: percentiles come from the actual frame
//! levels, band energies from actual filtered samples. The estimates are labelled as
//! estimates because a percentile is not a voice-activity oracle — continuous music or
//! ambience with no pauses reads its quietest frames as the "noise floor".

use crate::biquad::{Biquad, Coeffs, FilterType};
use crate::loudness::LoudnessMeter;

/// Frame length for the level histogram.
const FRAME_S: f64 = 0.010;
/// Histogram span: −120…0 dBFS in 1 dB bins (levels above 0 dBFS land in the top bin).
const BINS: usize = 121;
/// A frame quieter than this counts as silence for the silence ratio.
pub const SILENCE_DBFS: f64 = -50.0;
/// |sample| at or above this counts as clipped (full-scale / intersample-unsafe).
pub const CLIP_LEVEL: f32 = 0.999;

/// One clip's measured audio report. Levels are dBFS unless named LUFS / dBTP;
/// non-finite loudness (digital silence) is reported as `f64::NEG_INFINITY`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioReport {
    pub duration_s: f64,
    pub channels: usize,
    pub integrated_lufs: f64,
    pub loudness_range_lu: f64,
    pub max_short_term_lufs: f64,
    pub sample_peak_dbfs: f64,
    pub true_peak_dbtp: f64,
    /// Whole-clip RMS (all channels pooled).
    pub rms_dbfs: f64,
    /// Sample peak − RMS: how spiky the signal is.
    pub crest_db: f64,
    /// 10th-percentile 10 ms frame level: the room / hiss between phrases.
    pub noise_floor_dbfs: f64,
    /// 90th-percentile 10 ms frame level: typical loud speech frames.
    pub speech_level_dbfs: f64,
    /// `speech_level − noise_floor`, capped at 80 dB. An estimate (see module docs).
    pub snr_db: f64,
    /// Fraction of 10 ms frames below [`SILENCE_DBFS`] (0…1).
    pub silence_ratio: f64,
    /// Samples at/above [`CLIP_LEVEL`] across all channels.
    pub clipping_samples: u64,
    pub total_samples: u64,
    /// Mean sample value (mono mixdown); |value| ≫ 0.001 means DC offset.
    pub dc_offset: f64,
    /// Band RMS (dBFS, mono mixdown): below ~120 Hz (rumble / handling noise).
    pub rumble_dbfs: f64,
    /// Band RMS around 1 kHz (voice body).
    pub body_dbfs: f64,
    /// Band RMS around 4 kHz (presence / intelligibility).
    pub presence_dbfs: f64,
    /// Band RMS above ~5.5 kHz (sibilance region the de-esser works on).
    pub sibilance_dbfs: f64,
}

impl AudioReport {
    /// Sibilance energy relative to presence: strongly positive = harsh "s" sounds.
    pub fn sibilance_excess_db(&self) -> f64 {
        self.sibilance_dbfs - self.presence_dbfs
    }
    /// Rumble energy relative to voice body: near/above 0 = rumble dominates.
    pub fn rumble_excess_db(&self) -> f64 {
        self.rumble_dbfs - self.body_dbfs
    }
    pub fn clipping_ratio(&self) -> f64 {
        if self.total_samples == 0 { 0.0 } else { self.clipping_samples as f64 / self.total_samples as f64 }
    }
}

/// Streaming analyser: feed planar blocks of any size, then [`Analyzer::finish`].
/// Memory is bounded (histogram + filter state), independent of clip length.
pub struct Analyzer {
    sr: f64,
    channels: usize,
    meter: LoudnessMeter,
    frame_len: usize,
    frame_pos: usize,
    frame_power: f64,
    hist: [u64; BINS],
    frames: u64,
    silent_frames: u64,
    sum_sq: f64,
    samples: u64,
    clipping: u64,
    dc_sum: f64,
    bands: [(Coeffs, Biquad, f64); 4], // coeffs, state, summed squares (mono mixdown)
}

impl Analyzer {
    pub fn new(sample_rate: f64, channels: usize) -> Self {
        let sr = sample_rate.max(1.0);
        let ch = channels.max(1);
        let band = |kind, freq, q| (Coeffs::design(kind, sr, freq, q, 0.0), Biquad::default(), 0.0);
        Analyzer {
            sr,
            channels: ch,
            meter: LoudnessMeter::new(sr, ch),
            frame_len: ((sr * FRAME_S).round() as usize).max(1),
            frame_pos: 0,
            frame_power: 0.0,
            hist: [0; BINS],
            frames: 0,
            silent_frames: 0,
            sum_sq: 0.0,
            samples: 0,
            clipping: 0,
            dc_sum: 0.0,
            bands: [
                band(FilterType::LowPass, 120.0, 0.707),
                band(FilterType::BandPass, 1000.0, 0.5),
                band(FilterType::BandPass, 4000.0, 1.2),
                band(FilterType::HighPass, 5500.0, 0.707),
            ],
        }
    }

    fn close_frame(&mut self) {
        if self.frame_pos == 0 {
            return;
        }
        let mean = self.frame_power / self.frame_pos as f64;
        let db = 10.0 * mean.max(1e-12).log10();
        let bin = ((db + 120.0).floor() as i64).clamp(0, BINS as i64 - 1) as usize;
        self.hist[bin] += 1;
        self.frames += 1;
        if db < SILENCE_DBFS {
            self.silent_frames += 1;
        }
        self.frame_pos = 0;
        self.frame_power = 0.0;
    }

    /// Feed one planar block (extra channels beyond the constructor count are ignored;
    /// missing channels count as silence).
    pub fn push(&mut self, channels: &[&[f32]]) {
        let n = channels.iter().map(|c| c.len()).min().unwrap_or(0);
        if n == 0 {
            return;
        }
        let used: Vec<&[f32]> = (0..self.channels).map(|c| channels.get(c).copied().unwrap_or(&[])).collect();
        self.meter.process(&used);
        let inv_ch = 1.0 / self.channels as f64;
        for i in 0..n {
            let mut mono = 0.0f64;
            let mut power = 0.0f64;
            for c in &used {
                let x = c.get(i).copied().unwrap_or(0.0);
                if x.abs() >= CLIP_LEVEL {
                    self.clipping += 1;
                }
                let xd = x as f64;
                mono += xd;
                power += xd * xd;
            }
            mono *= inv_ch;
            self.dc_sum += mono;
            self.sum_sq += power * inv_ch;
            self.samples += 1;
            for (coeffs, state, acc) in &mut self.bands {
                let y = state.tick(coeffs, mono);
                *acc += y * y;
            }
            self.frame_power += power * inv_ch;
            self.frame_pos += 1;
            if self.frame_pos >= self.frame_len {
                self.close_frame();
            }
        }
    }

    fn percentile_db(&self, pct: f64) -> f64 {
        if self.frames == 0 {
            return -120.0;
        }
        let target = (self.frames as f64 * pct).ceil().max(1.0) as u64;
        let mut acc = 0u64;
        for (bin, &count) in self.hist.iter().enumerate() {
            acc += count;
            if acc >= target {
                return bin as f64 - 120.0 + 0.5;
            }
        }
        0.5
    }

    pub fn finish(mut self) -> AudioReport {
        self.close_frame();
        let summary = self.meter.summary();
        let n = self.samples.max(1) as f64;
        let rms_dbfs = 10.0 * (self.sum_sq / n).max(1e-12).log10();
        let noise = self.percentile_db(0.10);
        let speech = self.percentile_db(0.90);
        let band_db = |acc: f64| 10.0 * (acc / n).max(1e-12).log10();
        AudioReport {
            duration_s: self.samples as f64 / self.sr,
            channels: self.channels,
            integrated_lufs: summary.integrated_lufs,
            loudness_range_lu: summary.loudness_range_lu,
            max_short_term_lufs: summary.max_short_term_lufs,
            sample_peak_dbfs: summary.sample_peak_dbfs,
            true_peak_dbtp: summary.true_peak_dbtp,
            rms_dbfs,
            crest_db: summary.sample_peak_dbfs - rms_dbfs,
            noise_floor_dbfs: noise,
            speech_level_dbfs: speech,
            snr_db: (speech - noise).clamp(0.0, 80.0),
            silence_ratio: if self.frames == 0 { 0.0 } else { self.silent_frames as f64 / self.frames as f64 },
            clipping_samples: self.clipping,
            total_samples: self.samples * self.channels as u64,
            dc_offset: self.dc_sum / n,
            rumble_dbfs: band_db(self.bands[0].2),
            body_dbfs: band_db(self.bands[1].2),
            presence_dbfs: band_db(self.bands[2].2),
            sibilance_dbfs: band_db(self.bands[3].2),
        }
    }
}

/// Analyse a whole planar programme in one call.
pub fn analyze(channels: &[&[f32]], sample_rate: f64) -> AudioReport {
    let mut a = Analyzer::new(sample_rate, channels.len());
    a.push(channels);
    a.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loudness::{measure, normalize_gain_db_peak_limited};
    use crate::testutil::*;

    const SR: f64 = 48_000.0;

    /// Speech-like bursts: 0.4 s of 300 Hz tone at `amp`, 0.4 s of room noise at `noise_amp`.
    fn bursts(secs: f64, amp: f64, noise_amp: f64) -> Vec<f32> {
        let mut rng = Rng::new(7);
        let n = (secs * SR) as usize;
        (0..n)
            .map(|i| {
                let t = i as f64 / SR;
                if (t % 0.8) < 0.4 { (amp * (2.0 * std::f64::consts::PI * 300.0 * t).sin()) as f32 } else { (noise_amp * rng.uniform() as f64) as f32 }
            })
            .collect()
    }

    #[test]
    fn known_sine_loudness_and_peak() {
        // −20 dBFS 1 kHz sine, mono: integrated ≈ −23 LUFS (K-weighting ≈ +0 dB at 1 kHz,
        // sine RMS is −3 dB below peak, BS.1770 mono sums one channel).
        let x = sine(1000.0, 0.1, SR, SR as usize * 3, 0.0);
        let r = analyze(&[&x], SR);
        assert!((r.sample_peak_dbfs - -20.0).abs() < 0.2, "peak {}", r.sample_peak_dbfs);
        assert!((r.integrated_lufs - -23.0).abs() < 1.0, "lufs {}", r.integrated_lufs);
        assert!(r.true_peak_dbtp >= r.sample_peak_dbfs - 0.1 && r.true_peak_dbtp < -19.0, "tp {}", r.true_peak_dbtp);
        assert_eq!(r.clipping_samples, 0);
        assert!(r.silence_ratio < 0.05);
        assert!((r.crest_db - 3.0).abs() < 0.3, "crest {}", r.crest_db);
    }

    #[test]
    fn noise_floor_snr_and_silence_from_bursts() {
        // Speech bursts at −14 dBFS peak over −60 dBFS-ish noise, half the time silent-ish.
        let x = bursts(8.0, 0.2, 0.001);
        let r = analyze(&[&x], SR);
        assert!(r.noise_floor_dbfs < -50.0, "noise floor {}", r.noise_floor_dbfs);
        assert!(r.speech_level_dbfs > -25.0, "speech {}", r.speech_level_dbfs);
        assert!(r.snr_db > 30.0, "snr {}", r.snr_db);
        assert!(r.silence_ratio > 0.3 && r.silence_ratio < 0.7, "silence {}", r.silence_ratio);
    }

    #[test]
    fn clipping_and_dc_are_counted() {
        let mut x = sine(440.0, 1.2, SR, SR as usize, 0.0);
        for v in &mut x {
            *v = v.clamp(-1.0, 1.0) + 0.05;
        }
        let r = analyze(&[&x], SR);
        assert!(r.clipping_samples > 1000, "clipping {}", r.clipping_samples);
        assert!(r.dc_offset > 0.03, "dc {}", r.dc_offset);
    }

    #[test]
    fn bands_separate_rumble_presence_and_sibilance() {
        let low = sine(60.0, 0.3, SR, SR as usize * 2, 0.0);
        let r = analyze(&[&low], SR);
        assert!(r.rumble_excess_db() > 10.0, "rumble excess {}", r.rumble_excess_db());
        let sib = sine(8000.0, 0.3, SR, SR as usize * 2, 0.0);
        let r = analyze(&[&sib], SR);
        assert!(r.sibilance_excess_db() > 5.0, "sibilance excess {}", r.sibilance_excess_db());
    }

    #[test]
    fn streaming_matches_one_shot() {
        let x = bursts(4.0, 0.25, 0.002);
        let whole = analyze(&[&x], SR);
        let mut a = Analyzer::new(SR, 1);
        for chunk in x.chunks(1000) {
            a.push(&[chunk]);
        }
        let streamed = a.finish();
        assert!((whole.integrated_lufs - streamed.integrated_lufs).abs() < 0.05);
        assert!((whole.noise_floor_dbfs - streamed.noise_floor_dbfs).abs() < 1.5);
        assert_eq!(whole.clipping_samples, streamed.clipping_samples);
    }

    #[test]
    fn normalization_hits_target_with_true_peak_ceiling() {
        // Quiet speech bursts; gain to −14 LUFS, then a true-peak limiter at −1 dBTP
        // must keep the ceiling while landing within ±0.5 LU of target.
        let x = bursts(10.0, 0.05, 0.0005);
        let before = measure(&[&x], SR);
        let gain_db = normalize_gain_db_peak_limited(before.integrated_lufs, -14.0, before.true_peak_dbtp, 6.0);
        let g = 10f64.powf(gain_db / 20.0) as f32;
        let mut y: Vec<f32> = x.iter().map(|v| v * g).collect();
        let mut lim = crate::create_effect("limiter", SR as f32, 1).expect("limiter registered");
        lim.set_param("ceiling", -1.0);
        lim.process(&mut [&mut y]);
        let after = measure(&[&y], SR);
        assert!((after.integrated_lufs - -14.0).abs() <= 0.5, "after {} LUFS (gain {gain_db:.1} dB)", after.integrated_lufs);
        assert!(after.true_peak_dbtp <= -0.8, "true peak {} dBTP over ceiling", after.true_peak_dbtp);
    }

    #[test]
    fn gate_attenuates_below_threshold_noise() {
        // Loud bursts over audible hiss; gate threshold between the two.
        let x = bursts(6.0, 0.3, 0.01);
        let mut y = x.clone();
        let mut gate = crate::create_effect("gate", SR as f32, 1).expect("gate registered");
        gate.set_param("threshold", -32.0);
        gate.set_param("range", 40.0);
        gate.process(&mut [&mut y]);
        // 0.5–0.75 s is inside a noise-only stretch (speech is 0–0.4, 0.8–1.2, …).
        let seg = (0.5 * SR) as usize..(0.75 * SR) as usize;
        let before = rms(&x[seg.clone()]);
        let after = rms(&y[seg]);
        assert!(db(after / before) < -12.0, "gate only cut {:.1} dB", db(after / before));
    }
}
