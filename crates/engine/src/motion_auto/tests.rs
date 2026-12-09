//! Camera Drift + Punch-In on a generated movie (no real footage): the overscan property is
//! checked against the real keyframe interpolation, and the commands end to end through the
//! session (preview → apply → one undo).

use std::path::Path;
use std::sync::Arc;

use filmcraft_media::DemoScene;
use filmcraft_project::{ClipId, ItemId, ItemKind, ParamValue, Transcript, Word};
use filmcraft_time::{TICKS_PER_SECOND, Tick};
use serde_json::json;

use super::*;
use crate::Session;
use crate::media_test_util::{make_movie, session_with, tmp_dir};

fn target(src_w: u32, src_h: u32, scale_pct: f64, scale_to_frame: bool) -> Target {
    Target {
        clip: ClipId(1),
        track: TrackId(1),
        name: "scene".into(),
        item: ItemId(1),
        kind: MediaKind::Still,
        src_w,
        src_h,
        start: Tick::ZERO,
        duration: Tick(6 * TICKS_PER_SECOND),
        source_in: Tick::ZERO,
        speed: 1.0,
        scale_to_frame,
        anchor: (src_w as f64 / 2.0, src_h as f64 / 2.0),
        position: (960.0, 540.0),
        scale_pct,
        had_auto_reframe: false,
        has_alpha: false,
    }
}

/// Sample the proposal's real interpolated Position/Scale across the clip and assert the
/// picture covers the frame at every instant (edges never show).
fn assert_always_covers(t: &Target, seq_w: u32, seq_h: u32, pr: &DriftProposal) {
    let scale = keyed(pr.scale_keys.iter().map(|(t, v)| (*t, ParamValue::Float(*v))).collect());
    let pos = keyed(pr.pos_keys.iter().map(|(t, v)| (*t, ParamValue::Vec2(filmcraft_geom::Vec2::new(v.0, v.1)))).collect());
    for i in 0..=60 {
        let mt = Tick((t.duration.0 as f64 * i as f64 / 60.0) as i64);
        let eff = t.eff(seq_w, seq_h, scale.f64_at(mt));
        let p = pos.value_at(mt).as_vec2().unwrap();
        let left = p.x - t.anchor.0 * eff;
        let right = p.x + (t.src_w as f64 - t.anchor.0) * eff;
        let top = p.y - t.anchor.1 * eff;
        let bottom = p.y + (t.src_h as f64 - t.anchor.1) * eff;
        assert!(
            left <= 0.01 && right >= seq_w as f64 - 0.01 && top <= 0.01 && bottom >= seq_h as f64 - 0.01,
            "{:?} {}x{} in {}x{} at {i}/60: edges ({left:.1},{top:.1})-({right:.1},{bottom:.1}) expose the frame",
            pr.preset,
            t.src_w,
            t.src_h,
            seq_w,
            seq_h
        );
    }
}

#[test]
fn overscan_never_reveals_edges_for_any_aspect_or_preset() {
    // Landscape, portrait, square and ultrawide stills in landscape and vertical frames,
    // letterboxed (scale below fill) and already zoomed, with and without Scale to Frame.
    for (src_w, src_h) in [(1920, 1080), (1080, 1920), (1000, 1000), (2560, 1080), (800, 600), (640, 360)] {
        for (seq_w, seq_h) in [(1920, 1080), (1080, 1920)] {
            for (scale, stf) in [(100.0, false), (100.0, true), (55.0, false), (160.0, false)] {
                let mut t = target(src_w, src_h, scale, stf);
                t.position = (seq_w as f64 / 2.0, seq_h as f64 / 2.0);
                for preset in DriftPreset::AUTO_CYCLE {
                    let pr = plan_drift(&t, seq_w, seq_h, preset, 8.0, 100.0);
                    assert_always_covers(&t, seq_w, seq_h, &pr);
                    assert!(pr.confidence > 0.0 && pr.confidence <= 0.95, "confidence never 100%");
                }
            }
        }
    }
}

