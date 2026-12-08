//! Remove Silence on generated WAV files with known tone/silence layouts (no ffmpeg, no model
//! downloads): the expected cut ranges are computed from the fixture, not from the detector.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use filmcraft_project::{ClipId, ItemId, SequenceSettings, TrackKind};
use filmcraft_time::{FrameRate, Tick, TimeRange};
use serde_json::json;

use crate::Session;
use crate::media_test_util::tmp_dir;

const RATE: u32 = 48_000;

/// Write a 16-bit mono WAV from (seconds, amplitude) segments; amplitude 0 is digital silence.
fn write_wav(path: &Path, segments: &[(f64, f32)]) {
    let mut samples: Vec<i16> = Vec::new();
    for &(secs, amp) in segments {
        let n = (secs * RATE as f64).round() as usize;
        for i in 0..n {
            let v = if amp == 0.0 { 0.0 } else { amp * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / RATE as f32).sin() };
            samples.push((v.clamp(-1.0, 1.0) * i16::MAX as f32) as i16);
        }
    }
    let data_len = (samples.len() * 2) as u32;
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, out).unwrap();
}

/// tone 1 s, silence 2 s, tone 1 s, silence 1 s, tone 1 s.
fn narration(dir: &Path) -> PathBuf {
    let path = dir.join("narration.wav");
    write_wav(&path, &[(1.0, 0.5), (2.0, 0.0), (1.0, 0.5), (1.0, 0.0), (1.0, 0.5)]);
    path
}

/// A session with the WAV imported and one audio clip of it in a 24 fps sequence.
fn session_with(path: &Path) -> (Session, ItemId, ClipId) {
    let mut s = Session::default();
    let r = s.execute("file.import", json!({"paths": [path.to_string_lossy()]})).unwrap();
    let item = ItemId(r["items"][0].as_u64().unwrap());
    let rate = FrameRate::FPS_24;
    let mut p = (*s.project).clone();
    let seq = p.new_sequence("Seq", SequenceSettings { frame_rate: rate, ..Default::default() }, 1, 2, None);
    let d = p.item(item).unwrap().duration();
    let ai = p.make_track_item(item, TrackKind::Audio, Tick::ZERO, TimeRange::new(Tick::ZERO, d), rate).unwrap();
    let clip = ai.id;
    p.sequence_mut(seq).unwrap().audio_tracks[0].items.push(ai);
    s.project = Arc::new(p);
    s.state.active_sequence = Some(seq);
    s.state.open_sequences = vec![seq];
    (s, item, clip)
}

fn select(s: &mut Session, clip: ClipId) {
    s.execute("timeline.select", json!({"clips": [clip.0]})).unwrap();
}

fn secs(t: Tick) -> f64 {
    t.0 as f64 / filmcraft_time::TICKS_PER_SECOND as f64
}

#[test]
fn dry_run_previews_and_wait_removes_with_one_undo() {
    let dir = tmp_dir("silence-basic");
    let (mut s, _, clip) = session_with(&narration(&dir));
    assert!(!s.is_enabled("clip.removeSilence"), "nothing selected");
    select(&mut s, clip);
    assert!(s.is_enabled("clip.removeSilence"));
    let n_undo = s.history.undo.len();
    // Preview first: proposed cuts with confidence, nothing changes.
    let r = s.execute("clip.removeSilence", json!({"dryRun": true, "wait": true})).unwrap();
    assert_eq!(r["dryRun"], json!(true), "{r}");
    assert_eq!(r["removed"], json!(2), "{r}");
    // 2 s and 1 s silences, 0.15 s padding kept on each side, frame-snapped inward.
    let removed_s = r["removedSeconds"].as_f64().unwrap();
    assert!((removed_s - (1.7 + 0.7)).abs() < 0.1, "removed {removed_s} s: {r}");
    let conf = r["clips"][0]["ranges"][0]["confidence"].as_f64().unwrap();
    assert!(conf > 0.5 && conf <= 0.99, "confidence {conf}");
    assert_eq!(s.history.undo.len(), n_undo, "dryRun adds no undo step");
    assert_eq!(s.active_sequence().unwrap().audio_tracks[0].items.len(), 1, "dryRun cuts nothing");
    // Apply: three pieces, sequence shortens by the reported amount, one undo step.
    let r = s.execute("clip.removeSilence", json!({"wait": true})).unwrap();
    assert_eq!(r["removed"], json!(2), "{r}");
    assert_eq!(s.history.undo.len(), n_undo + 1, "one undo step");
    assert_eq!(s.history.undo.last().unwrap().0, "Remove Silence");
    let q = s.active_sequence().unwrap();
    let items = &q.audio_tracks[0].items;
    assert_eq!(items.len(), 3);
    let total: f64 = items.iter().map(|i| secs(i.duration)).sum();
    assert!((total - (6.0 - removed_s)).abs() < 0.05, "pieces total {total} s");
    // Pieces butt against each other (ripple) and keep their media time.
    assert_eq!(items[1].start, items[0].end());
    assert!(secs(items[1].source_in) > 2.8 && secs(items[1].source_in) < 3.0, "source_in {}", secs(items[1].source_in));
    q.check().unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().audio_tracks[0].items.len(), 1, "undo restores the clip");
}

