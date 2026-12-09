//! Smart Reframe on a generated movie with a fake detector injected through the session seam
//! (no real model, no face footage): the fake returns synthetic moving boxes keyed by sample
//! index, so the expected crop movement is computed from the fixture, not from YuNet.

use std::path::Path;
use std::sync::Arc;

use filmcraft_media::DemoScene;
use filmcraft_project::{ClipId, ParamValue};
use filmcraft_vision::{FaceBox, FaceDetector, VisionError};
use serde_json::json;

use crate::Session;
use crate::media_test_util::{make_movie, session_with, tmp_dir};

/// 320×180, 96 frames at 24 fps = 4 s; analysis samples 4/s → 16 samples, frame = source size.
const W: u32 = 320;
const H: u32 = 180;

fn face(x: f32, y: f32, w: f32, h: f32) -> FaceBox {
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    FaceBox {
        x,
        y,
        w,
        h,
        landmarks: [(cx - w * 0.18, cy - h * 0.1), (cx + w * 0.18, cy - h * 0.1), (cx, cy), (cx - w * 0.15, cy + h * 0.25), (cx + w * 0.15, cy + h * 0.25)],
        confidence: 0.92,
    }
}

/// One large face walking left→right (x 30→210 over 16 samples) plus, optionally, one small
/// static face at the lower left. Deterministic in sample order.
struct FakeDetector {
    call: usize,
    second_face: bool,
    slow_ms: u64,
}

impl FaceDetector for FakeDetector {
    fn detect(&mut self, _rgb: &[u8], width: u32, height: u32) -> Result<Vec<FaceBox>, VisionError> {
        if self.slow_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(self.slow_ms));
        }
        assert_eq!((width, height), (W, H), "analysis frame is the source size here");
        let k = self.call.min(15) as f32;
        self.call += 1;
        let mut faces = vec![face(30.0 + k * 12.0, 45.0, 64.0, 64.0)];
        if self.second_face {
            faces.push(face(12.0, 118.0, 40.0, 40.0));
        }
        Ok(faces)
    }
}

fn install_fake(s: &mut Session, second_face: bool, slow_ms: u64) {
    s.face_detector = Some(Arc::new(move || Ok(Box::new(FakeDetector { call: 0, second_face, slow_ms }) as Box<dyn FaceDetector + Send>)));
}

fn session(dir: &Path) -> (Session, ClipId) {
    let path = dir.join("presenter.mov");
    make_movie(&path, DemoScene::OceanSunset, W, H, 96);
    let (mut s, _, _) = session_with(&[&path]);
    let clip = s.active_sequence().unwrap().video_tracks[0].items[0].id;
    s.execute("timeline.select", json!({"clips": [clip.0]})).unwrap();
    (s, clip)
}

fn motion(s: &Session, clip: ClipId) -> filmcraft_project::EffectInstance {
    s.active_sequence().unwrap().find_item(clip).unwrap().1.effect("motion").unwrap().clone()
}