#[test]
fn drift_presets_move_the_right_way() {
    let t = target(1920, 1080, 100.0, false);
    let zoom_in = plan_drift(&t, 1920, 1080, DriftPreset::ZoomIn, 10.0, 60.0);
    assert!(zoom_in.scale_keys[1].1 > zoom_in.scale_keys[0].1, "zoom in grows");
    let zoom_out = plan_drift(&t, 1920, 1080, DriftPreset::ZoomOut, 10.0, 60.0);
    assert!(zoom_out.scale_keys[1].1 < zoom_out.scale_keys[0].1, "zoom out shrinks");
    assert!((zoom_out.scale_keys[1].1 - 100.0).abs() < 0.01, "zoom out lands on the fill scale");
    // Pan right reveals the right side: the picture moves left.
    let pan = plan_drift(&t, 1920, 1080, DriftPreset::PanRight, 12.0, 80.0);
    assert!(pan.pos_keys[1].1.0 < pan.pos_keys[0].1.0, "pan right moves picture left: {:?}", pan.pos_keys);
    assert_eq!(pan.scale_keys.len(), 1, "pan holds a static overscan scale");
    let pan_up = plan_drift(&t, 1920, 1080, DriftPreset::PanUp, 12.0, 80.0);
    assert!(pan_up.pos_keys[1].1.1 > pan_up.pos_keys[0].1.1, "pan up moves picture down");
    // A letterboxed still is raised to fill, with a warning, never silently cropped.
    let small = target(640, 360, 100.0, false);
    let pr = plan_drift(&small, 1920, 1080, DriftPreset::ZoomIn, 8.0, 60.0);
    assert!((pr.scale_keys[0].1 - 300.0).abs() < 0.01, "fill scale for 640x360 in 1920x1080: {:?}", pr.scale_keys);
    assert!(pr.warnings.iter().any(|w| w.contains("fill scale")), "{:?}", pr.warnings);
}

#[test]
fn emphasis_signals_cover_arabic_and_uncertain_words_are_skipped_by_score() {
    assert!(emphasis("٤٥", false).is_some(), "Arabic-Indic digits");
    assert!(emphasis("45,000", false).is_some(), "Western digits");
    assert!(emphasis("ليه؟", false).is_some(), "Arabic question");
    assert!(emphasis("مش", false).is_some(), "Egyptian negation");
    assert!(emphasis("أبداً", false).is_some(), "negation with tanwin");
    assert!(emphasis("«الكنز»", false).is_some(), "quoted");
    assert!(emphasis("STOP", false).is_some(), "shouted");
    assert!(emphasis("كلام", false).is_none(), "plain word");
    assert!(emphasis("كلام", true).is_some(), "user-marked moment");
    let (marked, _) = emphasis("كلام", true).unwrap();
    let (number, _) = emphasis("٤٥", false).unwrap();
    assert!(marked > number, "the user's own mark outranks heuristics");
}

