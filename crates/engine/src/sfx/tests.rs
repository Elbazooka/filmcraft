use std::sync::Arc;

use serde_json::json;

use super::*;
use crate::Session;
use filmcraft_project::{ItemId, Transcript, Word};

/// Words at 0.5 s apiece starting at `at`, confident unless marked.
fn words(text: &str, at: f64) -> Vec<SeqWord> {
    text.split_whitespace()
        .enumerate()
        .map(|(i, t)| SeqWord {
            text: t.to_string(),
            start: Tick::from_seconds_f64(at + i as f64 * 0.5),
            end: Tick::from_seconds_f64(at + i as f64 * 0.5 + 0.45),
            clip: ClipId(1),
            item: ItemId(1),
            index: i,
            track: 0,
            speaker: None,
            confidence: 0.95,
        })
        .collect()
}

fn opts(intensity: Intensity) -> Opts {
    Opts { intensity, beds: true, transitions: true, emphasis: true, echo: true }
}

fn kinds(props: &[Proposal]) -> Vec<&str> {
    props.iter().map(|p| p.kind).collect()
}

#[test]
fn scenes_chapters_and_scary_lines_become_proposals() {
    let mut ws = Vec::new();
    ws.extend(words("أهلا بيكم في حلقة جديدة من القناة.", 0.0));
    // 2 s pause, then a dread line (جن + ظلام + صرخة).
    ws.extend(words("وفجأة سمعنا صرخة في الظلام وكان الجن واقف.", 8.0));
    ws.extend(words("وبعدين كملنا الحكاية عادي خالص.", 20.0));
    let chapters = vec![Moment { at: 30.0, label: "الفصل الثاني".into() }];
    let props = analyse(&ws, &[15.0], &chapters, &[], 40.0, opts(Intensity::Standard));
    let ks = kinds(&props);
    for want in ["bed", "whoosh", "riser", "hit", "heartbeat", "echo"] {
        assert!(ks.contains(&want), "missing {want} in {ks:?}");
    }
    // One bed per scene (cut at 15 s), crossfaded over the boundary.
    let beds: Vec<&Proposal> = props.iter().filter(|p| p.kind == "bed").collect();
    assert_eq!(beds.len(), 2, "{ks:?}");
    assert!(beds[0].end > 15.0 && beds[1].start < 15.0, "beds crossfade across the cut");
    // The first bed rises into, stops at, and returns after the scary line at 8 s.
    let stop = beds[0].automation.iter().find(|(_, db)| *db <= -30.0).expect("bed stops at the scary moment");
    assert!((stop.0 - 8.0).abs() < 0.01, "stop lands on the line: {stop:?}");
    assert!(beds[0].automation.iter().any(|(t, db)| *t < 8.0 && *db >= 4.0), "bed rises before the stop");
    // Chapter riser ends exactly on the marker; its hit starts there.
    let chapter_riser = props.iter().find(|p| p.kind == "riser" && (p.end - 30.0).abs() < 0.01).expect("chapter riser");
    assert!(chapter_riser.start < 30.0);
    assert!(props.iter().any(|p| p.kind == "hit" && (p.start - 30.0).abs() < 0.01));
    // Echo targets the narration clip and quotes the line as evidence.
    let echo = props.iter().find(|p| p.kind == "echo").unwrap();
    assert_eq!(echo.echo_clip, Some(ClipId(1)));
    assert!(echo.evidence.contains("الجن"), "evidence quotes the line: {}", echo.evidence);
    // No music, ever; confidence capped; licence stated on every sound.
    for p in &props {
        assert!(p.confidence <= MAX_CONFIDENCE && p.confidence > 0.0);
        if let Some(sound) = p.sound {
            assert!(sound.category().label() == "SFX" || sound.category().label() == "Ambience");
            assert!(sound.licence().contains("synthesized/original"));
        }
    }
    assert!(props.windows(2).all(|w| w[0].start <= w[1].start), "time order");
}

