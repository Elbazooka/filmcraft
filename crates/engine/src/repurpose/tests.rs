use serde_json::json;

use super::*;
use crate::Session;
use filmcraft_media::generators::GeneratorSource;
use filmcraft_media::{AudioStreamInfo, DemoScene, Generator, MediaInfo, MediaSource, VideoStreamInfo};
use filmcraft_project::{
    Caption, CaptionFormat, CaptionTrack, EssentialSound, GraphicMeta, ItemKind, Label, MediaClip, MediaRef, Project, SequenceSettings, TrackId, TrackKind,
    Transcript, Word,
};
use filmcraft_time::{FrameRate, TimeRange};

fn media_item(p: &mut Project, name: &str, path: &str, kind: MediaKind, dims: Option<(u32, u32)>, audio: bool) -> ItemId {
    let info = MediaInfo {
        name: name.into(),
        kind,
        duration: Tick::from_seconds_f64(180.0),
        video: dims.map(|(width, height)| VideoStreamInfo {
            width,
            height,
            frame_rate: FrameRate::FPS_25,
            par: (1, 1),
            codec: "h264".into(),
            pixel_format: "yuv420p".into(),
            color: filmcraft_color::ColorInfo::SRGB_FULL,
            has_alpha: false,
            bitrate: None,
            hdr: None,
            color_assumed: None,
        }),
        audio_streams: if audio { vec![AudioStreamInfo { sample_rate: 48_000, channels: 2, codec: "aac".into(), bits_per_sample: None }] } else { Vec::new() },
        container: "mp4".into(),
        start_timecode: None,
        file_size: None,
    };
    let clip = MediaClip {
        media: MediaRef::File { path: path.into() },
        info,
        interpret: Default::default(),
        mark_in: None,
        mark_out: None,
        markers: vec![],
        offline: false,
        proxy: None,
        identity: None,
    };
    p.add_item(name, Label::Iris, ItemKind::Media(Box::new(clip)), None)
}

/// Arabic script: plain opening, then a hook segment, with a hesitation filler
/// and one long pause (2 s) so Tight has measured work to do.
fn script() -> Vec<(String, f64, f64)> {
    let sentences: &[&str] = &[
        "النهاردة هنتكلم عن موضوع مهم وهنشرحه خطوة خطوة بالراحة خالص.",
        "هنبدأ من الأول ونرتب الأفكار واحدة واحدة من غير استعجال.",
        "تخيل إنك تصحى تلاقي البيت بيولع لوحده؟",
        "ده حصل فعلا في قرية صغيرة والناس كلها شافت النار بعينيها إمم.",
        "الغريب إن النار كانت بتظهر في أوض مقفولة ومحدش عارف السبب.",
        "الشرطة جت وحققت والنيابة عاينت البيت بنفسها قدام الناس كلها.",
        "وفي النهاية البيت اتهد وفضل السؤال من غير إجابة لحد النهاردة.",
    ];
    let mut out = Vec::new();
    let mut at = 0.0f64;
    for (i, s) in sentences.iter().enumerate() {
        for text in s.split_whitespace() {
            out.push((text.to_string(), at, at + 0.42));
            at += 0.45;
        }
        at += if i == 1 { 2.0 } else { 0.35 };
    }
    out
}