#[test]
fn dry_run_proposes_and_wait_applies_motion_keyframes_with_one_undo() {
    let dir = tmp_dir("reframe-basic");
    let (mut s, clip) = session(&dir);
    install_fake(&mut s, false, 0);
    assert!(s.is_enabled("clip.smartReframe"));
    let n_undo = s.history.undo.len();
    // Preview first: tracks, keyframes, confidence, warnings; nothing changes.
    let r = s.execute("clip.smartReframe", json!({"dryRun": true, "wait": true})).unwrap();
    assert_eq!(r["dryRun"], json!(true), "{r}");
    assert_eq!(r["applied"], json!(false), "{r}");
    assert_eq!(r["aspect"], json!("9:16"), "{r}");
    let c = &r["clips"][0];
    assert_eq!(c["tracks"].as_array().unwrap().len(), 1, "{r}");
    assert!(c["tracks"][0]["screenTime"].as_f64().unwrap() > 0.8, "{r}");
    assert_eq!(c["subjectTracks"].as_array().unwrap().len(), 1, "{r}");
    let keys = c["keyframes"].as_array().unwrap();
    assert!(keys.len() >= 2, "moving face needs several keyframes: {r}");
    // The crop follows the face rightwards: first crop centre left of the last.
    let cx = |k: &serde_json::Value| k["crop"]["x"].as_f64().unwrap() + k["crop"]["w"].as_f64().unwrap() / 2.0;
    assert!(cx(keys.last().unwrap()) > cx(&keys[0]) + 40.0, "{r}");
    // 9:16 crop of a 320×180 frame is 101.25×180; fitted inside the 320×180 sequence → scale 100%.
    assert!((c["scale"].as_f64().unwrap() - 100.0).abs() < 1.0, "{r}");
    for seg in c["segments"].as_array().unwrap() {
        let conf = seg["confidence"].as_f64().unwrap();
        assert!(conf > 0.0 && conf <= 0.99, "confidence never 100%: {seg}");
    }
    assert_eq!(s.history.undo.len(), n_undo, "dryRun adds no undo step");
    assert!(!motion(&s, clip).param("position").unwrap().is_animated(), "dryRun writes no keyframes");
    // Apply: static scale + position keyframes, exactly one undo step.
    let r = s.execute("clip.smartReframe", json!({"wait": true})).unwrap();
    assert_eq!(r["applied"], json!(true), "{r}");
    assert_eq!(s.history.undo.len(), n_undo + 1, "one undo step");
    assert_eq!(s.history.undo.last().unwrap().0, "Smart Reframe");
    let m = motion(&s, clip);
    let pos = m.param("position").unwrap();
    assert!(pos.is_animated() && pos.keyframes.len() >= 2, "{pos:?}");
    assert!(!m.param("scale").unwrap().is_animated(), "crop size is constant: static scale");
    // Position moves opposite the crop centre (anchor fixed): face walks right, position x falls.
    let xs: Vec<f64> = pos.keyframes.iter().map(|k| k.value.as_vec2().unwrap().x).collect();
    assert!(xs.last().unwrap() < &xs[0], "position keys {xs:?}");
    s.active_sequence().unwrap().check().unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert!(!motion(&s, clip).param("position").unwrap().is_animated(), "undo restores the clip");
}

#[test]
fn subject_selection_group_and_explicit_track() {
    let dir = tmp_dir("reframe-subject");
    let (mut s, _clip) = session(&dir);
    install_fake(&mut s, true, 0);
    let r = s.execute("clip.smartReframe", json!({"dryRun": true, "wait": true})).unwrap();
    let tracks = r["clips"][0]["tracks"].as_array().unwrap().clone();
    assert_eq!(tracks.len(), 2, "two faces, two tracks: {r}");
    // Auto picks the large moving presenter, not the small static face.
    let auto = r["clips"][0]["subjectTracks"][0].as_u64().unwrap();
    let large = tracks.iter().max_by(|a, b| a["meanArea"].as_f64().unwrap().total_cmp(&b["meanArea"].as_f64().unwrap())).unwrap();
    assert_eq!(auto, large["id"].as_u64().unwrap(), "{r}");
    // Group framing follows both.
    let r = s.execute("clip.smartReframe", json!({"dryRun": true, "wait": true, "subject": "group"})).unwrap();
    assert_eq!(r["clips"][0]["subjectTracks"].as_array().unwrap().len(), 2, "{r}");
    // Explicit track: the small static face keeps the crop near the left edge.
    let small = tracks.iter().min_by(|a, b| a["meanArea"].as_f64().unwrap().total_cmp(&b["meanArea"].as_f64().unwrap())).unwrap();
    let r = s.execute("clip.smartReframe", json!({"dryRun": true, "wait": true, "subject": small["id"], "aspect": "1:1"})).unwrap();
    assert_eq!(r["clips"][0]["subjectTracks"], json!([small["id"]]), "{r}");
    let keys = r["clips"][0]["keyframes"].as_array().unwrap();
    assert!(!keys.is_empty(), "{r}");
    let cx = keys[0]["crop"]["x"].as_f64().unwrap() + keys[0]["crop"]["w"].as_f64().unwrap() / 2.0;
    assert!(cx < 110.0, "crop centred on the small left face, centre {cx}: {r}");
    // Bad params are refused and change nothing.
    assert!(s.execute("clip.smartReframe", json!({"dryRun": true})).is_err(), "dryRun needs wait");
    assert!(s.execute("clip.smartReframe", json!({"wait": true, "aspect": "21:9"})).is_err());
    assert!(s.execute("clip.smartReframe", json!({"wait": true, "subject": "nobody"})).is_err());
    assert!(s.execute("clip.smartReframe", json!({"wait": true, "keepOutBottom": 2.0})).is_err());
    assert!(s.execute("clip.smartReframe", json!({"clips": [999_999], "wait": true})).is_err(), "unknown clip id");
}

