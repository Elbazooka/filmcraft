//! Audio Intelligence v1 (`audio.*`, spec §10): measured analysis of source audio and
//! a measured voice-chain proposal, ducking under narration, and loudness/tone
//! consistency matching. Local DSP only — no model, no external service, no cost.
//! Voice isolation / speaker separation need a separation model and are a future
//! decision with costs stated first (spec §10/§32); nothing here regenerates speech
//! or changes the narrator's identity, and no music is proposed or touched.
//!
//! Assisted mode (§26): every mutating command defaults to `dryRun: true` — analysis
//! plus the exact settings it would write, each with its measured reason and a
//! confidence capped at 0.97 (§29). Applying writes ordinary, adjustable clip data:
//! Essential Sound Dialogue settings (repair/clarity/loudness) reconciled into clip
//! effects by the existing machinery, plus one Dynamics rack instance for the
//! gate/expander/limiter the Essential panel has no slot for. One undo step per
//! command; source media is never modified.

use serde_json::{Value, json};

use filmcraft_audio_dsp::analyze::{Analyzer, AudioReport};
use filmcraft_project::essential::{self as es, AudioType, EssentialSound, Slot};
use filmcraft_project::{ClipId, ItemKind, ParamValue, TrackItem, TrackKind, find_effect};
use filmcraft_render::SourceProvider;
use filmcraft_time::{TICKS_PER_SECOND, Tick};

use crate::commands::{CommandSpec, bad, bool_p, f64_p, has_seq, str_p, target_clips_p, with_links};
use crate::{EngineError, Result, Session};

const MAX_CONFIDENCE: f64 = 0.97;
/// Refuse to analyse more than this much source audio in one command (decode bound).
const MAX_ANALYSED_SECONDS: f64 = 2.0 * 3600.0;

fn round2(x: f64) -> f64 {
    if x.is_finite() { (x * 100.0).round() / 100.0 } else { x }
}
fn finite_or_null(x: f64) -> Value {
    if x.is_finite() { json!(round2(x)) } else { Value::Null }
}

// --------------------------------------------------------------------------------- measuring

/// One audio clip measured from its source media (never a proxy, never clip gain/effects).
struct Measured {
    clip: ClipId,
    name: String,
    track_locked: bool,
    item: TrackItem,
    report: AudioReport,
}

/// Audio-track clips named by `clips`/`clip` or the selection, expanded over link groups.
fn audio_targets(s: &Session, p: &Value, cmd: &str) -> Result<Vec<(ClipId, bool, TrackItem)>> {
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let chosen = match target_clips_p(s, p, cmd)? {
        Some(ids) => ids,
        None => s.state.selection.clone(),
    };
    let expanded = with_links(s, &chosen);
    let mut out = Vec::new();
    for track in &seq.audio_tracks {
        for it in track.items.iter().filter(|i| expanded.contains(&i.id)) {
            out.push((it.id, track.locked, it.clone()));
        }
    }
    if out.is_empty() {
        return Err(bad(cmd, "select one or more audio clips"));
    }
    Ok(out)
}