#[test]
fn uncertain_words_never_trigger_and_intensity_scales_density_and_level() {
    let mut ws = words("سمعنا صرخة في الظلام والجن ظهر.", 5.0);
    for w in &mut ws {
        w.confidence = 0.4;
    }
    let props = analyse(&ws, &[], &[], &[], 30.0, opts(Intensity::Intense));
    assert!(props.iter().all(|p| p.kind == "bed"), "uncertain scary words trigger nothing: {:?}", kinds(&props));

    // Whoosh density + stated level follow intensity.
    let calm = words("كلام هادي من غير أي حاجة.", 0.0);
    let cuts: Vec<f64> = (1..10).map(|i| i as f64 * 4.0).collect();
    let subtle = analyse(&calm, &cuts, &[], &[], 44.0, opts(Intensity::Subtle));
    let intense = analyse(&calm, &cuts, &[], &[], 44.0, opts(Intensity::Intense));
    let count = |ps: &[Proposal]| ps.iter().filter(|p| p.kind == "whoosh").count();
    assert!(count(&intense) > count(&subtle), "intense whooshes more: {} vs {}", count(&intense), count(&subtle));
    assert!(Intensity::Intense.target_rms("bed") > Intensity::Subtle.target_rms("bed"));
    assert!(Intensity::Subtle.duck_db(true) > Intensity::Intense.duck_db(true), "subtle ducks deeper");
}

#[test]
fn envelope_ducks_under_speech_and_follows_automation() {
    let speech = vec![(5.0, 9.0)];
    let automation = vec![(0.0, -24.0), (2.0, 0.0), (12.0, 0.0), (14.0, -24.0)];
    let kfs = envelope_keyframes(0.0, 14.0, -6.0, &automation, &speech, 10.0);
    let at = |t: f64| kfs.iter().min_by(|a, b| (a.0 - t).abs().partial_cmp(&(b.0 - t).abs()).unwrap()).map(|k| k.1).unwrap();
    assert!((at(0.0) - -30.0).abs() < 0.01, "fade-in offset applied");
    assert!((at(3.0) - -6.0).abs() < 0.01, "base level between automation points");
    assert!((at(7.0) - -16.0).abs() < 0.01, "ducked 10 dB under speech");
    assert!(kfs.windows(2).all(|w| w[0].0 < w[1].0), "keyframe times strictly increase");
}

/// 40 s narration clip + Arabic transcript with a scary line after a pause.
fn session() -> (Session, ClipId) {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name": "sfx", "audio": 2, "video": 1})).unwrap();
    let sr = 48_000u32;
    let samples: Vec<f32> = (0..40 * sr as usize)
        .flat_map(|i| {
            let v = 0.2 * (2.0 * std::f64::consts::PI * 130.0 * i as f64 / sr as f64).sin() as f32;
            [v, v]
        })
        .collect();
    let bytes: Arc<[u8]> = filmcraft_media::wav::write_wav16(&samples, 2, sr).into();
    let item = crate::commands::import_bytes(&mut s, "/narration.wav", bytes, None).unwrap();
    let r = s.execute("timeline.place", json!({"item": item.0, "audioTrack": "A1", "seconds": 0})).unwrap();
    let clip = ClipId(r["clips"][0].as_u64().unwrap());
    let mut t = Transcript { language: "ar".into(), ..Default::default() };
    let script: Vec<(&str, f64)> = vec![
        ("أهلا بيكم في حلقة جديدة.", 0.0),
        ("وفجأة سمعنا صرخة في الظلام وكان الجن واقف.", 8.0),
        ("وبعدين كملنا الحكاية عادي.", 20.0),
    ];
    for (text, at) in script {
        for (i, w) in text.split_whitespace().enumerate() {
            let mut word = Word::new(
                w,
                Tick::from_seconds_f64(at + i as f64 * 0.5),
                Tick::from_seconds_f64(at + i as f64 * 0.5 + 0.45),
            );
            word.confidence = 0.95;
            t.words.push(word);
        }
    }
    t.normalize();
    s.execute("transcript.set", json!({"item": item.0, "transcript": serde_json::to_value(&t).unwrap()})).unwrap();
    s.execute("edit.deselectAll", json!({})).unwrap();
    (s, clip)
}

