//! Parallax + track link on generated movies (no real footage): coverage math sampled
//! against real keyframe interpolation, commands end to end (preview → apply → one undo),
//! refusals, smoothing/decimation, lost-track flagging.

use std::path::Path;
use std::sync::Arc;

use filmcraft_geom::Vec2;
use filmcraft_media::DemoScene;
use filmcraft_project::graphic::new_text_layer;
use filmcraft_project::mask::{Mask, MaskPath};
use filmcraft_project::{ClipId, ItemId, ItemKind, Keyframe, Label, Param, ParamValue, Track, TrackId, TrackKind};
use filmcraft_time::{TICKS_PER_SECOND, Tick};
use serde_json::json;

use super::*;
use crate::Session;
use crate::media_test_util::{make_movie, session_with, tmp_dir};

fn target(src_w: u32, src_h: u32, scale_pct: f64, has_alpha: bool) -> Target {
    Target {
        clip: ClipId(1),
        track: TrackId(1),
        name: "layer".into(),
        item: ItemId(1),
        kind: MediaKind::Still,
        src_w,
        src_h,
        start: Tick::ZERO,
        duration: Tick(6 * TICKS_PER_SECOND),
        source_in: Tick::ZERO,
        speed: 1.0,
        scale_to_frame: false,
        anchor: (src_w as f64 / 2.0, src_h as f64 / 2.0),
        position: (960.0, 540.0),
        scale_pct,
        had_auto_reframe: false,
        has_alpha,
    }
}

/// Sample a layer proposal's interpolated Position/Scale across the window and assert the
/// picture covers the frame at every instant (edges never show).
fn assert_always_covers(t: &Target, seq_w: u32, seq_h: u32, pr: &LayerProposal) {
    let scale = keyed(pr.scale_keys.iter().map(|(t, v)| (*t, ParamValue::Float(*v))).collect());
    let pos = keyed(pr.pos_keys.iter().map(|(t, v)| (*t, ParamValue::Vec2(Vec2::new(v.0, v.1)))).collect());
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
            pr.name,
            t.src_w,
            t.src_h,
            seq_w,
            seq_h
        );
    }
}

#[test]
fn depth_rates_are_monotonic_and_foreground_moves_most() {
    for n in 2..=4 {
        let rates: Vec<f64> = (0..n).map(|r| depth_rate(r, n)).collect();
        assert!(rates.windows(2).all(|w| w[1] > w[0]), "rates rise back→front: {rates:?}");
        assert!((rates[n - 1] - 1.0).abs() < 1e-9, "foreground rate is 1");
        assert!(rates[0] < 0.5, "background moves less than half the foreground");
    }
    // Travel scales with depth: foreground travels more than background at same strength.
    let t = target(1920, 1080, 100.0, false);
    let back = plan_layer(&t, 1920, 1080, 0, 3, Direction::PanRight, 50.0, 4.0, (0.0, 6.0));
    let front = plan_layer(&t, 1920, 1080, 2, 3, Direction::PanRight, 50.0, 4.0, (0.0, 6.0));
    assert!(front.travel > back.travel * 2.0, "fg {} vs bg {}", front.travel, back.travel);
    // Pan right: the picture moves left, foreground furthest.
    assert!(front.pos_keys[1].1.0 < front.pos_keys[0].1.0);
    assert!(front.pos_keys[0].1.0 - front.pos_keys[1].1.0 > back.pos_keys[0].1.0 - back.pos_keys[1].1.0);
}

#[test]
fn opaque_layers_always_cover_the_frame_at_full_strength() {
    for (src_w, src_h) in [(1920, 1080), (1080, 1920), (1000, 1000), (640, 360)] {
        for (seq_w, seq_h) in [(1920, 1080), (1080, 1920)] {
            for direction in [Direction::PanRight, Direction::PanLeft, Direction::PanUp, Direction::PanDown] {
                let mut t = target(src_w, src_h, 100.0, false);
                t.position = (seq_w as f64 / 2.0, seq_h as f64 / 2.0);
                for rank in 0..3 {
                    let pr = plan_layer(&t, seq_w, seq_h, rank, 3, direction, 100.0, 10.0, (0.0, 6.0));
                    assert_always_covers(&t, seq_w, seq_h, &pr);
                }
            }
        }
    }
}