/// A session with `n` 320×180 clips (4 s of media each, stretched to `dur_s` on the
/// timeline) in a 320×180 sequence; optionally stills. Returns (session, clips, items).
fn session(dir: &Path, n: usize, still: bool, dur_s: f64) -> (Session, Vec<ClipId>, Vec<ItemId>) {
    let mut paths = Vec::new();
    for i in 0..n {
        let path = dir.join(format!("scene{i}.mov"));
        make_movie(&path, DemoScene::OceanSunset, 320, 180, 96);
        paths.push(path);
    }
    let refs: Vec<&Path> = paths.iter().map(|p| p.as_path()).collect();
    let (mut s, items, seq) = session_with(&refs);
    {
        let mut p = (*s.project).clone();
        if still {
            for it in &items {
                if let Some(ItemKind::Media(m)) = p.item_mut(*it).map(|i| &mut i.kind) {
                    m.info.kind = MediaKind::Still;
                }
            }
        }
        let q = p.sequence_mut(seq).unwrap();
        let mut at = Tick::ZERO;
        for it in q.video_tracks[0].items.iter_mut().chain(q.audio_tracks[0].items.iter_mut()) {
            it.duration = Tick::from_seconds_f64(dur_s);
        }
        for it in q.video_tracks[0].items.iter_mut() {
            it.start = at;
            at += it.duration;
        }
        let mut at = Tick::ZERO;
        for it in q.audio_tracks[0].items.iter_mut() {
            it.start = at;
            at += it.duration;
        }
        s.project = Arc::new(p);
    }
    let clips: Vec<ClipId> = s.active_sequence().unwrap().video_tracks[0].items.iter().map(|i| i.id).collect();
    s.execute("timeline.select", json!({"clips": clips.iter().map(|c| c.0).collect::<Vec<_>>()})).unwrap();
    (s, clips, items)
}

fn motion(s: &Session, clip: ClipId) -> filmcraft_project::EffectInstance {
    s.active_sequence().unwrap().find_item(clip).unwrap().1.effect("motion").unwrap().clone()
}

#[test]
fn drift_preview_apply_one_undo_and_auto_vary() {
    let dir = tmp_dir("drift-basic");
    let (mut s, clips, _items) = session(&dir, 3, true, 6.0);
    assert!(s.is_enabled("clip.cameraDrift"));
    let n_undo = s.history.undo.len();
    let r = s.execute("clip.cameraDrift", json!({"dryRun": true})).unwrap();
    assert_eq!(r["applied"], json!(false), "{r}");
    let presets: Vec<&str> = r["clips"].as_array().unwrap().iter().map(|c| c["preset"].as_str().unwrap()).collect();
    assert_eq!(presets.len(), 3, "{r}");
    assert!(presets.windows(2).all(|w| w[0] != w[1]), "auto-vary never repeats consecutively: {presets:?}");
    for c in r["clips"].as_array().unwrap() {
        let conf = c["confidence"].as_f64().unwrap();
        assert!(conf > 0.0 && conf <= 0.95, "{c}");
    }
    assert_eq!(s.history.undo.len(), n_undo, "dryRun adds no undo step");
    assert!(!motion(&s, clips[0]).param("scale").unwrap().is_animated(), "dryRun writes nothing");
    // Apply: keyframes written, exactly one undo step, undo restores.
    let r = s.execute("clip.cameraDrift", json!({})).unwrap();
    assert_eq!(r["applied"], json!(true), "{r}");
    assert_eq!(s.history.undo.len(), n_undo + 1, "one undo step");
    assert_eq!(s.history.undo.last().unwrap().0, "Camera Drift");
    assert!(motion(&s, clips[0]).param("scale").unwrap().is_animated(), "zoom-in clip has scale keys");
    assert!(motion(&s, clips[1]).param("position").unwrap().is_animated(), "pan clip has position keys");
    s.active_sequence().unwrap().check().unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert!(!motion(&s, clips[0]).param("scale").unwrap().is_animated(), "undo restores");
    // Bad params refused.
    assert!(s.execute("clip.cameraDrift", json!({"preset": "spin"})).is_err());
    assert!(s.execute("clip.cameraDrift", json!({"zoomPercent": 99.0})).is_err());
    assert!(s.execute("clip.cameraDrift", json!({"clips": [999_999]})).is_err());
}