/// Decode and measure one clip's source audio. Refusals name the clip and the reason.
pub(crate) fn measure_clip(s: &Session, cmd: &str, it: &TrackItem) -> Result<AudioReport> {
    let Some((root, media, _)) = s.project.resolve_media(it.item) else {
        let what = match s.project.item(it.item).map(|i| &i.kind) {
            Some(ItemKind::Sequence(_)) => "a nested sequence",
            Some(ItemKind::AdjustmentLayer { .. }) => "an adjustment layer",
            Some(ItemKind::Graphic { .. }) => "a graphic clip",
            _ => "not recorded media",
        };
        return Err(bad(cmd, format!("\"{}\" is {what}; audio analysis needs a media clip with audio", it.name)));
    };
    if media.offline {
        return Err(bad(cmd, format!("\"{}\" is offline; relink its media before audio analysis", it.name)));
    }
    if let Some(st) = s.media.offline_status(root)
        && st.reason != filmcraft_render::offline::OfflineReason::Unreadable
    {
        return Err(bad(cmd, format!("\"{}\" is offline ({}); relink its media before audio analysis", it.name, st.error)));
    }
    let source = s
        .media
        .own_source(&s.project, root, &*s.services)
        .or_else(|| s.media.full_res_source(&s.project, root, &*s.services))
        .ok_or_else(|| bad(cmd, format!("\"{}\": the original media can't be opened", it.name)))?;
    let stream =
        source.info().audio_streams.get(it.audio_stream).ok_or_else(|| bad(cmd, format!("\"{}\" has no audio stream {}", it.name, it.audio_stream)))?;
    if stream.sample_rate == 0 || stream.channels == 0 {
        return Err(bad(cmd, format!("\"{}\": its audio stream reports no samples", it.name)));
    }
    let rate = stream.sample_rate.min(48_000).max(1);
    let channels: Vec<usize> = if it.source_channels.is_empty() {
        (0..stream.channels.min(2) as usize).collect()
    } else {
        let mut v = Vec::new();
        for &ch in &it.source_channels {
            if u32::from(ch) >= stream.channels {
                return Err(bad(cmd, format!("\"{}\" plays source channel {ch} but its audio stream has {} channel(s)", it.name, stream.channels)));
            }
            if !v.contains(&(ch as usize)) {
                v.push(ch as usize);
            }
        }
        v
    };
    let speed = if it.speed.is_finite() && it.speed > 0.0 { it.speed } else { 1.0 };
    let source_out = it.source_in + Tick((it.duration.0 as f64 * speed).round() as i64);
    let sample_at = |t: Tick, ceil: bool| -> i64 {
        let num = t.0 as i128 * rate as i128;
        let den = TICKS_PER_SECOND as i128;
        let v = if ceil && num % den != 0 && num > 0 { num / den + 1 } else { num.div_euclid(den) };
        v.clamp(0, i64::MAX as i128) as i64
    };
    let (first, last) = (sample_at(it.source_in, false), sample_at(source_out, true));
    if last - first > (MAX_ANALYSED_SECONDS * rate as f64) as i64 {
        return Err(bad(cmd, format!("\"{}\" is too long to analyse in one command; split it or select a shorter range", it.name)));
    }
    let mut analyzer = Analyzer::new(rate as f64, channels.len());
    filmcraft_media::pending::take();
    let chunk = (rate as usize * 5).max(1);
    let mut pos = first;
    while pos < last {
        let want = ((last - pos) as usize).min(chunk);
        let buf =
            source.audio_stream(it.audio_stream, pos, want, rate).map_err(|e| bad(cmd, format!("\"{}\": can't decode audio at sample {pos}: {e}", it.name)))?;
        if filmcraft_media::pending::take() {
            return Err(bad(cmd, format!("\"{}\": its media is still loading; try again once it has loaded", it.name)));
        }
        if buf.sample_rate != rate {
            return Err(bad(cmd, format!("\"{}\": decoder returned {} Hz audio, expected {rate} Hz", it.name, buf.sample_rate)));
        }
        if buf.frames() < want {
            return Err(bad(cmd, format!("\"{}\": its media ends inside the clip (short audio read)", it.name)));
        }
        let slices: Vec<&[f32]> = channels
            .iter()
            .map(|&ch| buf.channels.get(ch).map(|c| &c[..]).ok_or_else(|| bad(cmd, format!("\"{}\": decoded audio has no channel {ch}", it.name))))
            .collect::<Result<_>>()?;
        analyzer.push(&slices);
        pos += want as i64;
    }
    Ok(analyzer.finish())
}

fn measure_all(s: &Session, p: &Value, cmd: &str) -> Result<Vec<Measured>> {
    let targets = audio_targets(s, p, cmd)?;
    let mut out = Vec::new();
    for (clip, locked, item) in targets {
        let report = measure_clip(s, cmd, &item)?;
        out.push(Measured { clip, name: item.name.clone(), track_locked: locked, item, report });
    }
    Ok(out)
}

fn report_json(m: &Measured) -> Value {
    let r = &m.report;
    json!({
        "clip": m.clip.0,
        "name": m.name,
        "type": m.item.essential.as_ref().map(|e| e.kind.label()),
        "durationSeconds": round2(r.duration_s),
        "channels": r.channels,
        "integratedLufs": finite_or_null(r.integrated_lufs),
        "loudnessRangeLu": round2(r.loudness_range_lu),
        "maxShortTermLufs": finite_or_null(r.max_short_term_lufs),
        "samplePeakDbfs": finite_or_null(r.sample_peak_dbfs),
        "truePeakDbtp": finite_or_null(r.true_peak_dbtp),
        "rmsDbfs": round2(r.rms_dbfs),
        "crestDb": round2(r.crest_db),
        "noiseFloorDbfs": round2(r.noise_floor_dbfs),
        "speechLevelDbfs": round2(r.speech_level_dbfs),
        "snrDb": round2(r.snr_db),
        "silenceRatio": round2(r.silence_ratio),
        "clippingSamples": r.clipping_samples,
        "dcOffset": (r.dc_offset * 10000.0).round() / 10000.0,
        "bandsDbfs": {
            "rumble": round2(r.rumble_dbfs),
            "body": round2(r.body_dbfs),
            "presence": round2(r.presence_dbfs),
            "sibilance": round2(r.sibilance_dbfs),
        },
        "warnings": warnings(r),
    })
}