#[test]
fn alpha_cutout_is_not_force_scaled() {
    let t = target(800, 600, 100.0, true);
    let pr = plan_layer(&t, 1920, 1080, 2, 3, Direction::PanRight, 80.0, 0.0, (0.0, 6.0));
    assert_eq!(pr.scale_keys.len(), 1, "no zoom, static scale");
    assert!((pr.scale_keys[0].1 - 100.0).abs() < 0.01, "cutout keeps its scale: {:?}", pr.scale_keys);
    assert!(pr.warnings.iter().any(|w| w.contains("transparency")), "{:?}", pr.warnings);
    assert!(pr.travel > 0.0, "cutout still travels");
}

/// A session with `n` 320×180 still layers stacked on V1..Vn, all 0–6 s. The front layer
/// optionally carries alpha. Returns (session, clips back→front).
fn layered_session(dir: &Path, n: usize, front_alpha: bool) -> (Session, Vec<ClipId>) {
    let mut paths = Vec::new();
    for i in 0..n {
        let path = dir.join(format!("layer{i}.mov"));
        make_movie(&path, DemoScene::OceanSunset, 320, 180, 96);
        paths.push(path);
    }
    let refs: Vec<&Path> = paths.iter().map(|p| p.as_path()).collect();
    let (mut s, items, seq) = session_with(&refs);
    {
        let mut p = (*s.project).clone();
        for (i, it) in items.iter().enumerate() {
            if let Some(ItemKind::Media(m)) = p.item_mut(*it).map(|x| &mut x.kind) {
                m.info.kind = MediaKind::Still;
                if front_alpha && i == n - 1 {
                    if let Some(v) = &mut m.info.video {
                        v.has_alpha = true;
                    }
                }
            }
        }
        let q = p.sequence_mut(seq).unwrap();
        let mut clips = std::mem::take(&mut q.video_tracks[0].items);
        for (i, clip) in clips.iter_mut().enumerate() {
            clip.start = Tick::ZERO;
            clip.duration = Tick::from_seconds_f64(6.0);
            clip.name = format!("layer{i}");
            if i > 0 {
                let tid = TrackId(10_000 + i as u64);
                q.video_tracks.push(Track::new(tid, TrackKind::Video, format!("Video {}", i + 1)));
            }
        }
        q.video_tracks[0].items.push(clips.remove(0));
        for (i, clip) in clips.into_iter().enumerate() {
            q.video_tracks[i + 1].items.push(clip);
        }
        s.project = Arc::new(p);
    }
    let clips: Vec<ClipId> = s.active_sequence().unwrap().video_tracks.iter().filter_map(|t| t.items.first().map(|i| i.id)).collect();
    s.execute("timeline.select", json!({"clips": clips.iter().map(|c| c.0).collect::<Vec<_>>()})).unwrap();
    (s, clips)
}

fn motion(s: &Session, clip: ClipId) -> filmcraft_project::EffectInstance {
    s.active_sequence().unwrap().find_item(clip).unwrap().1.effect("motion").unwrap().clone()
}