#[test]
fn drift_refuses_animated_motion_and_locked_track() {
    let dir = tmp_dir("drift-refuse");
    let (mut s, clips, _items) = session(&dir, 1, true, 6.0);
    // The user's own animated scale is never overwritten.
    {
        let mut p = (*s.project).clone();
        let seq = s.state.active_sequence.unwrap();
        let q = p.sequence_mut(seq).unwrap();
        let it = &mut q.video_tracks[0].items[0];
        let m = it.effect_mut("motion").unwrap();
        let scale = m.param_mut("scale").unwrap();
        *scale = keyed(vec![(Tick::ZERO, ParamValue::Float(100.0)), (Tick::from_seconds_f64(6.0), ParamValue::Float(130.0))]);
        s.project = Arc::new(p);
    }
    let e = s.execute("clip.cameraDrift", json!({})).unwrap_err().to_string();
    assert!(e.contains("already has animated Motion"), "{e}");
    assert_eq!(motion(&s, clips[0]).param("scale").unwrap().keyframes.len(), 2, "user keyframes untouched");
    // Locked track refuses too.
    let (mut s, _clips, _items) = session(&dir, 1, true, 6.0);
    {
        let mut p = (*s.project).clone();
        let seq = s.state.active_sequence.unwrap();
        p.sequence_mut(seq).unwrap().video_tracks[0].locked = true;
        s.project = Arc::new(p);
    }
    let e = s.execute("clip.cameraDrift", json!({})).unwrap_err().to_string();
    assert!(e.contains("locked"), "{e}");
}

fn set_transcript(s: &mut Session, item: ItemId, words: &[(&str, f64, f64, f32)]) {
    let mut t = Transcript { language: "ar".into(), ..Default::default() };
    for (text, a, b, conf) in words {
        let mut w = Word::new(*text, Tick::from_seconds_f64(*a), Tick::from_seconds_f64(*b));
        w.confidence = *conf;
        t.words.push(w);
    }
    t.normalize();
    s.execute("transcript.set", json!({"item": item.0, "transcript": serde_json::to_value(&t).unwrap()})).unwrap();
}

#[test]
fn punch_in_proposals_caps_confirm_and_baseline_return() {
    let dir = tmp_dir("punch-basic");
    let (mut s, clips, items) = session(&dir, 1, false, 40.0);
    // Emphasis at 3s (number), 5s (question, inside min gap of the stronger number),
    // 15s (negation), 25s (uncertain number: never proposed), 35s (Arabic-Indic number).
    set_transcript(
        &mut s,
        items[0],
        &[
            ("دفع", 2.4, 2.9, 0.95),
            ("٤٥", 3.0, 3.5, 0.95),
            ("ألف", 3.6, 4.0, 0.95),
            ("ليه؟", 5.0, 5.5, 0.95),
            ("مش", 15.0, 15.4, 0.95),
            ("هيحصل", 15.5, 16.0, 0.95),
            ("٩٩", 25.0, 25.5, 0.42),
            ("سنة", 35.0, 35.5, 0.95),
            ("١٩٥٠", 36.0, 36.6, 0.95),
        ],
    );
    assert!(s.is_enabled("clip.punchIn"));
    // Applying without a preview/confirm is refused.
    assert!(s.execute("clip.punchIn", json!({})).is_err());
    let r = s.execute("clip.punchIn", json!({"dryRun": true})).unwrap();
    let props = r["proposals"].as_array().unwrap();
    let times: Vec<f64> = props.iter().map(|p| p["time"].as_f64().unwrap()).collect();
    assert_eq!(times.len(), 3, "gap + uncertain filtering: {r}");
    assert!((times[0] - 3.0).abs() < 0.01 && (times[1] - 15.0).abs() < 0.01 && (times[2] - 36.0).abs() < 0.01, "{times:?}");
    for p in props {
        let conf = p["confidence"].as_f64().unwrap();
        assert!(conf > 0.0 && conf <= 0.95, "{p}");
        let keys = p["scaleKeys"].as_array().unwrap();
        assert_eq!(keys.len(), 4, "rise/hold/return: {p}");
        assert_eq!(keys[0]["scale"], keys[3]["scale"], "returns to baseline: {p}");
        assert!(keys[1]["scale"].as_f64().unwrap() > keys[0]["scale"].as_f64().unwrap(), "peak above baseline: {p}");
    }
    assert!(!motion(&s, clips[0]).param("scale").unwrap().is_animated(), "dryRun writes nothing");
    // Unknown confirm refuses everything.
    assert!(s.execute("clip.punchIn", json!({"confirm": [{"clip": clips[0].0, "time": 9.0}]})).is_err());
    assert!(!motion(&s, clips[0]).param("scale").unwrap().is_animated(), "refused confirm writes nothing");
    // Confirm two of three: only those keyframes land, one undo step.
    let n_undo = s.history.undo.len();
    let r = s.execute("clip.punchIn", json!({"confirm": [{"clip": clips[0].0, "time": 3.0}, {"clip": clips[0].0, "time": 36.0}]})).unwrap();
    assert_eq!(r["applied"], json!(true), "{r}");
    assert_eq!(r["accepted"], json!(2), "{r}");
    assert_eq!(s.history.undo.len(), n_undo + 1, "one undo step");
    let scale = motion(&s, clips[0]).param("scale").unwrap().clone();
    assert_eq!(scale.keyframes.len(), 8, "two punches × 4 keys");
    let vals: Vec<f64> = scale.keyframes.iter().map(|k| k.value.as_f64().unwrap()).collect();
    assert_eq!(vals.first(), vals.last(), "baseline at both ends: {vals:?}");
    assert!(vals.iter().all(|v| *v >= vals[0] - 0.001), "never below baseline: {vals:?}");
    s.active_sequence().unwrap().check().unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert!(!motion(&s, clips[0]).param("scale").unwrap().is_animated(), "undo restores");
}