/// Plain-language problems the measurements prove (never speculation).
fn warnings(r: &AudioReport) -> Vec<String> {
    let mut w = Vec::new();
    if !r.integrated_lufs.is_finite() {
        w.push("silent or unmeasurable loudness".into());
    }
    if r.clipping_samples > 0 {
        w.push(format!("{} clipped samples (full-scale); peaks cannot be un-clipped, only limited", r.clipping_samples));
    }
    if r.true_peak_dbtp > -1.0 {
        w.push(format!("true peak {:.1} dBTP is above the −1 dBTP delivery ceiling", r.true_peak_dbtp));
    }
    if r.snr_db < 25.0 && r.silence_ratio > 0.02 {
        w.push(format!("low estimated SNR ({:.0} dB): audible room/hiss between phrases", r.snr_db));
    }
    if r.rumble_excess_db() > -6.0 {
        w.push("strong low-frequency rumble relative to voice body".into());
    }
    if r.sibilance_excess_db() > 2.0 {
        w.push("sibilance band is hot relative to presence (harsh \"s\" sounds)".into());
    }
    if r.dc_offset.abs() > 0.01 {
        w.push(format!("DC offset {:.3} wastes headroom", r.dc_offset));
    }
    w
}

fn analyze(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "audio.analyze";
    let measured = measure_all(s, p, cmd)?;
    let mut lufs: Vec<f64> = measured.iter().map(|m| m.report.integrated_lufs).filter(|v| v.is_finite()).collect();
    lufs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = if lufs.is_empty() { f64::NAN } else { lufs[lufs.len() / 2] };
    let spread = if lufs.len() > 1 { lufs[lufs.len() - 1] - lufs[0] } else { 0.0 };
    Ok(json!({
        "clips": measured.iter().map(report_json).collect::<Vec<_>>(),
        "summary": {
            "clips": measured.len(),
            "medianIntegratedLufs": finite_or_null(median),
            "loudnessSpreadLu": round2(spread),
            "worstNoiseFloorDbfs": round2(measured.iter().map(|m| m.report.noise_floor_dbfs).fold(f64::NEG_INFINITY, f64::max)),
            "totalClippingSamples": measured.iter().map(|m| m.report.clipping_samples).sum::<u64>(),
        },
        "note": "Measured from source audio (clip gain/effects excluded). Noise floor/SNR are frame-percentile estimates; continuous sound with no pauses reads its quietest frames as the floor.",
    }))
}

// -------------------------------------------------------------------------------- voice chain

#[derive(Clone, Copy, PartialEq)]
enum Preset {
    Narration,
    Horror,
    Presenter,
}

impl Preset {
    fn parse(p: &Value, cmd: &str) -> Result<Preset> {
        match str_p(p, "preset").unwrap_or("narration") {
            "narration" => Ok(Preset::Narration),
            "horror" => Ok(Preset::Horror),
            "presenter" => Ok(Preset::Presenter),
            other => Err(bad(cmd, format!("unknown preset `{other}` (narration, horror, presenter)"))),
        }
    }
    fn label(self) -> &'static str {
        match self {
            Preset::Narration => "Narration Polish",
            Preset::Horror => "Horror Narration",
            Preset::Presenter => "Presenter",
        }
    }
    fn eq_preset(self) -> &'static str {
        match self {
            Preset::Narration => "Balanced Voice",
            Preset::Horror => "Warm Voice",
            Preset::Presenter => "Presence Lift",
        }
    }
    fn dynamics_base(self) -> f64 {
        match self {
            Preset::Narration => 4.5,
            Preset::Horror => 6.0,
            Preset::Presenter => 4.0,
        }
    }
}