#[test]
fn parallax_preview_apply_one_undo_and_refusals() {
    let dir = tmp_dir("parallax-basic");
    let (mut s, clips) = layered_session(&dir, 3, true);
    assert!(s.is_enabled("clip.parallax"));
    let n_undo = s.history.undo.len();
    let r = s.execute("clip.parallax", json!({"dryRun": true, "direction": "panRight", "strength": 60.0})).unwrap();
    assert_eq!(r["applied"], json!(false), "{r}");
    let layers = r["layers"].as_array().unwrap();
    assert_eq!(layers.len(), 3, "{r}");
    let travels: Vec<f64> = layers.iter().map(|l| l["travelPx"].as_f64().unwrap()).collect();
    assert!(travels[2] > travels[1] && travels[1] > travels[0], "foreground travels most: {travels:?}");
    assert_eq!(layers[2]["hasAlpha"], json!(true), "{r}");
    assert!(r["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("transparency")), "{r}");
    let conf = r["confidence"].as_f64().unwrap();
    assert!(conf > 0.0 && conf <= 0.95, "confidence never 100%: {conf}");
    assert_eq!(s.history.undo.len(), n_undo, "dryRun adds no undo step");
    assert!(!motion(&s, clips[2]).param("position").unwrap().is_animated(), "dryRun writes nothing");
    // Apply: keyframes on every layer, exactly one undo step, undo restores.
    let r = s.execute("clip.parallax", json!({"direction": "panRight", "strength": 60.0})).unwrap();
    assert_eq!(r["applied"], json!(true), "{r}");
    assert_eq!(s.history.undo.len(), n_undo + 1, "one undo step");
    assert_eq!(s.history.undo.last().unwrap().0, "Parallax Layers");
    for c in &clips {
        assert!(motion(&s, *c).param("position").unwrap().is_animated(), "layer {c:?} has position keys");
    }
    // Foreground position travel exceeds background's in the written keyframes too.
    let travel_of = |c: ClipId| {
        let p = motion(&s, c).param("position").unwrap().clone();
        let a = p.keyframes.first().unwrap().value.as_vec2().unwrap();
        let b = p.keyframes.last().unwrap().value.as_vec2().unwrap();
        (b.x - a.x).abs()
    };
    assert!(travel_of(clips[2]) > travel_of(clips[0]) * 2.0);
    s.active_sequence().unwrap().check().unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert!(!motion(&s, clips[2]).param("position").unwrap().is_animated(), "undo restores");
    // Refusals: one layer, bad params.
    s.execute("timeline.select", json!({"clips": [clips[0].0]})).unwrap();
    let e = s.execute("clip.parallax", json!({})).unwrap_err().to_string();
    assert!(e.contains("2 to 4"), "{e}");
    assert!(s.execute("clip.parallax", json!({"direction": "spin"})).is_err());
    assert!(s.execute("clip.parallax", json!({"strength": 140.0})).is_err());
}

#[test]
fn parallax_refuses_non_overlapping_layers() {
    let dir = tmp_dir("parallax-overlap");
    let (mut s, clips) = layered_session(&dir, 2, false);
    // Push the front layer past the back layer's end: no shared window.
    {
        let mut p = (*s.project).clone();
        let seq = s.state.active_sequence.unwrap();
        let q = p.sequence_mut(seq).unwrap();
        q.video_tracks[1].items[0].start = Tick::from_seconds_f64(10.0);
        s.project = Arc::new(p);
    }
    s.execute("timeline.select", json!({"clips": clips.iter().map(|c| c.0).collect::<Vec<_>>()})).unwrap();
    let e = s.execute("clip.parallax", json!({})).unwrap_err().to_string();
    assert!(e.contains("overlap"), "{e}");
}

#[test]
fn centroid_smoothing_and_decimation() {
    let rect = MaskPath::rect(10.0, 20.0, 110.0, 80.0);
    let (cx, cy) = path_centroid(&rect).unwrap();
    assert!((cx - 60.0).abs() < 0.5 && (cy - 50.0).abs() < 0.5, "rect centroid ({cx},{cy})");
    // A jittery straight path: smoothing must reduce mean step, endpoints stay put-ish.
    let raw: Vec<(f64, f64, f64)> = (0..41).map(|i| (i as f64 * 0.1, i as f64 * 5.0, 100.0 + if i % 2 == 0 { 6.0 } else { -6.0 })).collect();
    let smoothed = smooth_path(&raw, 70.0);
    assert!(mean_step(&smoothed) < mean_step(&raw) * 0.8, "smoothing cuts jitter: {} vs {}", mean_step(&smoothed), mean_step(&raw));
    assert_eq!(smooth_path(&raw, 0.0), raw, "smoothing 0 is the raw path");
    // Decimation caps keyframes and keeps first/last.
    let many: Vec<(f64, f64, f64)> = (0..2000).map(|i| (i as f64 * 0.04, i as f64, (i % 7) as f64)).collect();
    let kept = decimate(&many, MAX_LINK_KEYS);
    assert!(kept.len() <= MAX_LINK_KEYS, "capped: {}", kept.len());
    assert_eq!(kept.first().unwrap().0, many.first().unwrap().0);
    assert_eq!(kept.last().unwrap().0, many.last().unwrap().0);
    // Interpolation between samples.
    let pts = vec![(0.0, 0.0, 0.0), (2.0, 100.0, 50.0)];
    assert_eq!(point_at(&pts, 1.0), (50.0, 25.0));
    assert_eq!(point_at(&pts, -5.0), (0.0, 0.0));
    assert_eq!(point_at(&pts, 9.0), (100.0, 50.0));
}

/// One 320×180 clip (0–6 s) whose opacity mask is tracked: rect centre moves
/// (80,90) → (240,90) over media 0–5 s, with a lost gap between 2 s and 4 s.
fn tracked_session(dir: &Path) -> (Session, ClipId) {
    let path = dir.join("presenter.mov");
    make_movie(&path, DemoScene::OceanSunset, 320, 180, 96);
    let (mut s, _items, seq) = session_with(&[&path]);
    let clip = s.active_sequence().unwrap().video_tracks[0].items[0].id;
    {
        let mut p = (*s.project).clone();
        let q = p.sequence_mut(seq).unwrap();
        let it = &mut q.video_tracks[0].items[0];
        it.duration = Tick::from_seconds_f64(6.0);
        let opacity = it.effect_mut("opacity").unwrap();
        let mut mask = Mask::new("Subject", MaskPath::rect(50.0, 60.0, 110.0, 120.0));
        let mut keys = Vec::new();
        for i in 0..=10 {
            let t = i as f64 * 0.5;
            if t > 2.0 && t < 4.0 {
                continue; // lost track
            }
            let cx = 80.0 + 32.0 * t;
            let mut k = Keyframe::new(Tick::from_seconds_f64(t), ParamValue::Path(MaskPath::rect(cx - 30.0, 60.0, cx + 30.0, 120.0)));
            k.interp = Interpolation::Linear;
            keys.push(k);
        }
        mask.path = Param { value: keys[0].value.clone(), keyframes: keys };
        opacity.masks.push(mask);
        s.project = Arc::new(p);
    }
    s.execute("timeline.select", json!({"clips": [clip.0]})).unwrap();
    (s, clip)
}

#[test]
fn track_link_creates_callout_with_lost_segment_flagged() {
    let dir = tmp_dir("tracklink-create");
    let (mut s, clip) = tracked_session(&dir);
    let n_undo = s.history.undo.len();
    let r = s.execute("graphics.trackLink", json!({"dryRun": true, "label": "المقدم"})).unwrap();
    assert_eq!(r["mode"], json!("create"), "{r}");
    assert_eq!(r["applied"], json!(false), "{r}");
    assert_eq!(r["lostSegments"].as_array().unwrap().len(), 1, "gap flagged: {r}");
    assert!(r["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("track lost")), "{r}");
    let conf = r["confidence"].as_f64().unwrap();
    assert!(conf < 0.9 && conf > 0.0, "lost segment lowers confidence: {conf}");
    assert_eq!(s.history.undo.len(), n_undo, "dryRun adds no undo step");
    // Apply: a graphic callout clip appears above, one undo step, layers follow the path.
    let r = s.execute("graphics.trackLink", json!({"label": "المقدم", "offsetX": 60.0, "offsetY": -50.0})).unwrap();
    assert_eq!(r["applied"], json!(true), "{r}");
    assert_eq!(s.history.undo.len(), n_undo + 1, "one undo step");
    let callout = ClipId(r["calloutClip"].as_u64().unwrap());
    assert_ne!(callout, clip);
    let q = s.active_sequence().unwrap();
    let (_, it) = q.find_item(callout).unwrap();
    let layers: Vec<_> = it.graphic_layers().collect();
    assert_eq!(layers.len(), 3, "leader line + pin + label");
    let label = layers.iter().find(|l| match l.param("text").map(|p| &p.value) {
        Some(ParamValue::Text(t)) => t == "المقدم",
        _ => false,
    });
    assert!(label.is_some(), "Arabic label layer present");
    for l in &layers {
        let pos = l.param("position").unwrap();
        assert!(pos.is_animated(), "every layer follows the track");
        let a = pos.keyframes.first().unwrap().value.as_vec2().unwrap();
        let b = pos.keyframes.last().unwrap().value.as_vec2().unwrap();
        assert!(b.x > a.x + 100.0, "callout travels with the subject: {a:?} → {b:?}");
    }
    s.active_sequence().unwrap().check().unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.active_sequence().unwrap().find_item(callout).is_none(), "undo removes the callout");
}

#[test]
fn track_link_moves_existing_callout_and_refuses_animated_layers() {
    let dir = tmp_dir("tracklink-existing");
    let (mut s, clip) = tracked_session(&dir);
    // A hand-placed graphic callout with one static text layer.
    let callout = {
        let mut p = (*s.project).clone();
        let seq = s.state.active_sequence.unwrap();
        let rate = p.sequence(seq).unwrap().settings.frame_rate;
        let src = p.add_item("Graphic", Label::Rose, ItemKind::Graphic { width: 320, height: 180, rate }, None);
        let mut ti =
            p.make_track_item(src, TrackKind::Video, Tick::ZERO, filmcraft_time::TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(6.0)), rate).unwrap();
        ti.name = "My callout".into();
        ti.effects.push(new_text_layer("هنا", Vec2::new(100.0, 40.0), 28.0));
        let id = ti.id;
        let q = p.sequence_mut(seq).unwrap();
        q.video_tracks.push(Track::new(TrackId(20_000), TrackKind::Video, "Video 2".to_string()));
        q.video_tracks[1].items.push(ti);
        s.project = Arc::new(p);
        id
    };
    let n_undo = s.history.undo.len();
    let r = s.execute("graphics.trackLink", json!({"sourceClip": clip.0, "calloutClip": callout.0, "smoothing": 30.0})).unwrap();
    assert_eq!(r["mode"], json!("existing"), "{r}");
    assert_eq!(s.history.undo.len(), n_undo + 1, "one undo step");
    let q = s.active_sequence().unwrap();
    let layer = q.find_item(callout).unwrap().1.graphic_layers().next().unwrap().clone();
    let pos = layer.param("position").unwrap();
    assert!(pos.is_animated());
    let a = pos.keyframes.first().unwrap().value.as_vec2().unwrap();
    let b = pos.keyframes.last().unwrap().value.as_vec2().unwrap();
    assert!((a.x - 100.0).abs() < 1.0 && (a.y - 40.0).abs() < 1.0, "starts where the user placed it: {a:?}");
    assert!(b.x > a.x + 100.0, "then follows the subject: {a:?} → {b:?}");
    // Second link refuses: layer positions are now animated (the user's to edit).
    let e = s.execute("graphics.trackLink", json!({"sourceClip": clip.0, "calloutClip": callout.0})).unwrap_err().to_string();
    assert!(e.contains("already has animated"), "{e}");
    s.execute("edit.undo", json!({})).unwrap();
    let layer = s.active_sequence().unwrap().find_item(callout).unwrap().1.graphic_layers().next().unwrap().clone();
    assert!(!layer.param("position").unwrap().is_animated(), "undo restores static layer");
}

#[test]
fn track_link_refuses_without_tracked_mask() {
    let dir = tmp_dir("tracklink-none");
    let path = dir.join("plain.mov");
    make_movie(&path, DemoScene::OceanSunset, 320, 180, 96);
    let (mut s, _items, _seq) = session_with(&[&path]);
    let clip = s.active_sequence().unwrap().video_tracks[0].items[0].id;
    s.execute("timeline.select", json!({"clips": [clip.0]})).unwrap();
    let e = s.execute("graphics.trackLink", json!({"dryRun": true})).unwrap_err().to_string();
    assert!(e.contains("no tracked mask"), "{e}");
    assert!(e.contains("Smart Reframe"), "honest about face-track status: {e}");
}