#[test]
fn punch_in_per_minute_cap_and_upper_third_shift() {
    let dir = tmp_dir("punch-cap");
    let (mut s, clips, items) = session(&dir, 1, false, 90.0);
    // A number every 10 s: min gap 8 passes all, but max 2/minute caps the density.
    let words: Vec<(String, f64, f64, f32)> = (0..8).map(|i| (format!("{}", 10 + i), 5.0 + i as f64 * 10.0, 5.5 + i as f64 * 10.0, 0.95)).collect();
    let refs: Vec<(&str, f64, f64, f32)> = words.iter().map(|(t, a, b, c)| (t.as_str(), *a, *b, *c)).collect();
    set_transcript(&mut s, items[0], &refs);
    let r = s.execute("clip.punchIn", json!({"dryRun": true, "maxPerMinute": 2})).unwrap();
    let times: Vec<f64> = r["proposals"].as_array().unwrap().iter().map(|p| p["time"].as_f64().unwrap()).collect();
    for w in times.windows(3) {
        assert!(w[2] - w[0] >= 60.0, "at most 2 punches in any minute: {times:?}");
    }
    assert!(times.len() >= 3, "cap thins, does not empty: {times:?}");
    // Upper-third anchor shifts Position down at the peak and back.
    let first = times[0];
    let r = s.execute("clip.punchIn", json!({"anchor": "upperThird", "confirm": [{"clip": clips[0].0, "time": first}]})).unwrap();
    assert_eq!(r["applied"], json!(true), "{r}");
    let pos = motion(&s, clips[0]).param("position").unwrap().clone();
    assert!(pos.is_animated(), "upper-third writes position keys");
    let ys: Vec<f64> = pos.keyframes.iter().map(|k| k.value.as_vec2().unwrap().y).collect();
    assert!(ys[1] > ys[0], "picture shifts down so the face stays high: {ys:?}");
    assert_eq!(ys.first(), ys.last(), "position returns to baseline: {ys:?}");
}

#[test]
fn punch_in_without_transcript_refuses_clearly() {
    let dir = tmp_dir("punch-notx");
    let (mut s, _clips, _items) = session(&dir, 1, false, 10.0);
    let e = s.execute("clip.punchIn", json!({"dryRun": true})).unwrap_err().to_string();
    assert!(e.contains("transcript"), "{e}");
}