/// Session: 16:9 presenter sequence + still + graphic title + SFX clip +
/// captions + transcript, plus unused / duplicate / music-named assets.
fn session() -> (Session, ItemId) {
    let rate = FrameRate::FPS_25;
    let dur = Tick::from_seconds_f64(180.0);
    let src = GeneratorSource::new(Generator::Demo(DemoScene::Aurora), 1920, 1080, rate, dur);
    let info = src.info().clone();
    let mut p = Project::new("repurpose fixture");
    let presenter = p.add_item(
        "presenter.mp4",
        Label::Iris,
        ItemKind::Media(Box::new(MediaClip {
            media: MediaRef::Generator(Generator::Demo(DemoScene::Aurora)),
            info,
            interpret: Default::default(),
            mark_in: None,
            mark_out: None,
            markers: vec![],
            offline: false,
            proxy: None,
            identity: None,
        })),
        None,
    );
    let still = media_item(&mut p, "house.jpg", "/proj/media/house.jpg", MediaKind::Still, Some((1600, 900)), false);
    let sfx = media_item(&mut p, "SFX Whoosh — synthesized", "/proj/SFX/whoosh.wav", MediaKind::AudioOnly, None, true);
    let _unused = media_item(&mut p, "unused-take.mp4", "/proj/media/unused-take.mp4", MediaKind::Movie, Some((1920, 1080)), true);
    let _dup_a = media_item(&mut p, "broll.mp4", "/proj/media/broll.mp4", MediaKind::Movie, Some((1920, 1080)), true);
    let _dup_b = media_item(&mut p, "broll copy.mp4", "/proj/media/broll.mp4", MediaKind::Movie, Some((1920, 1080)), true);
    let _music = media_item(&mut p, "background music.mp3", "/proj/media/background music.mp3", MediaKind::AudioOnly, None, true);

    let seq = p.new_sequence("Main Edit", SequenceSettings { width: 1920, height: 1080, frame_rate: rate, ..Default::default() }, 2, 2, None);
    let range = TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(60.0));
    let mut v = p.make_track_item(presenter, TrackKind::Video, Tick::ZERO, range, rate).unwrap();
    for e in &mut v.effects {
        filmcraft_project::resolve_auto_points(e, (1920, 1080), (1920, 1080));
    }
    let a = p.make_track_item(presenter, TrackKind::Audio, Tick::ZERO, range, rate).unwrap();
    let still_range = TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(10.0));
    let mut still_clip = p.make_track_item(still, TrackKind::Video, Tick::from_seconds_f64(10.0), still_range, rate).unwrap();
    for e in &mut still_clip.effects {
        filmcraft_project::resolve_auto_points(e, (1920, 1080), (1600, 900));
    }
    let mut title =
        p.make_track_item(presenter, TrackKind::Video, Tick::from_seconds_f64(30.0), TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(5.0)), rate).unwrap();
    title.name = "Episode Title".into();
    title.graphic = Some(Box::new(GraphicMeta::default()));
    for e in &mut title.effects {
        filmcraft_project::resolve_auto_points(e, (1920, 1080), (1920, 1080));
    }
    let mut sfx_clip =
        p.make_track_item(sfx, TrackKind::Audio, Tick::from_seconds_f64(5.0), TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(3.0)), rate).unwrap();
    sfx_clip.essential = Some(EssentialSound::new(AudioType::Sfx));

    let q = p.sequence_mut(seq).unwrap();
    q.video_tracks[0].items.push(v);
    q.video_tracks[1].items.push(still_clip);
    q.video_tracks[1].items.push(title);
    q.audio_tracks[0].items.push(a);
    q.audio_tracks[1].items.push(sfx_clip);
    let mut captions = CaptionTrack::new(TrackId(9_001), "Arabic Captions".into(), CaptionFormat::Subtitle);
    captions.language = "ar".into();
    captions.captions.push(Caption {
        id: ClipId(9_002),
        start: Tick::from_seconds_f64(1.0),
        duration: Tick::from_seconds_f64(2.0),
        text: "تخيل إنك تصحى".into(),
        speaker: None,
        cue_id: None,
        settings: String::new(),
        words: vec![filmcraft_project::CaptionWord { start: Tick::ZERO, end: Tick::from_seconds_f64(0.4), byte_start: 0, byte_end: 8, confidence: 0.95 }],
    });
    captions.captions.push(Caption {
        id: ClipId(9_003),
        start: Tick::from_seconds_f64(4.0),
        duration: Tick::from_seconds_f64(2.0),
        text: "تلاقي البيت بيولع".into(),
        speaker: None,
        cue_id: None,
        settings: String::new(),
        words: Vec::new(),
    });
    q.caption_tracks.push(captions);

    let mut s = Session::default();
    s.project = std::sync::Arc::new(p);
    s.state.active_sequence = Some(seq);
    s.state.open_sequences = vec![seq];

    let mut t = Transcript { language: "ar".into(), ..Default::default() };
    for (text, start, end) in script() {
        let mut word = Word::new(&text, Tick::from_seconds_f64(start), Tick::from_seconds_f64(end));
        word.confidence = 0.95;
        t.words.push(word);
    }
    t.normalize();
    s.execute("transcript.set", json!({"item": presenter.0, "transcript": serde_json::to_value(&t).unwrap()})).unwrap();
    (s, seq)
}