#[test]
fn named_clips_work_without_selection_and_bad_params_are_refused() {
    let dir = tmp_dir("silence-named");
    let (mut s, _, clip) = session_with(&narration(&dir));
    let r = s.execute("clip.removeSilence", json!({"clips": [clip.0], "dryRun": true, "wait": true})).unwrap();
    assert_eq!(r["removed"], json!(2), "{r}");
    assert!(s.execute("clip.removeSilence", json!({"clips": [clip.0], "dryRun": true})).is_err(), "dryRun needs wait");
    assert!(s.execute("clip.removeSilence", json!({"clips": [clip.0], "wait": true, "thresholdDb": 0})).is_err(), "threshold out of range");
    assert!(s.execute("clip.removeSilence", json!({"clips": [clip.0], "wait": true, "thresholdMode": "magic"})).is_err());
    assert!(s.execute("clip.removeSilence", json!({"clips": [999_999], "wait": true})).is_err(), "unknown clip id");
    assert_eq!(s.active_sequence().unwrap().audio_tracks[0].items.len(), 1, "refusals change nothing");
}

#[test]
fn selecting_the_video_half_cuts_the_linked_pair() {
    let dir = tmp_dir("silence-linked");
    let (mut s, item, audio) = session_with(&narration(&dir));
    // Add a linked video-track partner (same media; the model does not care that it has no
    // picture, and link expansion is what is under test).
    let rate = FrameRate::FPS_24;
    let mut p = (*s.project).clone();
    let seq = s.state.active_sequence.unwrap();
    let d = p.item(item).unwrap().duration();
    let mut v = p.make_track_item(item, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, d), rate).unwrap();
    v.link = Some(42);
    let video = v.id;
    let q = p.sequence_mut(seq).unwrap();
    q.video_tracks[0].items.push(v);
    q.audio_tracks[0].items[0].link = Some(42);
    s.project = Arc::new(p);
    select(&mut s, video);
    assert!(s.is_enabled("clip.removeSilence"), "linked audio makes it enabled");
    let r = s.execute("clip.removeSilence", json!({"wait": true})).unwrap();
    assert_eq!(r["clips"][0]["clip"], json!(audio.0), "{r}");
    let q = s.active_sequence().unwrap();
    assert_eq!(q.video_tracks[0].items.len(), 3);
    assert_eq!(q.audio_tracks[0].items.len(), 3);
    for (v, a) in q.video_tracks[0].items.iter().zip(&q.audio_tracks[0].items) {
        assert_eq!(v.range(), a.range(), "linked pair stays in sync");
    }
    q.check().unwrap();
}

#[test]
fn lift_mode_leaves_gaps() {
    let dir = tmp_dir("silence-lift");
    let (mut s, _, clip) = session_with(&narration(&dir));
    select(&mut s, clip);
    let r = s.execute("clip.removeSilence", json!({"wait": true, "ripple": false})).unwrap();
    assert_eq!(r["removed"], json!(2), "{r}");
    let items = &s.active_sequence().unwrap().audio_tracks[0].items;
    assert_eq!(items.len(), 3);
    assert!(secs(items[1].start) > 2.8, "later material stays put, starts at {}", secs(items[1].start));
    assert!((secs(items[2].end()) - 6.0).abs() < 0.05);
}

#[test]
fn refusals_change_nothing() {
    let dir = tmp_dir("silence-refuse");
    let (mut s, item, clip) = session_with(&narration(&dir));
    select(&mut s, clip);
    // Locked track.
    let mut p = (*s.project).clone();
    let seq = s.state.active_sequence.unwrap();
    p.sequence_mut(seq).unwrap().audio_tracks[0].locked = true;
    s.project = Arc::new(p);
    let e = s.execute("clip.removeSilence", json!({"wait": true})).unwrap_err().to_string();
    assert!(e.contains("locked"), "{e}");
    // Reversed clip.
    let mut p = (*s.project).clone();
    let q = p.sequence_mut(seq).unwrap();
    q.audio_tracks[0].locked = false;
    q.audio_tracks[0].items[0].reverse = true;
    s.project = Arc::new(p);
    let e = s.execute("clip.removeSilence", json!({"wait": true})).unwrap_err().to_string();
    assert!(e.contains("reversed"), "{e}");
    // Overlapping audio targets.
    let rate = FrameRate::FPS_24;
    let mut p = (*s.project).clone();
    let d = p.item(item).unwrap().duration();
    let other = p.make_track_item(item, TrackKind::Audio, Tick::ZERO, TimeRange::new(Tick::ZERO, d), rate).unwrap();
    let other_id = other.id;
    let q = p.sequence_mut(seq).unwrap();
    q.audio_tracks[0].items[0].reverse = false;
    q.audio_tracks[1].items.push(other);
    s.project = Arc::new(p);
    let e = s
        .execute("clip.removeSilence", json!({"clips": [clip.0, other_id.0], "wait": true}))
        .unwrap_err()
        .to_string();
    assert!(e.contains("overlap"), "{e}");
    assert_eq!(s.active_sequence().unwrap().audio_tracks[0].items.len(), 1);
}

