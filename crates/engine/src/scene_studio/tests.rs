use std::sync::Arc;

use filmcraft_media::DemoScene;
use filmcraft_project::{ItemId, Transcript, Word};
use filmcraft_vision::{FaceBox, FaceDetector, VisionError};
use serde_json::json;

use super::*;
use crate::Session;
use crate::media_test_util::{make_movie, session_with, tmp_dir};

fn clip(id: u64, name: &str, track: usize, start: f64, end: f64, kind: ClipKind) -> ClipInfo {
    ClipInfo {
        clip: ClipId(id),
        item: ItemId(id),
        name: name.into(),
        track_name: format!("V{}", track + 1),
        track_index: track,
        start: tick(start),
        end: tick(end),
        source_in: Tick::ZERO,
        speed: 1.0,
        kind,
        offline: false,
        src_w: 1920,
        src_h: 1080,
        motion_animated: false,
        scale_pct: 100.0,
        gain_db: 0.0,
        audio_type: None,
    }
}

fn words(text: &str, at: f64, step: f64) -> Vec<SeqWord> {
    text.split_whitespace()
        .enumerate()
        .map(|(i, t)| SeqWord {
            text: t.to_string(),
            start: tick(at + i as f64 * step),
            end: tick(at + i as f64 * step + step * 0.9),
            clip: ClipId(1),
            item: ItemId(1),
            index: i,
            track: 0,
            speaker: None,
            confidence: 0.95,
        })
        .collect()
}

fn checkerboard(w: u32, h: u32, cell: u32) -> Vec<u8> {
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let v = if (x / cell + y / cell) % 2 == 0 { 230 } else { 30 };
            let i = ((y * w + x) * 4) as usize;
            rgba[i..i + 4].copy_from_slice(&[v, v, v, 255]);
        }
    }
    rgba
}

#[test]
fn frame_stats_and_scoring_are_measured() {
    let sharp = frame_stats(&checkerboard(320, 180, 8), 320, 180);
    let flat = frame_stats(&vec![128u8; 320 * 180 * 4], 320, 180);
    assert!(sharp.sharpness > flat.sharpness * 10.0 + 100.0, "sharp {} vs flat {}", sharp.sharpness, flat.sharpness);
    assert!(sharp.contrast > 0.3 && flat.contrast < 0.01);
    assert!((flat.brightness - 0.5).abs() < 0.01);
    assert_eq!(sharp.dominant_colours.len(), 2, "two checker colours: {:?}", sharp.dominant_colours);

    let face = FaceBox { x: 110.0, y: 30.0, w: 100.0, h: 100.0, landmarks: [(0.0, 0.0); 5], confidence: 0.9 };
    let (with_face, reasons, share, centre) = score_frame(&sharp, Some(&[face]));
    let (no_face, _, _, _) = score_frame(&sharp, Some(&[]));
    let (unmeasured, _, _, _) = score_frame(&sharp, None);
    assert!(with_face > no_face, "a face lifts the score: {with_face} vs {no_face}");
    assert!(unmeasured > no_face, "unmeasured face is not punished like no-face");
    assert!(share.is_some_and(|s| s > 0.1 && s < 0.25), "share {share:?}");
    assert!(centre.is_some_and(|(x, _)| (x - 0.5).abs() < 0.05));
    assert!(reasons.iter().any(|r| r.contains("face")), "{reasons:?}");
    assert!((0.0..=1.0).contains(&with_face));
}