#[test]
fn keep_out_warning_surfaces_when_band_cannot_be_satisfied() {
    let dir = tmp_dir("reframe-keepout");
    let (mut s, _clip) = session(&dir);
    // Face low in frame; 9:16 crop is full height, so a 50% bottom keep-out cannot be cleared.
    s.face_detector = Some(Arc::new(|| {
        struct Low;
        impl FaceDetector for Low {
            fn detect(&mut self, _rgb: &[u8], _w: u32, _h: u32) -> Result<Vec<FaceBox>, VisionError> {
                Ok(vec![face(130.0, 118.0, 56.0, 56.0)])
            }
        }
        Ok(Box::new(Low) as Box<dyn FaceDetector + Send>)
    }));
    let r = s.execute("clip.smartReframe", json!({"dryRun": true, "wait": true, "keepOutBottom": 0.5})).unwrap();
    let warnings = r["warnings"].as_array().unwrap();
    assert!(warnings.iter().any(|w| w.as_str().unwrap_or_default().contains("keep-out")), "unsatisfiable keep-out must be reported, not silently covered: {r}");
}

#[test]
fn background_job_cancel_changes_nothing_and_stale_target_is_refused() {
    let dir = tmp_dir("reframe-job");
    let (mut s, clip) = session(&dir);
    install_fake(&mut s, false, 60); // 16 samples × 60 ms: time to cancel / to edit under it
    let rev = s.revision;
    let r = s.execute("clip.smartReframe", json!({})).unwrap();
    let job = r["job"].as_u64().unwrap();
    s.execute("jobs.cancel", json!({"job": job})).unwrap();
    let t0 = std::time::Instant::now();
    while !s.reframe_jobs.is_empty() {
        s.poll_persistence();
        assert!(t0.elapsed().as_secs() < 60, "job never finished");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(s.revision, rev, "cancel changes nothing");
    assert!(!motion(&s, clip).param("position").unwrap().is_animated());
    // Stale target: move the clip while analysis runs; apply must refuse, writing nothing.
    let r = s.execute("clip.smartReframe", json!({})).unwrap();
    assert!(r["job"].as_u64().is_some(), "{r}");
    {
        let mut p = (*s.project).clone();
        let seq = s.state.active_sequence.unwrap();
        p.sequence_mut(seq).unwrap().video_tracks[0].items[0].start += filmcraft_time::Tick(filmcraft_time::TICKS_PER_SECOND);
        s.project = Arc::new(p);
    }
    let t0 = std::time::Instant::now();
    while !s.reframe_jobs.is_empty() {
        s.poll_persistence();
        assert!(t0.elapsed().as_secs() < 60, "job never finished");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(!motion(&s, clip).param("position").unwrap().is_animated(), "stale target: nothing applied");
}

#[test]
fn refusals_locked_rotated_and_model_catalogue() {
    let dir = tmp_dir("reframe-refuse");
    let (mut s, clip) = session(&dir);
    install_fake(&mut s, false, 0);
    // Locked track.
    {
        let mut p = (*s.project).clone();
        let seq = s.state.active_sequence.unwrap();
        p.sequence_mut(seq).unwrap().video_tracks[0].locked = true;
        s.project = Arc::new(p);
    }
    let e = s.execute("clip.smartReframe", json!({"wait": true})).unwrap_err().to_string();
    assert!(e.contains("locked"), "{e}");
    // Rotated clip.
    {
        let mut p = (*s.project).clone();
        let seq = s.state.active_sequence.unwrap();
        let q = p.sequence_mut(seq).unwrap();
        q.video_tracks[0].locked = false;
        let m = q.video_tracks[0].items[0].effect_mut("motion").unwrap();
        *m.param_mut("rotation").unwrap() = filmcraft_project::Param::new(ParamValue::Float(12.0));
        s.project = Arc::new(p);
    }
    let e = s.execute("clip.smartReframe", json!({"wait": true})).unwrap_err().to_string();
    assert!(e.contains("rotated"), "{e}");
    assert!(!motion(&s, clip).param("position").unwrap().is_animated(), "refusals change nothing");
    // Model catalogue is reportable without a detector.
    let r = s.execute("vision.models", json!({})).unwrap();
    assert_eq!(r["default"], json!("yunet-face"), "{r}");
    assert_eq!(r["models"][0]["license"], json!("MIT"), "{r}");
    assert!(r["models"][0]["size"].as_u64().unwrap() > 0, "{r}");
}
