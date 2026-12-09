use std::sync::Arc;

use serde_json::json;

use super::*;
use crate::Session;

const SR: u32 = 48_000;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
    }
}

/// Speech-like bursts (0.4 s voiced harmonics / 0.4 s room noise) — a narrator with pauses.
fn narration(secs: f64, amp: f32, noise_amp: f32) -> Vec<f32> {
    let mut rng = Rng(0x1234_5678);
    let n = (secs * SR as f64) as usize;
    let mut phase = 0.0f64;
    (0..n)
        .map(|i| {
            let t = i as f64 / SR as f64;
            if (t % 0.8) < 0.4 {
                let f0 = 130.0;
                phase += f0 / SR as f64;
                let mut v = 0.0;
                let mut k = 1;
                while k as f64 * f0 < 6000.0 {
                    v += (2.0 * std::f64::consts::PI * phase * k as f64).sin() / k as f64;
                    k += 1;
                }
                (v * 0.35) as f32 * amp + noise_amp * rng.next()
            } else {
                noise_amp * rng.next()
            }
        })
        .collect()
}

fn tone(secs: f64, f: f64, amp: f32) -> Vec<f32> {
    (0..(secs * SR as f64) as usize).map(|i| (amp as f64 * (2.0 * std::f64::consts::PI * f * i as f64 / SR as f64).sin()) as f32).collect()
}

/// One sequence, each signal on its own audio track at `start` seconds.
fn session_with(tracks: &[(Vec<f32>, f64)]) -> (Session, Vec<ClipId>) {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name": "ai", "audio": tracks.len().max(2), "video": 1})).unwrap();
    let mut clips = Vec::new();
    for (k, (x, start)) in tracks.iter().enumerate() {
        let inter: Vec<f32> = x.iter().flat_map(|v| [*v, *v]).collect();
        let bytes: Arc<[u8]> = crate::previews::write_wav_f32(&inter, SR).into();
        let item = crate::commands::import_bytes(&mut s, &format!("/sig{k}.wav"), bytes, None).unwrap();
        let r = s.execute("timeline.place", json!({"item": item.0, "audioTrack": format!("A{}", k + 1), "seconds": start})).unwrap();
        clips.push(ClipId(r["clips"][0].as_u64().unwrap()));
    }
    s.execute("edit.deselectAll", json!({})).unwrap();
    (s, clips)
}

fn item(s: &Session, c: ClipId) -> TrackItem {
    s.active_sequence().unwrap().find_item(c).unwrap().1.clone()
}

#[test]
fn commands_registered() {
    for id in ["audio.analyze", "audio.voiceChain", "audio.duckUnderNarration", "audio.matchConsistency"] {
        let c = crate::commands::find(id).unwrap_or_else(|| panic!("{id} missing"));
        assert!(!c.label.is_empty() && !c.params.is_empty());
    }
}

#[test]
fn analyze_reports_measured_numbers() {
    let (mut s, c) = session_with(&[(narration(8.0, 0.5, 0.004), 0.0)]);
    let r = s.execute("audio.analyze", json!({"clips": [c[0].0]})).unwrap();
    let clip = &r["clips"][0];
    assert!(clip["integratedLufs"].as_f64().unwrap() < -10.0, "{clip}");
    assert!(clip["noiseFloorDbfs"].as_f64().unwrap() < -35.0, "{clip}");
    assert!(clip["snrDb"].as_f64().unwrap() > 15.0, "{clip}");
    assert!(clip["silenceRatio"].as_f64().unwrap() > 0.2, "{clip}");
    assert_eq!(r["summary"]["clips"], json!(1));
    // Read-only: no essential type was assigned.
    assert!(item(&s, c[0]).essential.is_none());
}