#[test]
fn all_silent_clip_is_left_alone_and_adaptive_threshold_works() {
    let dir = tmp_dir("silence-all");
    let path = dir.join("silent.wav");
    write_wav(&path, &[(3.0, 0.0)]);
    let (mut s, _, clip) = session_with(&path);
    select(&mut s, clip);
    let n_undo = s.history.undo.len();
    let r = s.execute("clip.removeSilence", json!({"wait": true})).unwrap();
    assert_eq!(r["removed"], json!(0), "{r}");
    assert_eq!(r["clips"][0]["allSilent"], json!(true), "{r}");
    assert_eq!(s.history.undo.len(), n_undo, "no cut, no undo step");
    assert_eq!(s.active_sequence().unwrap().audio_tracks[0].items.len(), 1);

    // Quiet room tone instead of digital silence, adaptive threshold.
    let path = dir.join("room.wav");
    write_wav(&path, &[(1.0, 0.5), (2.0, 0.001), (1.0, 0.5)]);
    let (mut s, _, clip) = session_with(&path);
    select(&mut s, clip);
    let r = s.execute("clip.removeSilence", json!({"wait": true, "thresholdMode": "adaptive"})).unwrap();
    assert_eq!(r["removed"], json!(1), "{r}");
    let th = r["clips"][0]["thresholdDb"].as_f64().unwrap();
    assert!(th > -60.0 && th < -10.0, "adaptive threshold {th} dB");
}

#[test]
fn speed_two_maps_ranges_through_the_speed() {
    let dir = tmp_dir("silence-speed");
    let (mut s, _, clip) = session_with(&narration(&dir));
    let mut p = (*s.project).clone();
    let seq = s.state.active_sequence.unwrap();
    let it = &mut p.sequence_mut(seq).unwrap().audio_tracks[0].items[0];
    it.speed = 2.0;
    it.duration = Tick(it.duration.0 / 2);
    s.project = Arc::new(p);
    select(&mut s, clip);
    let r = s.execute("clip.removeSilence", json!({"wait": true})).unwrap();
    // Timeline silences are 1 s and 0.5 s; the 0.5 s one is under the 0.7 s minimum (durations
    // are timeline seconds, mapped through the speed), so only the first is removed:
    // 1 s minus 0.15 s padding on each side.
    assert_eq!(r["removed"], json!(1), "{r}");
    let removed_s = r["removedSeconds"].as_f64().unwrap();
    assert!((removed_s - 0.7).abs() < 0.1, "removed {removed_s} s: {r}");
    let items = &s.active_sequence().unwrap().audio_tracks[0].items;
    assert_eq!(items.len(), 2);
    assert!(items.iter().all(|i| i.speed == 2.0));
}

#[test]
fn background_job_applies_on_poll_and_cancel_changes_nothing() {
    let dir = tmp_dir("silence-job");
    let (mut s, _, clip) = session_with(&narration(&dir));
    select(&mut s, clip);
    // Cancel before polling: even if the worker finished, nothing is applied.
    let r = s.execute("clip.removeSilence", json!({})).unwrap();
    let job = r["job"].as_u64().unwrap();
    s.execute("jobs.cancel", json!({"job": job})).unwrap();
    for _ in 0..200 {
        s.poll_persistence();
        if s.silence_jobs.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(s.silence_jobs.is_empty());
    assert_eq!(s.active_sequence().unwrap().audio_tracks[0].items.len(), 1, "cancelled job changed nothing");
    // A fresh background job applies when polled.
    select(&mut s, clip);
    let n_undo = s.history.undo.len();
    s.execute("clip.removeSilence", json!({})).unwrap();
    for _ in 0..500 {
        s.poll_persistence();
        if s.silence_jobs.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(s.silence_jobs.is_empty());
    assert_eq!(s.active_sequence().unwrap().audio_tracks[0].items.len(), 3, "background job applied");
    assert_eq!(s.history.undo.len(), n_undo + 1, "one undo step");
}