#[test]
fn scene_report_flags_and_shot_types() {
    // Presenter 0–30s (static), black gap 30–32s, still 32–40s, graphic 40–44s.
    let video = vec![
        clip(1, "Presenter", 0, 0.0, 30.0, ClipKind::Footage),
        clip(2, "House photo", 0, 32.0, 40.0, ClipKind::Still),
        clip(3, "Chapter title", 0, 40.0, 44.0, ClipKind::Graphic),
    ];
    let mut narration = clip(9, "Narration", 0, 0.0, 44.0, ClipKind::Audio);
    narration.audio_type = Some(AudioType::Dialogue);
    let audio = vec![narration];
    // Sentence straddling the 30s cut (no terminal punctuation, tiny gap).
    let mut ws = words("البيت ده كان فيه جن بيخوف الناس كل ليلة", 26.0, 0.5);
    ws.extend(words("وكملت الحكاية بعد كده عادي.", 30.1, 0.45));
    let mut measures: BTreeMap<u64, ClipMeasure> = BTreeMap::new();
    measures.insert(
        1,
        ClipMeasure {
            stats: Some(frame_stats(&checkerboard(320, 180, 16), 320, 180)),
            faces: Some(vec![FaceBox { x: 60.0, y: 20.0, w: 200.0, h: 140.0, landmarks: [(0.0, 0.0); 5], confidence: 0.92 }]),
            frame_w: 320,
            frame_h: 180,
            lufs: None,
        },
    );
    measures.insert(9, ClipMeasure { lufs: Some(-16.5), ..Default::default() });

    let r = analyse_scenes(&video, &audio, &ws, &measures, 20.0);
    assert_eq!(r.scenes.len(), 4, "presenter + gap + still + graphic");
    let presenter = &r.scenes[0];
    assert_eq!(presenter.shot_type, "presenterClose");
    assert_eq!(presenter.faces, Some(1));
    assert!(presenter.flags.contains(&"tooLongStatic"), "{:?}", presenter.flags);
    assert!(presenter.flags.contains(&"abruptCutMidSentence"), "{:?}", presenter.flags);
    assert_eq!(presenter.audio_lufs, Some(-16.5));
    assert!(presenter.suggested_sfx.contains("echo"), "scary line: {}", presenter.suggested_sfx);
    assert!(presenter.excerpt.contains("جن"));
    assert_eq!(r.scenes[1].kind, "gap");
    assert!(r.scenes[1].flags.contains(&"blackGap"));
    assert_eq!(r.scenes[2].shot_type, "stillImage");
    assert_eq!(r.scenes[3].shot_type, "graphicTitle");
    assert!(r.scenes.iter().all(|s| cap_conf(s.shot_confidence) <= MAX_CONFIDENCE));
    let md = scenes_markdown(&r, "Test");
    assert!(md.contains("Scene Analysis Report") && md.contains("Presenter") && md.contains("blackGap"), "{md}");
    // Emotion is never invented.
    assert_eq!(presenter.json()["emotion"], Value::Null);
}

#[test]
fn continuity_flags_seeded_problems_and_clean_is_quiet() {
    // Picture: A (dark) 0–10, gap 10–12, B (bright, scaled) 12–22.
    let a = clip(1, "Shot A", 0, 0.0, 10.0, ClipKind::Footage);
    let mut b = clip(2, "Shot B", 0, 12.0, 22.0, ClipKind::Footage);
    b.scale_pct = 160.0;
    let mut missing = clip(3, "Lost clip", 1, 0.0, 5.0, ClipKind::Footage);
    missing.offline = true;
    let video = vec![a.clone(), b.clone(), missing];
    // Narration level jump; beds with a narrated gap.
    let mut n1 = clip(11, "Voice 1", 0, 0.0, 10.0, ClipKind::Audio);
    n1.audio_type = Some(AudioType::Dialogue);
    let mut n2 = clip(12, "Voice 2", 0, 10.0, 22.0, ClipKind::Audio);
    n2.audio_type = Some(AudioType::Dialogue);
    let mut bed1 = clip(13, "Wind bed", 1, 0.0, 8.0, ClipKind::Audio);
    bed1.audio_type = Some(AudioType::Ambience);
    let mut bed2 = clip(14, "Night bed", 1, 14.0, 22.0, ClipKind::Audio);
    bed2.audio_type = Some(AudioType::Ambience);
    let audio = vec![n1, n2, bed1, bed2];
    let mut measures: BTreeMap<u64, ClipMeasure> = BTreeMap::new();
    measures.insert(1, ClipMeasure { stats: Some(FrameStats { brightness: 0.15, ..Default::default() }), ..Default::default() });
    measures.insert(2, ClipMeasure { stats: Some(FrameStats { brightness: 0.75, ..Default::default() }), ..Default::default() });
    measures.insert(11, ClipMeasure { lufs: Some(-23.0), ..Default::default() });
    measures.insert(12, ClipMeasure { lufs: Some(-12.0), ..Default::default() });
    let styles = vec![
        CaptionStyleSig {
            track_name: "C1".into(),
            font: "Noto Sans Arabic".into(),
            size: 54.0,
            color: [255, 255, 255, 255],
            align: "Center".into(),
            anchor: "Bottom".into(),
            kinetic: true,
        },
        CaptionStyleSig {
            track_name: "C2".into(),
            font: "Inter".into(),
            size: 40.0,
            color: [255, 255, 0, 255],
            align: "Left".into(),
            anchor: "Top".into(),
            kinetic: false,
        },
    ];
    let flags = continuity_flags(&ContinuityInput {
        video: &video,
        audio: &audio,
        measures: &measures,
        caption_styles: &styles,
        uncertain_caption_words: 7,
        music_violations: vec![(tick(3.0), tick(9.0), "«Song» is typed Music".into())],
        level_jump_db: 6.0,
        exposure_jump: 0.25,
    });
    let kinds: Vec<&str> = flags.iter().map(|f| f.kind).collect();
    for want in ["timelineGap", "scaleJump", "audioLevelJump", "sfxBedGap", "captionStyleInconsistent", "uncertainCaptions", "missingMedia", "musicGuard"] {
        assert!(kinds.contains(&want), "missing {want} in {kinds:?}");
    }
    // Exposure: A and B are separated by the gap, so not adjacent — no claim.
    assert!(!kinds.contains(&"exposureJump"), "{kinds:?}");
    assert!(flags.iter().all(|f| f.confidence <= MAX_CONFIDENCE && !f.evidence.is_empty() && !f.fix_description.is_empty()));
    let level = flags.iter().find(|f| f.kind == "audioLevelJump").unwrap();
    assert_eq!(level.fix_command, "audio.matchConsistency");
    assert!(level.evidence.contains("Δ11.0"), "{}", level.evidence);

    // Adjacent exposure jump fires when clips touch.
    b.start = tick(10.0);
    b.scale_pct = 100.0;
    let flags = continuity_flags(&ContinuityInput {
        video: &[a, b],
        audio: &[],
        measures: &measures,
        caption_styles: &[],
        uncertain_caption_words: 0,
        music_violations: Vec::new(),
        level_jump_db: 6.0,
        exposure_jump: 0.25,
    });
    assert_eq!(flags.len(), 1, "{:?}", flags.iter().map(|f| f.kind).collect::<Vec<_>>());
    assert_eq!(flags[0].kind, "exposureJump");

    // Clean fixture: touching clips, same brightness/scale, one caption style.
    let clean_measures: BTreeMap<u64, ClipMeasure> = [
        (1, ClipMeasure { stats: Some(FrameStats { brightness: 0.45, ..Default::default() }), ..Default::default() }),
        (2, ClipMeasure { stats: Some(FrameStats { brightness: 0.5, ..Default::default() }), ..Default::default() }),
    ]
    .into_iter()
    .collect();
    let flags = continuity_flags(&ContinuityInput {
        video: &[clip(1, "A", 0, 0.0, 10.0, ClipKind::Footage), clip(2, "B", 0, 10.0, 20.0, ClipKind::Footage)],
        audio: &[],
        measures: &clean_measures,
        caption_styles: &styles[..1],
        uncertain_caption_words: 0,
        music_violations: Vec::new(),
        level_jump_db: 6.0,
        exposure_jump: 0.25,
    });
    assert!(flags.is_empty(), "clean fixture flagged: {:?}", flags.iter().map(|f| &f.evidence).collect::<Vec<_>>());
}