#[test]
fn voice_chain_preview_then_apply_one_undo() {
    let (mut s, c) = session_with(&[(narration(10.0, 0.35, 0.01), 0.0)]);
    let c = c[0];
    let preview = s.execute("audio.voiceChain", json!({"clips": [c.0], "preset": "horror"})).unwrap();
    assert_eq!(preview["dryRun"], json!(true));
    assert_eq!(preview["preset"], json!("Horror Narration"));
    let plan = &preview["clips"][0];
    assert!(plan["confidence"].as_f64().unwrap() <= 0.97);
    let steps: Vec<&str> = plan["settings"].as_array().unwrap().iter().map(|x| x["step"].as_str().unwrap()).collect();
    for want in ["highPass", "noiseReduction", "deEsser", "compressor", "presenceEq", "gateExpander", "limiter", "loudness"] {
        assert!(steps.contains(&want), "missing {want} in {steps:?}");
    }
    assert!(plan["settings"].as_array().unwrap().iter().all(|x| !x["reason"].as_str().unwrap().is_empty()));
    // Preview changed nothing.
    assert!(item(&s, c).essential.is_none());
    assert!(item(&s, c).effect("dynamics_rack").is_none());

    let applied = s.execute("audio.voiceChain", json!({"clips": [c.0], "preset": "horror", "dryRun": false})).unwrap();
    assert_eq!(applied["applied"], json!(1));
    let it = item(&s, c);
    let st = it.essential.as_ref().expect("typed Dialogue by the chain");
    assert_eq!(st.kind, AudioType::Dialogue);
    assert!(st.repair.rumble.on && st.clarity.dynamics.on && st.clarity.eq.on);
    assert_eq!(st.clarity.eq_preset, "Warm Voice");
    assert!(st.loudness.enabled && st.loudness.target_lufs == Some(-14.0));
    let rack = it.effect("dynamics_rack").expect("gate/limiter rack inserted");
    assert_eq!(rack.param("lim_threshold").unwrap().value.as_f64(), Some(-1.0));
    assert_eq!(rack.param("gate_on").unwrap().value, ParamValue::Bool(true));
    // Essential effects reconciled as ordinary clip effects.
    assert!(it.effects.iter().any(|e| e.essential && e.effect == "highpass"));

    // Re-apply updates in place: still exactly one rack.
    s.execute("audio.voiceChain", json!({"clips": [c.0], "preset": "presenter", "dryRun": false})).unwrap();
    assert_eq!(item(&s, c).effects.iter().filter(|e| e.effect == "dynamics_rack").count(), 1);

    // Two applies = two undo steps back to the untouched clip.
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    let it = item(&s, c);
    assert!(it.essential.is_none(), "undo restored untyped clip");
    assert!(it.effect("dynamics_rack").is_none());
}

#[test]
fn voice_chain_refuses_bad_preset_and_no_audio() {
    let (mut s, c) = session_with(&[(tone(2.0, 440.0, 0.2), 0.0)]);
    assert!(s.execute("audio.voiceChain", json!({"clips": [c[0].0], "preset": "metal"})).is_err());
    assert!(s.execute("audio.analyze", json!({"clips": [999_999]})).is_err());
}

#[test]
fn duck_under_narration_preview_apply_undo() {
    // A1 narration bursts, A2 steady ambience tone underneath.
    let (mut s, c) = session_with(&[(narration(8.0, 0.5, 0.002), 0.0), (tone(8.0, 220.0, 0.1), 0.0)]);
    let (narr, amb) = (c[0], c[1]);
    s.execute("essentialSound.setType", json!({"clips": [narr.0], "type": "dialogue"})).unwrap();
    s.execute("essentialSound.setType", json!({"clips": [amb.0], "type": "ambience"})).unwrap();

    let preview = s.execute("audio.duckUnderNarration", json!({"clips": [amb.0], "amountDb": -14})).unwrap();
    assert_eq!(preview["dryRun"], json!(true));
    let regions = preview["clips"][0]["regions"].as_array().unwrap();
    assert!(!regions.is_empty(), "narration regions detected: {preview}");
    assert!(!item(&s, amb).effect("volume").unwrap().param("level").unwrap().is_animated(), "preview wrote nothing");

    s.execute("audio.duckUnderNarration", json!({"clips": [amb.0], "amountDb": -14, "dryRun": false})).unwrap();
    let lvl = item(&s, amb).effect("volume").unwrap().param("level").unwrap().clone();
    assert!(lvl.is_animated());
    let min = lvl.keyframes.iter().filter_map(|k| k.value.as_f64()).fold(f64::INFINITY, f64::min);
    assert!(min <= -13.0, "ducked to {min} dB");
    s.execute("edit.undo", json!({})).unwrap();
    assert!(!item(&s, amb).effect("volume").unwrap().param("level").unwrap().is_animated());

    // The narration itself cannot be ducked; untyped triggers need the explicit mode.
    assert!(s.execute("audio.duckUnderNarration", json!({"clips": [narr.0]})).is_err());
}

#[test]
fn match_consistency_offsets_and_flags() {
    // Same narration at two very different levels.
    let (mut s, c) = session_with(&[(narration(8.0, 0.6, 0.002), 0.0), (narration(8.0, 0.08, 0.002), 0.0)]);
    let preview = s.execute("audio.matchConsistency", json!({"clips": [c[0].0, c[1].0], "targetLufs": -14})).unwrap();
    assert_eq!(preview["dryRun"], json!(true));
    let quiet = &preview["clips"][1];
    assert!(quiet["gainOffsetDb"].as_f64().unwrap() > 3.0, "quiet clip needs gain: {quiet}");
    let gain_before = item(&s, c[1]).gain_db;
    s.execute("audio.matchConsistency", json!({"clips": [c[0].0, c[1].0], "targetLufs": -14, "dryRun": false})).unwrap();
    assert!(item(&s, c[1]).gain_db > gain_before + 3.0);
    s.execute("edit.undo", json!({})).unwrap();
    assert!((item(&s, c[1]).gain_db - gain_before).abs() < 1e-9);
}