/// The measured settings one clip's chain would write, with reasons.
struct ChainPlan {
    clip: ClipId,
    settings: Vec<Value>,
    confidence: f64,
    /// Essential settings to store (Dialogue), before reconciliation.
    essential: EssentialSound,
    /// Dynamics-rack parameters (gate / expander / limiter).
    rack: Vec<(&'static str, ParamValue)>,
}

fn slot_json(step: &str, setting: &str, value: Value, reason: String) -> Value {
    json!({"step": step, "setting": setting, "value": value, "reason": reason})
}

fn plan_chain(m: &Measured, preset: Preset, target_lufs: f64, ceiling_dbtp: f64) -> ChainPlan {
    let r = &m.report;
    let mut st = m.item.essential.clone().filter(|e| e.kind == AudioType::Dialogue).unwrap_or_else(|| EssentialSound::new(AudioType::Dialogue));
    st.preset = preset.label().into();
    let mut settings = Vec::new();
    let mut reasons_conf = 0.92f64;

    // High-pass (Reduce Rumble): always for narration, stronger when rumble is measured hot.
    let rumble_amount = (3.0 + (r.rumble_excess_db() + 20.0) / 6.0).clamp(3.0, 8.0);
    st.repair.rumble = Slot { on: true, amount: rumble_amount };
    settings.push(slot_json(
        "highPass",
        "repair.rumble",
        json!({"on": true, "amount": round2(rumble_amount), "cutoffHz": round2(es::rumble_cutoff(rumble_amount))}),
        format!("rumble band {:.1} dB vs voice body; high-pass at {:.0} Hz", r.rumble_excess_db(), es::rumble_cutoff(rumble_amount)),
    ));

    // Noise reduction only when the measured floor is audible under speech.
    if r.snr_db < 45.0 && r.silence_ratio > 0.02 {
        let amount = ((45.0 - r.snr_db) / 4.0).clamp(1.5, 7.0);
        st.repair.noise = Slot { on: true, amount };
        settings.push(slot_json(
            "noiseReduction",
            "repair.noise",
            json!({"on": true, "amount": round2(amount)}),
            format!("estimated SNR {:.0} dB (floor {:.1} dBFS); gentle reduction, identity preserved", r.snr_db, r.noise_floor_dbfs),
        ));
    } else {
        st.repair.noise.on = false;
        settings.push(slot_json(
            "noiseReduction",
            "repair.noise",
            json!({"on": false}),
            if r.silence_ratio <= 0.02 {
                "no pauses to measure a noise floor from; reduction left off rather than guessed".into()
            } else {
                format!("estimated SNR {:.0} dB is already clean; reduction left off", r.snr_db)
            },
        ));
        if r.silence_ratio <= 0.02 {
            reasons_conf -= 0.12;
        }
    }

    // De-esser from measured sibilance excess.
    let sib = r.sibilance_excess_db();
    if sib > -8.0 {
        let amount = (3.0 + sib * 0.5).clamp(1.5, 8.0);
        st.repair.deess = Slot { on: true, amount };
        settings.push(slot_json(
            "deEsser",
            "repair.deess",
            json!({"on": true, "amount": round2(amount)}),
            format!("sibilance band {sib:.1} dB vs presence; dynamic band reduction only on \"s\" sounds"),
        ));
    } else {
        st.repair.deess.on = false;
        settings.push(slot_json("deEsser", "repair.deess", json!({"on": false}), format!("sibilance band {sib:.1} dB vs presence; no de-essing needed")));
    }

    // Compressor (Clarity dynamics) from crest factor: spikier voice, more control.
    let dyn_amount = (preset.dynamics_base() + (r.crest_db - 14.0) / 4.0).clamp(2.0, 8.0);
    st.clarity.dynamics = Slot { on: true, amount: dyn_amount };
    settings.push(slot_json(
        "compressor",
        "clarity.dynamics",
        json!({"on": true, "amount": round2(dyn_amount)}),
        format!("crest factor {:.1} dB, loudness range {:.1} LU", r.crest_db, r.loudness_range_lu),
    ));

    // Presence EQ: preset curve, amount up when presence measures dull vs body.
    let dull = r.body_dbfs - r.presence_dbfs;
    let eq_amount = if dull > 12.0 { 6.5 } else { 5.0 };
    st.clarity.eq = Slot { on: true, amount: eq_amount };
    st.clarity.eq_preset = preset.eq_preset().into();
    settings.push(slot_json(
        "presenceEq",
        "clarity.eq",
        json!({"on": true, "amount": eq_amount, "preset": preset.eq_preset()}),
        format!("presence band {:.1} dB below voice body; {} curve", dull, preset.eq_preset()),
    ));

    // Gate/expander tuned from the measured floor; limiter at the delivery ceiling.
    let gate_threshold = (r.noise_floor_dbfs + 8.0).clamp(-70.0, -25.0);
    let rack = vec![
        ("gate_on", ParamValue::Bool(true)),
        ("gate_threshold", ParamValue::Float(gate_threshold)),
        ("gate_attack", ParamValue::Float(2.0)),
        ("gate_release", ParamValue::Float(if preset == Preset::Horror { 250.0 } else { 150.0 })),
        ("gate_hold", ParamValue::Float(80.0)),
        ("comp_on", ParamValue::Bool(false)),
        ("exp_on", ParamValue::Bool(true)),
        ("exp_threshold", ParamValue::Float((r.noise_floor_dbfs + 6.0).clamp(-75.0, -25.0))),
        ("exp_ratio", ParamValue::Float(2.0)),
        ("lim_on", ParamValue::Bool(true)),
        ("lim_threshold", ParamValue::Float(ceiling_dbtp)),
        ("lim_release", ParamValue::Float(60.0)),
        ("output", ParamValue::Float(0.0)),
    ];
    settings.push(slot_json(
        "gateExpander",
        "dynamics_rack.gate/expander",
        json!({"gateThresholdDb": round2(gate_threshold), "expanderRatio": 2.0}),
        format!("threshold 8 dB above measured noise floor {:.1} dBFS; pauses fall to room tone, speech untouched", r.noise_floor_dbfs),
    ));
    settings.push(slot_json(
        "limiter",
        "dynamics_rack.limiter",
        json!({"ceilingDbtp": ceiling_dbtp}),
        "true-peak ceiling for delivery; catches peaks the loudness gain raises".into(),
    ));

    // Loudness normalization to target; the limiter absorbs at most ~6 dB of peaks so
    // the gain is capped there instead of squashing the voice to hit the number.
    let measured = r.integrated_lufs;
    let gain = if measured.is_finite() {
        let want = target_lufs - measured;
        let peak_cap = ceiling_dbtp + 6.0 - r.true_peak_dbtp;
        want.min(peak_cap).clamp(-24.0, 24.0)
    } else {
        reasons_conf -= 0.3;
        0.0
    };
    st.loudness.enabled = true;
    st.loudness.measured_lufs = if measured.is_finite() { Some(measured) } else { None };
    st.loudness.target_lufs = Some(target_lufs);
    // The stored match gain is a delta against clip gain; keep any earlier match.
    let prior = m.item.essential.as_ref().map(|e| e.loudness_gain_db()).unwrap_or(0.0);
    st.loudness.gain_db = prior + gain;
    settings.push(slot_json(
        "loudness",
        "loudness.gainDb",
        json!({"measuredLufs": finite_or_null(measured), "targetLufs": target_lufs, "gainDb": round2(gain)}),
        if measured.is_finite() {
            format!("normalize {measured:.1} LUFS → {target_lufs:.1} LUFS (YouTube), peak-capped so the limiter works ≤6 dB")
        } else {
            "loudness unmeasurable (silent?); no gain applied".into()
        },
    ));

    if r.duration_s < 5.0 {
        reasons_conf -= 0.15;
    }
    if r.clipping_samples > 0 {
        reasons_conf -= 0.1;
    }
    ChainPlan { clip: m.clip, settings, confidence: reasons_conf.clamp(0.3, MAX_CONFIDENCE), essential: st, rack }
}

fn voice_chain(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "audio.voiceChain";
    let preset = Preset::parse(p, cmd)?;
    let target = f64_p(p, "targetLufs").unwrap_or(-14.0).clamp(-30.0, -6.0);
    let ceiling = f64_p(p, "ceilingDbtp").unwrap_or(-1.0).clamp(-6.0, 0.0);
    let dry_run = bool_p(p, "dryRun").unwrap_or(true);
    let measured = measure_all(s, p, cmd)?;
    let plans: Vec<ChainPlan> = measured.iter().map(|m| plan_chain(m, preset, target, ceiling)).collect();
    let report: Vec<Value> = measured
        .iter()
        .zip(&plans)
        .map(|(m, plan)| {
            json!({
                "clip": m.clip.0,
                "name": m.name,
                "analysis": report_json(m),
                "confidence": round2(plan.confidence),
                "settings": plan.settings,
            })
        })
        .collect();
    if dry_run {
        return Ok(json!({
            "dryRun": true,
            "preset": preset.label(),
            "targetLufs": target,
            "ceilingDbtp": ceiling,
            "clips": report,
            "note": "Preview only: nothing changed. Apply with dryRun:false; every setting lands as ordinary adjustable clip data (Essential Sound + Dynamics rack), one undo step.",
        }));
    }
    if let Some(m) = measured.iter().find(|m| m.track_locked) {
        return Err(bad(cmd, format!("\"{}\" is on a locked track; unlock it to apply the voice chain", m.name)));
    }
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let ph = s.playhead();
    s.edit(&format!("Voice Chain: {}", preset.label()), |pr, _| {
        let seq = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
        for plan in &plans {
            let Some((_, it)) = seq.find_item_mut(plan.clip) else { continue };
            let old = it.essential.clone();
            it.essential = Some(plan.essential.clone());
            let mt = it.source_time_at(ph.clamp(it.start, (it.end() - Tick(1)).max(it.start)));
            es::apply(it, old.as_ref(), mt);
            // Gate/expander/limiter: one Dynamics rack instance, updated in place on
            // re-apply (never stacked). Not an Essential effect, so Essential
            // reconciliation leaves it alone.
            let idx = match it.effects.iter().position(|e| e.effect == "dynamics_rack" && !e.essential) {
                Some(i) => i,
                None => {
                    let Some(def) = find_effect("dynamics_rack") else { continue };
                    it.effects.push(def.instance());
                    it.effects.len() - 1
                }
            };
            let rack = &mut it.effects[idx];
            rack.enabled = true;
            for (pid, v) in &plan.rack {
                if let Some(param) = rack.params.get_mut(*pid) {
                    param.value = v.clone();
                    param.keyframes.clear();
                }
            }
        }
        Ok(())
    })?;
    Ok(json!({
        "dryRun": false,
        "preset": preset.label(),
        "targetLufs": target,
        "ceilingDbtp": ceiling,
        "applied": plans.len(),
        "clips": report,
    }))
}

// ----------------------------------------------------------------------------------- ducking

/// Level envelope (dBFS, 10 ms hops) of summed trigger clips over `[a0, a1)` timeline samples.
fn trigger_envelope(triggers: &[&TrackItem], a0: i64, a1: i64, sr: u32, sources: &dyn SourceProvider) -> Vec<f32> {
    let hop = ((sr as f64 * 0.01).round() as usize).max(1);
    let hops = ((a1 - a0).max(0) as usize).div_ceil(hop);
    let mut power = vec![0.0f64; hops];
    let chunk = hop * 100;
    let mut pos = a0;
    while pos < a1 {
        let n = ((a1 - pos) as usize).min(chunk);
        let mut sum = [vec![0.0f32; n], vec![0.0f32; n]];
        for t in triggers {
            if let Some(b) = filmcraft_render::audio::clip_signal(t, pos, n, sr, sources) {
                for c in 0..2 {
                    for (d, x) in sum[c].iter_mut().zip(&b[c]) {
                        *d += x;
                    }
                }
            }
        }
        let base = ((pos - a0) as usize) / hop;
        for (k, i) in (0..n).step_by(hop).enumerate() {
            let e = (i + hop).min(n);
            let pw: f64 = (i..e).map(|j| 0.5 * ((sum[0][j] as f64).powi(2) + (sum[1][j] as f64).powi(2))).sum::<f64>() / (e - i) as f64;
            if let Some(p) = power.get_mut(base + k) {
                *p = pw;
            }
        }
        pos += n as i64;
    }
    power.iter().map(|pw| (10.0 * pw.max(1e-12).log10()).max(-120.0) as f32).collect()
}

fn duck(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "audio.duckUnderNarration";
    let amount = f64_p(p, "amountDb").unwrap_or(-12.0).clamp(-40.0, 0.0);
    let fade = f64_p(p, "fadeSeconds").unwrap_or(0.6).clamp(0.05, 5.0);
    let sensitivity = f64_p(p, "sensitivity").unwrap_or(6.0).clamp(0.0, 10.0);
    let against = str_p(p, "against").unwrap_or("dialogue");
    if !matches!(against, "dialogue" | "untyped" | "any") {
        return Err(bad(cmd, format!("unknown `against` `{against}` (dialogue, untyped, any)")));
    }
    let dry_run = bool_p(p, "dryRun").unwrap_or(true);
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let sr = seq.settings.sample_rate.max(1);
    let targets = audio_targets(s, p, cmd)?;
    let all: Vec<&TrackItem> = seq.audio_tracks.iter().flat_map(|t| t.items.iter()).collect();
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let mut plans: Vec<(ClipId, Vec<(Tick, f64)>, f64)> = Vec::new();
    let mut report = Vec::new();
    for (clip, locked, it) in &targets {
        if it.essential.as_ref().is_some_and(|e| e.kind == AudioType::Dialogue) {
            return Err(bad(cmd, format!("\"{}\" is Dialogue; ducking applies to SFX/Ambience/Music under narration, not to the narration itself", it.name)));
        }
        if !dry_run && *locked {
            return Err(bad(cmd, format!("\"{}\" is on a locked track; unlock it to write ducking keyframes", it.name)));
        }
        let triggers: Vec<&TrackItem> = all
            .iter()
            .copied()
            .filter(|o| o.id != *clip && o.enabled && o.range().overlaps(&it.range()))
            .filter(|o| match (against, o.essential.as_ref()) {
                ("dialogue", Some(e)) => e.kind == AudioType::Dialogue && !e.mute,
                ("untyped", None) => true,
                ("any", Some(e)) => e.kind == AudioType::Dialogue && !e.mute,
                ("any", None) => true,
                _ => false,
            })
            .collect();
        if triggers.is_empty() {
            return Err(bad(
                cmd,
                format!("no narration clips overlap \"{}\"; tag narration as Dialogue (essentialSound.setType) or pass against:\"untyped\"", it.name),
            ));
        }
        let (a0, a1) = (it.start.to_units_floor(sr as i64), it.end().to_units_floor(sr as i64));
        let env = trigger_envelope(&triggers, a0, a1, sr, &provider);
        let thr = filmcraft_audio_dsp::ducking::sensitivity_threshold_db(sensitivity as f32);
        let regions = filmcraft_audio_dsp::ducking::activity(&env, 0.01, thr, 0.1, 0.25);
        let start_s = a0 as f64 / sr as f64;
        let end_s = a1 as f64 / sr as f64;
        let abs: Vec<(f64, f64)> = regions.iter().map(|(x, y)| (start_s + x, start_s + y)).collect();
        let lvl = it.effect("volume").and_then(|e| e.param("level"));
        let base = match lvl {
            Some(par) if par.is_animated() => par.keyframes.iter().filter_map(|k| k.value.as_f64()).fold(f64::NEG_INFINITY, f64::max),
            Some(par) => par.value.as_f64().unwrap_or(0.0),
            None => 0.0,
        };
        let kfs = filmcraft_audio_dsp::ducking::duck_keyframes(&abs, start_s, end_s, base, amount, fade);
        let ticks: Vec<(Tick, f64)> = kfs.iter().map(|(t, v)| (Tick::from_seconds_f64(*t).clamp(it.start, it.end()), *v)).collect();
        report.push(json!({
            "clip": clip.0,
            "name": it.name,
            "type": it.essential.as_ref().map(|e| e.kind.label()),
            "triggers": triggers.iter().map(|t| t.id.0).collect::<Vec<_>>(),
            "regions": abs.iter().map(|(a, b)| json!([round2(*a), round2(*b)])).collect::<Vec<_>>(),
            "amountDb": amount,
            "fadeSeconds": fade,
            "keyframes": ticks.iter().map(|(t, v)| json!({"seconds": round2(t.seconds()), "levelDb": round2(*v)})).collect::<Vec<_>>(),
        }));
        plans.push((*clip, ticks, base));
    }
    if dry_run {
        return Ok(
            json!({"dryRun": true, "clips": report, "note": "Preview only: volume keyframes shown, nothing written. Apply with dryRun:false (one undo step); keyframes stay editable."}),
        );
    }
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    s.edit("Duck Under Narration", |pr, _| {
        let seq = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
        for (clip, ticks, base) in &plans {
            let Some((_, it)) = seq.find_item_mut(*clip) else { continue };
            let at: Vec<(Tick, f64)> = ticks.iter().map(|(t, v)| (it.source_time_at(*t), *v)).collect();
            let Some(par) = it.effect_mut("volume").and_then(|e| e.param_mut("level")) else { continue };
            par.keyframes.clear();
            par.value = ParamValue::Float(*base);
            for (mt, v) in at {
                par.put_keyframe(mt, ParamValue::Float(v));
            }
        }
        Ok(())
    })?;
    Ok(json!({"dryRun": false, "applied": plans.len(), "clips": report}))
}

// -------------------------------------------------------------------------------- consistency

fn match_consistency(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "audio.matchConsistency";
    let target = f64_p(p, "targetLufs").unwrap_or(-14.0).clamp(-30.0, -6.0);
    let ceiling = f64_p(p, "ceilingDbtp").unwrap_or(-1.0).clamp(-6.0, 0.0);
    let dry_run = bool_p(p, "dryRun").unwrap_or(true);
    let measured = measure_all(s, p, cmd)?;
    // Tone reference: median presence-vs-body balance across the set.
    let mut balances: Vec<f64> = measured.iter().map(|m| m.report.presence_dbfs - m.report.body_dbfs).collect();
    balances.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median_balance = if balances.is_empty() { 0.0 } else { balances[balances.len() / 2] };
    let mut plans: Vec<(ClipId, f64)> = Vec::new();
    let mut report = Vec::new();
    for m in &measured {
        let r = &m.report;
        // Effective loudness today ≈ source + clip gain (clip effects excluded, stated).
        let effective = r.integrated_lufs + m.item.gain_db;
        let offset = if effective.is_finite() {
            let want = target - effective;
            let peak_cap = ceiling - (r.true_peak_dbtp + m.item.gain_db);
            want.min(peak_cap).clamp(-24.0, 24.0)
        } else {
            0.0
        };
        let balance = r.presence_dbfs - r.body_dbfs;
        let mut flags = Vec::new();
        if (balance - median_balance).abs() > 6.0 {
            flags.push(format!("tone outlier: presence/body balance {balance:.1} dB vs set median {median_balance:.1} dB (reported, not auto-EQ'd)"));
        }
        if r.rumble_excess_db() > -6.0 {
            flags.push("rumble-heavy compared with the set".into());
        }
        if !effective.is_finite() {
            flags.push("loudness unmeasurable; gain left alone".into());
        }
        report.push(json!({
            "clip": m.clip.0,
            "name": m.name,
            "measuredLufs": finite_or_null(r.integrated_lufs),
            "effectiveLufs": finite_or_null(effective),
            "targetLufs": target,
            "gainOffsetDb": round2(offset),
            "presenceBodyBalanceDb": round2(balance),
            "flags": flags,
        }));
        plans.push((m.clip, offset));
    }
    if dry_run {
        return Ok(
            json!({"dryRun": true, "targetLufs": target, "clips": report, "note": "Preview only. Effective loudness = source + clip gain (clip effects excluded). Tone outliers are flagged, never auto-EQ'd."}),
        );
    }
    if let Some(m) = measured.iter().find(|m| m.track_locked) {
        return Err(bad(cmd, format!("\"{}\" is on a locked track; unlock it to match loudness", m.name)));
    }
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let ph = s.playhead();
    s.edit("Match Loudness Consistency", |pr, _| {
        let seq = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
        for (clip, offset) in &plans {
            if offset.abs() < 0.01 {
                continue;
            }
            let Some((_, it)) = seq.find_item_mut(*clip) else { continue };
            if it.essential.is_some() {
                // Through the Essential loudness delta so clip gain stays reconciled.
                let old = it.essential.clone();
                if let Some(st) = it.essential.as_mut() {
                    st.loudness.enabled = true;
                    st.loudness.target_lufs = Some(target);
                    st.loudness.gain_db += offset;
                }
                let mt = it.source_time_at(ph.clamp(it.start, (it.end() - Tick(1)).max(it.start)));
                es::apply(it, old.as_ref(), mt);
            } else {
                it.gain_db = (it.gain_db + offset).clamp(-96.0, 96.0);
            }
        }
        Ok(())
    })?;
    Ok(json!({"dryRun": false, "targetLufs": target, "applied": plans.len(), "clips": report}))
}

// ------------------------------------------------------------------------------------ registry

type Run = fn(&mut Session, &Value) -> Result<Value>;

fn spec(id: &'static str, label: &'static str, params: &'static str, run: Run, journal: bool) -> CommandSpec {
    CommandSpec { id, label, menu: &[], shortcut: None, params, enabled: has_seq, run, journal, named: crate::commands::NamedKeys::NONE }
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        spec("audio.analyze", "Analyze Audio", r#"{"clips":[id]?}"#, analyze, false),
        spec(
            "audio.voiceChain",
            "Voice Chain (Audio Intelligence)",
            r#"{"clips":[id]?,"preset":"narration|horror|presenter"?,"targetLufs":-14?,"ceilingDbtp":-1?,"dryRun":true?}"#,
            voice_chain,
            true,
        ),
        spec(
            "audio.duckUnderNarration",
            "Duck Under Narration",
            r#"{"clips":[id]?,"amountDb":-12?,"fadeSeconds":0.6?,"sensitivity":6?,"against":"dialogue|untyped|any"?,"dryRun":true?}"#,
            duck,
            true,
        ),
        spec(
            "audio.matchConsistency",
            "Match Loudness Consistency",
            r#"{"clips":[id]?,"targetLufs":-14?,"ceilingDbtp":-1?,"dryRun":true?}"#,
            match_consistency,
            true,
        ),
    ]
}

#[cfg(test)]
#[path = "audio_intel/tests.rs"]
mod tests;