#[test]
fn thumbnail_render_dimensions_and_arabic_headline_ink() {
    let frame = checkerboard(640, 360, 32);
    for (layout, dw, dh) in [("faceRightTextLeft", 1280, 720), ("faceLeftTextRight", 1280, 720), ("centre", 1080, 1920)] {
        let img = render_thumbnail(&frame, 640, 360, Some((0.7, 0.4)), "بيت الجن في ميت الكرماء!", layout, dw, dh);
        assert_eq!(img.len(), (dw * dh * 4) as usize, "{layout} dimensions");
        // White headline ink exists somewhere in the text half.
        let white = img.chunks_exact(4).filter(|px| px[0] > 245 && px[1] > 245 && px[2] > 245).count();
        assert!(white > 200, "{layout}: headline ink {white}px");
        // PNG round-trip dimensions via the export encoder.
        let png = filmcraft_export::encode_png(img, dw, dh).unwrap();
        assert_eq!(&png[1..4], b"PNG");
        let pw = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let ph = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
        assert_eq!((pw, ph), (dw, dh));
    }
    // Empty headline still renders the frame.
    let img = render_thumbnail(&frame, 640, 360, None, "", "centre", 320, 180);
    assert_eq!(img.len(), 320 * 180 * 4);
    let resized = resize_rgba(&frame, 640, 360, 160, 90);
    assert_eq!(resized.len(), 160 * 90 * 4);
}

struct FakeDetector;
impl FaceDetector for FakeDetector {
    fn detect(&mut self, _rgb: &[u8], width: u32, height: u32) -> std::result::Result<Vec<FaceBox>, VisionError> {
        Ok(vec![FaceBox {
            x: width as f32 * 0.55,
            y: height as f32 * 0.2,
            w: width as f32 * 0.3,
            h: height as f32 * 0.45,
            landmarks: [(0.0, 0.0); 5],
            confidence: 0.92,
        }])
    }
}