#[test]
fn formats_generate_independent_sequences_with_safe_zone_captions() {
    let (mut s, source_id) = session();
    // Assisted mode: no preview, no generation.
    assert!(s.execute("formats.propose", json!({})).is_err());
    let preview = s.execute("formats.propose", json!({"dryRun": true})).unwrap();
    assert_eq!(preview["generated"], json!(0));
    let formats = preview["formats"].as_array().unwrap();
    assert_eq!(formats.len(), 4);
    let vertical = formats.iter().find(|f| f["format"] == "9:16").unwrap();
    assert_eq!(vertical["width"], json!(1080));
    assert_eq!(vertical["height"], json!(1920));
    assert_eq!(vertical["safeZone"], json!("shorts"));
    assert!(vertical["confidence"].as_f64().unwrap() <= 0.97);
    assert!(vertical["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("nested/graphic")), "{vertical}");
    // Unknown format refuses the whole batch.
    let seqs_before = s.project.sequences().count();
    assert!(s.execute("formats.propose", json!({"confirm": [{"format": "21:9"}]})).is_err());
    assert_eq!(s.project.sequences().count(), seqs_before);

    let source_before = s.project.sequence(source_id).unwrap().clone();
    let result = s.execute("formats.propose", json!({"confirm": [{"format": "9:16"}, {"format": "1:1"}]})).unwrap();
    assert_eq!(result["generated"], json!(2), "{result}");
    let made = result["generatedFormats"].as_array().unwrap();
    let v_id = ItemId(made[0]["sequence"].as_u64().unwrap());
    let sq_id = ItemId(made[1]["sequence"].as_u64().unwrap());
    let vq = s.project.sequence(v_id).unwrap();
    assert_eq!((vq.settings.width, vq.settings.height), (1080, 1920));
    assert_eq!(vq.caption_tracks.len(), 1);
    assert_eq!(vq.caption_tracks[0].style.kinetic.safe_zone, CaptionSafeZone::Shorts, "9:16 captions in the Shorts safe zone");
    assert!(vq.caption_tracks[0].style.kinetic.is_on(), "kinetic captions on");
    // Presenter clip covers the vertical frame (centre-crop or face-tracked).
    let vclip = vq.video_tracks[0].items.first().expect("presenter copied");
    let scale = vclip
        .effect("motion")
        .and_then(|m| m.params.get("scale"))
        .map(|p| match p.value {
            ParamValue::Float(f) => f,
            _ => 0.0,
        })
        .unwrap_or(0.0);
    assert!(scale > 120.0, "9:16 cover scale applied: {scale}");
    // SFX clip copied as-is.
    assert!(vq.audio_tracks.iter().flat_map(|t| &t.items).any(|it| it.essential.as_ref().is_some_and(|e| e.kind == AudioType::Sfx)));
    let sq = s.project.sequence(sq_id).unwrap();
    assert_eq!((sq.settings.width, sq.settings.height), (1080, 1080));
    assert!((sq.caption_tracks[0].style.margin - 0.14).abs() < 0.001, "square captions raised above platform UI");
    // Source untouched and still active.
    assert_eq!(s.project.sequence(source_id).unwrap(), &source_before, "source never modified");
    assert_eq!(s.state.active_sequence, Some(source_id));
    // One undo removes the whole generated set.
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.project.sequence(v_id).is_none() && s.project.sequence(sq_id).is_none(), "one undo removes both formats");
    assert_eq!(s.project.sequence(source_id).unwrap(), &source_before);
}

#[test]
fn variants_tight_and_calm_carry_measured_diff() {
    let (mut s, source_id) = session();
    assert!(s.execute("variants.propose", json!({})).is_err());
    let preview = s.execute("variants.propose", json!({"dryRun": true})).unwrap();
    let variants = preview["variants"].as_array().unwrap();
    for id in ["tight", "hookFirst", "calm"] {
        let v = variants.iter().find(|v| v["id"] == id).unwrap();
        assert_eq!(v["available"], json!(true), "{id} available: {v}");
        assert!(v["confidence"].as_f64().unwrap() <= 0.97);
    }
    let source_before = s.project.sequence(source_id).unwrap().clone();
    let source_dur = secs(source_before.duration());
    let result = s.execute("variants.propose", json!({"confirm": [{"id": "tight"}, {"id": "calm"}]})).unwrap();
    assert_eq!(result["generated"], json!(2), "{result}");
    let made = result["generatedVariants"].as_array().unwrap();
    let tight = &made[0];
    assert!(tight["durationAfterSeconds"].as_f64().unwrap() < source_dur, "tight is shorter: {tight}");
    assert!(tight["diff"].as_array().unwrap().iter().any(|d| d.as_str().unwrap().contains("filler")), "{tight}");
    let calm_id = ItemId(made[1]["sequence"].as_u64().unwrap());
    let calm = s.project.sequence(calm_id).unwrap();
    let sfx_clip = calm
        .audio_tracks
        .iter()
        .flat_map(|t| &t.items)
        .find(|it| it.essential.as_ref().is_some_and(|e| e.kind == AudioType::Sfx))
        .expect("sfx clip in calm variant");
    assert!((sfx_clip.gain_db - (-6.0)).abs() < 0.01, "calm lowers SFX by 6 dB: {}", sfx_clip.gain_db);
    assert!(made[1]["diff"].as_array().unwrap().iter().any(|d| d.as_str().unwrap().contains("lowered by 6 dB")), "{}", made[1]);
    // Source untouched (its SFX gain is still 0), still active.
    assert_eq!(s.project.sequence(source_id).unwrap(), &source_before);
    assert_eq!(s.state.active_sequence, Some(source_id));
    // One undo removes both variants.
    let tight_id = ItemId(tight["sequence"].as_u64().unwrap());
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.project.sequence(tight_id).is_none() && s.project.sequence(calm_id).is_none());
}