#[test]
fn preview_confirm_apply_one_undo_with_ducking_and_echo() {
    let (mut s, narration) = session();
    // Assisted mode: default is preview; applying without confirm refuses.
    assert_eq!(s.execute("sfx.propose", json!({})).unwrap()["dryRun"], json!(true));
    assert!(s.execute("sfx.propose", json!({"dryRun": false})).is_err());
    let undo_before = s.history.undo.len();
    let r = s.execute("sfx.propose", json!({"dryRun": true, "intensity": "standard"})).unwrap();
    assert_eq!(s.history.undo.len(), undo_before, "preview changes nothing");
    assert!(r["note"].as_str().unwrap().contains("no music ever"), "{r}");
    let catalogue = r["catalogue"].as_array().unwrap();
    assert!(catalogue.iter().all(|e| e["category"] == "SFX" || e["category"] == "Ambience"));
    let props = r["proposals"].as_array().unwrap();
    let find = |kind: &str| props.iter().find(|p| p["kind"] == kind).unwrap_or_else(|| panic!("no {kind} in {props:?}"));
    let bed = find("bed").clone();
    let hit = find("hit").clone();
    let echo = find("echo").clone();
    assert!(bed["levelRelativeToNarrationDb"].as_f64().unwrap() < -10.0, "bed well under narration");
    assert_eq!(bed["licence"].as_str().map(|l| l.contains("synthesized/original")), Some(true));
    // Unknown id refuses before anything changes; rejecting all applies nothing.
    assert!(s.execute("sfx.propose", json!({"confirm": [{"id": "nope"}]})).is_err());
    assert_eq!(s.history.undo.len(), undo_before);
    let r = s.execute("sfx.propose", json!({"confirm": []})).unwrap();
    assert_eq!(r["applied"], json!(0));
    assert_eq!(s.history.undo.len(), undo_before);

    let audio_clips = |s: &Session| s.active_sequence().unwrap().audio_tracks.iter().map(|t| t.items.len()).sum::<usize>();
    let before = audio_clips(&s);
    let r = s
        .execute(
            "sfx.propose",
            json!({"intensity": "standard", "confirm": [{"id": bed["id"]}, {"id": hit["id"]}, {"id": echo["id"]}]}),
        )
        .unwrap();
    assert_eq!(r["applied"], json!(3), "{r}");
    assert_eq!(r["echoApplied"], json!(1));
    assert_eq!(s.history.undo.len(), undo_before + 1, "one grouped undo step");
    assert_eq!(audio_clips(&s), before + 2, "bed + hit placed");
    let seq = s.active_sequence().unwrap();
    let bed_track = seq.audio_tracks.iter().find(|t| t.name == "SFX Beds").expect("beds track created");
    let bed_clip = &bed_track.items[0];
    assert_eq!(bed_clip.essential.as_ref().map(|e| e.kind), Some(AudioType::Ambience));
    assert!(bed_clip.name.contains("synthesized"), "asset labelled synthesized: {}", bed_clip.name);
    let vol = bed_clip.effect("volume").and_then(|e| e.param("level")).expect("volume param");
    assert!(vol.keyframes.len() >= 4, "ducking/automation keyframes written: {}", vol.keyframes.len());
    let levels: Vec<f64> = vol.keyframes.iter().filter_map(|k| k.value.as_f64()).collect();
    let (min, max) = (levels.iter().fold(f64::MAX, |a, b| a.min(*b)), levels.iter().fold(f64::MIN, |a, b| a.max(*b)));
    assert!(max - min >= 10.0, "envelope moves (fade + stop + duck): {min}..{max}");
    let sfx_track = seq.audio_tracks.iter().find(|t| t.name == "SFX").expect("sfx track created");
    assert_eq!(sfx_track.items[0].essential.as_ref().map(|e| e.kind), Some(AudioType::Sfx));
    // Echo: keyframed Delay mix on the narration clip, dry voice untouched.
    let (_, narr) = seq.find_item(narration).unwrap();
    let mix = narr.effect("delay").and_then(|e| e.param("mix")).expect("delay mix");
    assert!(mix.keyframes.len() >= 3, "echo mix keyframed over the line");
    assert!(mix.keyframes.iter().filter_map(|k| k.value.as_f64()).any(|v| v > 20.0), "echo opens on the line");
    // One undo removes placements and echo together.
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(audio_clips(&s), before, "one undo removes placed SFX");
    let seq = s.active_sequence().unwrap();
    let (_, narr) = seq.find_item(narration).unwrap();
    assert!(narr.effect("delay").is_none(), "echo removed by the same undo");
}