fn session() -> Session {
    let dir = tmp_dir("scene-studio");
    let path = dir.join("presenter.mov");
    make_movie(&path, DemoScene::OceanSunset, 320, 180, 240); // 10 s at 24 fps
    let (mut s, items, _) = session_with(&[&path]);
    s.face_detector = Some(Arc::new(|| Ok(Box::new(FakeDetector) as Box<dyn FaceDetector + Send>)));
    // Arabic transcript on the media so speech/headline paths are exercised.
    let mut t = Transcript { language: "ar".into(), ..Default::default() };
    for (i, text) in "ليه البيت ده بيولع لوحده كل ليلة؟ الإجابة أغرب مما تتخيل خالص.".split_whitespace().enumerate()
    {
        let at = 0.3 + i as f64 * 0.7;
        let mut w = Word::new(text, tick(at), tick(at + 0.6));
        w.confidence = 0.95;
        t.words.push(w);
    }
    t.normalize();
    s.execute("transcript.set", json!({"item": items[0].0, "transcript": serde_json::to_value(&t).unwrap()})).unwrap();
    s
}

#[test]
fn commands_preview_confirm_and_refusals() {
    let mut s = session();
    // Scene report: measured, markdown included, nothing changes.
    let undo_before = s.history.undo.len();
    let r = s.execute("scene.analyze", json!({"markdown": true})).unwrap();
    assert_eq!(r["engine"], json!("rule-based"), "{r}");
    let scenes = r["scenes"].as_array().unwrap();
    assert!(!scenes.is_empty(), "{r}");
    assert!(scenes.iter().any(|sc| sc["faces"].as_u64().unwrap_or(0) >= 1), "fake detector faces: {r}");
    assert!(r["markdown"].as_str().unwrap().contains("Scene Analysis Report"));
    assert_eq!(s.history.undo.len(), undo_before, "report changes nothing");

    // Thumbnail: preview first, unknown id refuses, confirm exports a real PNG.
    assert!(s.execute("thumbnail.propose", json!({})).is_err(), "no preview, no export");
    let r = s.execute("thumbnail.propose", json!({"dryRun": true})).unwrap();
    let cands = r["candidates"].as_array().unwrap();
    assert!(!cands.is_empty(), "{r}");
    assert!(cands.iter().all(|c| c["confidence"].as_f64().unwrap() <= 0.97));
    assert!(cands[0]["faces"].as_u64().unwrap_or(0) >= 1, "{r}");
    assert!(r["headline"].as_str().unwrap().contains("البيت"), "verbatim opening headline: {r}");
    assert!(s.execute("thumbnail.propose", json!({"confirm": [{"id": "nope"}]})).is_err());
    assert!(s.execute("thumbnail.propose", json!({"confirm": [{"id": cands[0]["id"], "layout": "diagonal"}]})).is_err());
    let r = s.execute("thumbnail.propose", json!({"confirm": [{"id": cands[0]["id"], "headline": "بيت الجن!", "layout": "faceRightTextLeft"}]})).unwrap();
    assert_eq!(r["exported"], json!(1), "{r}");
    let b64 = r["exports"][0]["pngBase64"].as_str().unwrap();
    let png = filmcraft_project::gtemplate::base64_decode(b64).expect("png base64");
    assert_eq!(&png[1..4], b"PNG");
    let pw = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
    let ph = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
    assert_eq!((pw, ph), (1280, 720));
    // Shorts size too.
    let r = s.execute("thumbnail.propose", json!({"confirm": [{"id": cands[0]["id"], "shorts": true, "layout": "centre"}]})).unwrap();
    let png = filmcraft_project::gtemplate::base64_decode(r["exports"][0]["pngBase64"].as_str().unwrap()).unwrap();
    let pw = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
    let ph = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
    assert_eq!((pw, ph), (1080, 1920));

    // Continuity: preview, unknown refuses whole batch, marker fix + one undo.
    assert!(s.execute("continuity.check", json!({})).is_err());
    let r = s.execute("continuity.check", json!({"dryRun": true})).unwrap();
    assert_eq!(r["engine"], json!("rule-based"), "{r}");
    assert!(s.execute("continuity.check", json!({"confirm": [{"id": "nope"}]})).is_err());
    let flags = r["flags"].as_array().unwrap().clone();
    if let Some(marker) = flags.iter().find(|f| f["suggestedFix"]["command"] == json!("markers.add")) {
        let before = s.history.undo.len();
        let r = s.execute("continuity.check", json!({"confirm": [{"id": marker["id"]}]})).unwrap();
        assert_eq!(r["applied"], json!(1), "{r}");
        assert_eq!(s.history.undo.len(), before + 1, "one grouped undo");
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(s.history.undo.len(), before, "undo restores");
    }
    let r = s.execute("continuity.check", json!({"confirm": []})).unwrap();
    assert_eq!(r["applied"], json!(0));
}