#[test]
fn variant_hook_first_moves_segment_to_front() {
    let (mut s, source_id) = session();
    let source_before = s.project.sequence(source_id).unwrap().clone();
    let result = s.execute("variants.propose", json!({"confirm": [{"id": "hookFirst"}]})).unwrap();
    assert_eq!(result["generated"], json!(1), "{result}");
    let made = &result["generatedVariants"][0];
    assert!(made["diff"].as_array().unwrap().iter().any(|d| d.as_str().unwrap().contains("تخيل")), "verbatim hook in diff: {made}");
    assert!(made["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("narrative order")), "{made}");
    let variant_id = ItemId(made["sequence"].as_u64().unwrap());
    let q = s.project.sequence(variant_id).unwrap();
    // Duration unchanged; the presenter track now opens on the hook segment
    // (source_in well past 0) and the original opening follows it.
    assert!((secs(q.duration()) - secs(source_before.duration())).abs() < 0.05, "duration unchanged");
    let first = q.video_tracks[0].items.iter().min_by_key(|it| it.start).expect("presenter pieces");
    assert_eq!(first.start, Tick::ZERO);
    assert!(secs(first.source_in) > 5.0, "opens on the hook segment, source_in {:.1}s", secs(first.source_in));
    let opening = q.video_tracks[0].items.iter().find(|it| it.source_in == Tick::ZERO).expect("original opening kept");
    assert!(opening.start > Tick::ZERO, "original opening follows the hook");
    assert_eq!(s.project.sequence(source_id).unwrap(), &source_before, "source never modified");
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.project.sequence(variant_id).is_none());
}

#[test]
fn assets_inventory_usage_duplicates_and_guard() {
    let (mut s, _source_id) = session();
    let result = s.execute("assets.list", json!({})).unwrap();
    let assets = result["assets"].as_array().unwrap();
    let by_name = |name: &str| assets.iter().find(|a| a["name"] == name).unwrap_or_else(|| panic!("asset {name} in {result}"));
    let presenter = by_name("presenter.mp4");
    assert_eq!(presenter["type"], json!("synthetic"));
    assert!(presenter["clipCount"].as_u64().unwrap() >= 2, "presenter used: {presenter}");
    assert_eq!(presenter["unused"], json!(false));
    let still = by_name("house.jpg");
    assert_eq!(still["type"], json!("image"));
    assert_eq!(still["status"], json!("missing"), "file does not exist: {still}");
    assert!(still["provenance"].as_str().unwrap().contains("licence not recorded"), "{still}");
    let sfx = by_name("SFX Whoosh — synthesized");
    assert_eq!(sfx["type"], json!("sfx"));
    assert!(sfx["provenance"].as_str().unwrap().contains("synthesized/original"), "{sfx}");
    assert_eq!(sfx["essentialTypesUsed"], json!(["sfx"]));
    let unused = by_name("unused-take.mp4");
    assert_eq!(unused["unused"], json!(true));
    let dup = by_name("broll copy.mp4");
    assert!(dup["duplicateOf"].as_u64().is_some(), "same path duplicate: {dup}");
    let music = by_name("background music.mp3");
    assert_eq!(music["musicGuard"], json!(true), "music-named asset flagged: {music}");
    let summary = &result["summary"];
    assert!(summary["unused"].as_u64().unwrap() >= 3, "{summary}");
    assert!(summary["missing"].as_u64().unwrap() >= 1, "{summary}");
    assert!(summary["duplicateGroups"].as_u64().unwrap() >= 1, "{summary}");
    assert_eq!(summary["musicFlagged"], json!(1));
    // Search + filters.
    let found = s.execute("assets.list", json!({"query": "whoosh"})).unwrap();
    assert_eq!(found["count"], json!(1), "{found}");
    let unused_only = s.execute("assets.list", json!({"unusedOnly": true})).unwrap();
    assert!(unused_only["assets"].as_array().unwrap().iter().all(|a| a["unused"] == json!(true)));
    assert!(s.execute("assets.list", json!({"type": "bogus"})).is_err());
}

#[test]
fn backbone_lists_and_applies_formats_and_variants() {
    let (mut s, source_id) = session();
    let inbox = s.execute("ai.proposals.list", json!({"sources": ["formats", "variants"]})).unwrap();
    let props = inbox["proposals"].as_array().unwrap();
    assert!(props.iter().any(|p| p["id"] == "formats:9:16" && p["operation"] == "multiFormat"), "{inbox}");
    assert!(props.iter().any(|p| p["id"] == "variants:tight" && p["operation"] == "alternativeEdit"), "{inbox}");
    assert!(props.iter().all(|p| p["confidence"].as_f64().unwrap() <= 0.97));
    // Assisted default: nothing auto-eligible without thresholds.
    assert!(props.iter().all(|p| p["auto"]["eligible"] == json!(false)), "{inbox}");
    let seqs_before = s.project.sequences().count();
    let applied =
        s.execute("ai.proposals.apply", json!({"sources": ["formats", "variants"], "accept": [{"id": "formats:9:16"}, {"id": "variants:calm"}]})).unwrap();
    assert_eq!(applied["applied"], json!(2), "{applied}");
    assert_eq!(s.project.sequences().count(), seqs_before + 2);
    assert_eq!(s.state.active_sequence, Some(source_id), "source stays active after backbone apply");
}

#[test]
fn music_guard_refuses_generation_and_excludes_backbone_proposals() {
    let (mut s, source_id) = session();
    // Add a music-typed clip to the source sequence.
    let music_item = s.project.items.values().find(|i| i.name == "background music.mp3").map(|i| i.id).unwrap();
    let rate = FrameRate::FPS_25;
    let mut proj = (*s.project).clone();
    let mut clip = proj
        .make_track_item(music_item, TrackKind::Audio, Tick::from_seconds_f64(20.0), TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(10.0)), rate)
        .unwrap();
    clip.essential = Some(EssentialSound::new(AudioType::Music));
    // Insert through an edit so the session project updates.
    let seq_id = source_id;
    s.edit("test: add music", move |p, _| {
        if let Some(q) = p.sequence_mut(seq_id) {
            q.audio_tracks[1].items.push(clip);
        }
        Ok(())
    })
    .unwrap();
    let preview = s.execute("formats.propose", json!({"dryRun": true})).unwrap();
    assert_eq!(preview["musicGuard"]["count"], json!(1), "{preview}");
    let err = s.execute("formats.propose", json!({"confirm": [{"format": "9:16"}]})).unwrap_err().to_string();
    assert!(err.contains("no-music guard"), "{err}");
    let err = s.execute("variants.propose", json!({"confirm": [{"id": "calm"}]})).unwrap_err().to_string();
    assert!(err.contains("no-music guard"), "{err}");
    // Backbone: sequence-wide format/variant proposals are excluded.
    let inbox = s.execute("ai.proposals.list", json!({"sources": ["formats", "variants"]})).unwrap();
    assert_eq!(inbox["count"], json!(0), "{inbox}");
    assert!(inbox["excludedCount"].as_u64().unwrap() >= 4, "{inbox}");
}
