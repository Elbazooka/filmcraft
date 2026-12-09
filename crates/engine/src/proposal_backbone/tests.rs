use std::sync::Arc;

use serde_json::json;

use super::*;
use crate::Session;
use filmcraft_project::{AudioType, ClipId, EssentialSound, Transcript, Word};

/// 60 s narration (tone with a silent stretch at 28–34 s) + an Arabic
/// transcript that triggers director, pacing, SFX, filler and duplicate
/// proposals, with one uncertain word.
fn session() -> (Session, ClipId) {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name": "ai-studio", "audio": 2, "video": 1})).unwrap();
    let sr = 48_000u32;
    let samples: Vec<f32> = (0..60 * sr as usize)
        .flat_map(|i| {
            let t = i as f64 / sr as f64;
            let v = if (28.0..34.0).contains(&t) { 0.0 } else { 0.2 * (2.0 * std::f64::consts::PI * 130.0 * t).sin() as f32 };
            [v, v]
        })
        .collect();
    let bytes: Arc<[u8]> = filmcraft_media::wav::write_wav16(&samples, 2, sr).into();
    let item = crate::commands::import_bytes(&mut s, "/narration.wav", bytes, None).unwrap();
    let r = s.execute("timeline.place", json!({"item": item.0, "audioTrack": "A1", "seconds": 0})).unwrap();
    let clip = ClipId(r["clips"][0].as_u64().unwrap());

    let script: Vec<(&str, f64)> = vec![
        ("أولًا هنتكلم عن القاهرة.", 0.0),
        ("يعني بص يعني احنا يعني النهاردة يعني هنتكلم يعني عن موضوع مهم.", 3.0),
        ("عدد المشتركين وصل ٤٥ ألف مشترك.", 10.0),
        ("وفجأة سمعنا صرخة في الظلام وكان الجن واقف.", 14.0),
        ("نفس الجملة بتتكرر هنا.", 20.0),
        ("نفس الجملة بتتكرر هنا.", 23.0),
        ("إمم وبعدين كملنا الحكاية عادي خالص.", 35.0),
        ("ليه الحاجة دي بتحصل أصلًا؟ الإجابة ببساطة إن السبب معروف وواضح للكل.", 40.0),
    ];
    let mut t = Transcript { language: "ar".into(), ..Default::default() };
    for (text, at) in script {
        for (i, w) in text.split_whitespace().enumerate() {
            let mut word = Word::new(w, Tick::from_seconds_f64(at + i as f64 * 0.45), Tick::from_seconds_f64(at + i as f64 * 0.45 + 0.4));
            word.confidence = if w == "مهم." { 0.4 } else { 0.95 };
            t.words.push(word);
        }
    }
    t.normalize();
    s.execute("transcript.set", json!({"item": item.0, "transcript": serde_json::to_value(&t).unwrap()})).unwrap();
    s.execute("edit.deselectAll", json!({})).unwrap();
    (s, clip)
}

fn proposals(r: &Value) -> Vec<Value> {
    r["proposals"].as_array().cloned().unwrap_or_default()
}

#[test]
fn aggregation_assisted_default_reject_and_manual_apply() {
    let (mut s, _clip) = session();
    let undo_before = s.history.undo.len();
    let r = s.execute("ai.proposals.list", json!({"sources": ["director", "pacing", "sfx", "fillers", "duplicates"]})).unwrap();
    assert_eq!(r["mode"], json!("assisted"), "assisted is the default (§26)");
    assert_eq!(s.history.undo.len(), undo_before, "listing changes nothing");
    let props = proposals(&r);
    let sources: Vec<&str> = props.iter().filter_map(|p| p["sourceEngine"].as_str()).collect();
    for want in ["director", "pacing", "sfx", "fillers"] {
        assert!(sources.contains(&want), "missing {want} in {sources:?}");
    }
    for p in &props {
        assert!(p["confidence"].as_f64().unwrap() <= 0.97, "confidence capped (§29): {p}");
        assert_eq!(p["auto"]["eligible"], json!(false), "assisted never auto-applies: {p}");
        for key in ["id", "kind", "operation", "evidence", "reasons", "payloadCommand", "payload", "risk", "startTicks", "endTicks"] {
            assert!(!p[key].is_null(), "proposal missing {key}: {p}");
        }
    }
    // Reject one: it leaves the inbox and is counted, session-only.
    let victim = props[0]["id"].as_str().unwrap().to_string();
    s.execute("ai.proposals.reject", json!({"ids": [victim]})).unwrap();
    let r = s.execute("ai.proposals.list", json!({"sources": ["director", "pacing", "sfx", "fillers", "duplicates"]})).unwrap();
    assert_eq!(r["rejectedCount"], json!(1));
    assert!(proposals(&r).iter().all(|p| p["id"] != json!(victim)));
    // Applying a rejected or unknown id refuses before anything changes.
    assert!(s.execute("ai.proposals.apply", json!({"accept": [{"id": victim}]})).is_err());
    assert!(s.execute("ai.proposals.apply", json!({"accept": [{"id": "director:nope"}]})).is_err());
    assert_eq!(s.history.undo.len(), undo_before);
    // Manual accept of one director proposal: one grouped undo, undo restores.
    let director = proposals(&r).into_iter().find(|p| p["sourceEngine"] == json!("director")).expect("a director proposal");
    let clips_before: usize = s.active_sequence().unwrap().video_tracks.iter().map(|t| t.items.len()).sum();
    let applied = s.execute("ai.proposals.apply", json!({"accept": [{"id": director["id"]}]})).unwrap();
    assert_eq!(applied["applied"], json!(1), "{applied}");
    assert_eq!(s.history.undo.len(), undo_before + 1, "one grouped undo step");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.history.undo.len(), undo_before);
    let clips_after: usize = s.active_sequence().unwrap().video_tracks.iter().map(|t| t.items.len()).sum();
    assert_eq!(clips_after, clips_before, "undo restores the sequence");
}

#[test]
fn auto_thresholds_and_speech_deletion_hard_floor() {
    let (mut s, _clip) = session();
    // Even with every threshold at zero, speech deletions refuse (§32).
    s.execute(
        "ai.preferences.set",
        json!({
            "mode": "auto",
            "thresholds": {"director": 0.0, "sfx": 0.0, "pacingFix": 0.0, "silenceCut": 0.0, "duplicateSpeech": 0.0, "fillerReview": 0.0, "speechDeletion": 0.0},
        }),
    )
    .unwrap();
    let r = s.execute("ai.proposals.list", json!({"sources": ["pacing", "fillers", "duplicates"]})).unwrap();
    let speech: Vec<Value> = proposals(&r)
        .into_iter()
        .filter(|p| ["duplicateSpeech", "fillerReview", "speechDeletion"].contains(&p["operation"].as_str().unwrap_or_default()))
        .collect();
    assert!(!speech.is_empty(), "fixture produces speech-deletion proposals: {r}");
    for p in &speech {
        assert_eq!(p["auto"]["eligible"], json!(false), "hard floor: {p}");
        assert!(p["auto"]["reason"].as_str().unwrap().contains("hard floor"), "{p}");
    }
    let undo_before = s.history.undo.len();
    let words_before = crate::transcript::sequence_words(&s).len();
    let r = s.execute("ai.proposals.applyAuto", json!({"sources": ["fillers", "duplicates"]})).unwrap();
    assert_eq!(r["applied"], json!(0), "speech deletions never auto-apply: {r}");
    assert_eq!(s.history.undo.len(), undo_before);
    assert_eq!(crate::transcript::sequence_words(&s).len(), words_before, "no spoken word was deleted");
    // Non-deletion operations above their threshold do auto-apply, one undo.
    let r = s.execute("ai.proposals.applyAuto", json!({"sources": ["director", "sfx"]})).unwrap();
    assert!(r["applied"].as_u64().unwrap() > 0, "auto applies eligible proposals: {r}");
    assert_eq!(s.history.undo.len(), undo_before + 1, "auto batch is one grouped undo");
    // Back to assisted: applyAuto is a no-op with a stated reason.
    s.execute("ai.preferences.set", json!({"mode": "assisted"})).unwrap();
    let r = s.execute("ai.proposals.applyAuto", json!({"sources": ["director"]})).unwrap();
    assert_eq!(r["applied"], json!(0));
    assert!(r["reason"].as_str().unwrap().contains("assisted"), "{r}");
}

#[test]
fn silence_batch_proposal_from_selection() {
    let (mut s, clip) = session();
    s.state.selection = vec![clip];
    let r = s.execute("ai.proposals.list", json!({"sources": ["silence"]})).unwrap();
    let props = proposals(&r);
    assert_eq!(props.len(), 1, "one batch proposal for the selected clip: {r}");
    assert_eq!(props[0]["operation"], json!("silenceCut"));
    assert!(props[0]["evidence"].as_str().unwrap().contains("silence range"), "{r}");
    assert!(props[0]["confidence"].as_f64().unwrap() <= 0.97);
}

#[test]
fn music_guard_detection_and_exclusion() {
    assert!(looks_like_music_name("Ambient_Score.wav"));
    assert!(looks_like_music_name("موسيقى هادية"));
    assert!(!looks_like_music_name("musical chairs dialogue"), "token match, not substring");
    assert!(!looks_like_music_name("whoosh transition"));

    let (mut s, clip) = session();
    // An SFX clip that must not be flagged.
    let item = s.active_sequence().unwrap().audio_tracks[0].items[0].item;
    let placed = s.execute("timeline.place", json!({"item": item.0, "audioTrack": "A2", "seconds": 0})).unwrap();
    let sfx_clip = ClipId(placed["clips"][0].as_u64().unwrap());
    {
        let seq_id = s.state.active_sequence.unwrap();
        let project = Arc::make_mut(&mut s.project);
        let q = project.sequence_mut(seq_id).unwrap();
        q.audio_tracks[0].name = "Music".into();
        let narration = q.audio_tracks[0].items.iter_mut().find(|it| it.id == clip).unwrap();
        narration.name = "soundtrack song".into();
        narration.essential = Some(EssentialSound::new(AudioType::Music));
        let sfx = q.audio_tracks[1].items.iter_mut().find(|it| it.id == sfx_clip).unwrap();
        sfx.name = "whoosh".into();
        sfx.essential = Some(EssentialSound::new(AudioType::Sfx));
    }
    let r = s.execute("ai.musicGuard.check", json!({})).unwrap();
    assert_eq!(r["count"], json!(1), "only the music clip is flagged: {r}");
    let v = &r["violations"][0];
    assert_eq!(v["clip"], json!(clip.0));
    for basis in ["essentialType", "trackName", "clipName"] {
        assert!(v["basis"].as_array().unwrap().contains(&json!(basis)), "basis {basis}: {v}");
    }
    assert!(r["note"].as_str().unwrap().contains("not audio classification"), "honest detection limits: {r}");
    // Proposals overlapping the music clip are excluded, and cannot be applied.
    let r = s.execute("ai.proposals.list", json!({"sources": ["director", "sfx"]})).unwrap();
    assert!(r["excludedCount"].as_u64().unwrap() > 0, "overlapping proposals excluded: {r}");
    assert_eq!(r["musicGuard"]["count"], json!(1));
    let excluded_id = r["excludedByMusicGuard"][0]["id"].clone();
    assert!(s.execute("ai.proposals.apply", json!({"accept": [{"id": excluded_id}]})).is_err(), "excluded proposals refuse");
}

#[test]
fn preferences_persist_in_project_and_reset() {
    let (mut s, _clip) = session();
    let r = s
        .execute(
            "ai.preferences.set",
            json!({
                "mode": "auto",
                "thresholds": {"silenceCut": 0.9, "shorts": null},
                "preferences": {
                    "captionStyle": "arabic-highlight",
                    "sfxIntensity": "intense",
                    "silenceThresholdDb": -40.0,
                    "silenceMinSeconds": 0.5,
                    "silenceKeepSeconds": 0.2,
                    "kineticPreset": "arabic-pop",
                    "directorToggles": {"map": false},
                },
            }),
        )
        .unwrap();
    assert_eq!(r["mode"], json!("auto"));
    assert_eq!(r["thresholds"]["silenceCut"], json!(0.9));
    assert_eq!(r["preferences"]["sfxIntensity"], json!("intense"));
    assert_eq!(r["preferences"]["directorToggles"]["map"], json!(false));
    // Round-trip through the project file representation.
    let encoded = serde_json::to_value(&*s.project).unwrap();
    assert_eq!(encoded["settings"]["aiStudio"]["mode"], json!("auto"), "stored in the project file");
    let decoded: filmcraft_project::Project = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded.settings.ai_studio, s.project.settings.ai_studio);
    // Validation refuses nonsense without changing anything.
    assert!(s.execute("ai.preferences.set", json!({"mode": "yolo"})).is_err());
    assert!(s.execute("ai.preferences.set", json!({"thresholds": {"director": 1.5}})).is_err());
    assert!(s.execute("ai.preferences.set", json!({"preferences": {"kineticPreset": "nope"}})).is_err());
    // Reset returns to assisted defaults, as one undoable edit.
    let undo_before = s.history.undo.len();
    let r = s.execute("ai.preferences.reset", json!({})).unwrap();
    assert_eq!(r["mode"], json!("assisted"));
    assert_eq!(r["preferences"]["sfxIntensity"], json!("standard"));
    assert_eq!(s.history.undo.len(), undo_before + 1);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project.settings.ai_studio.mode, AiMode::Auto, "undo restores the pre-reset settings");
}

#[test]
fn inspector_aggregates_existing_engines_read_only() {
    let (mut s, clip) = session();
    s.execute("transcript.createCaptions", json!({})).unwrap();
    let undo_before = s.history.undo.len();
    let r = s.execute("ai.inspector", json!({"clip": clip.0, "sources": ["director", "pacing", "sfx", "fillers"]})).unwrap();
    assert_eq!(s.history.undo.len(), undo_before, "inspector is read-only");
    assert_eq!(r["target"]["type"], json!("clip"));
    assert_eq!(r["transcript"]["available"], json!(true), "{r}");
    assert!(r["transcript"]["uncertainWords"].as_u64().unwrap() >= 1, "uncertain word summarised: {r}");
    assert!(r["transcript"]["meanConfidence"].as_f64().unwrap() <= 0.97);
    assert_eq!(r["pacing"]["available"], json!(true));
    assert!(r["pacing"]["flags"].as_u64().unwrap() > 0, "pacing flags counted: {r}");
    assert_eq!(r["pendingProposals"]["available"], json!(true));
    assert!(r["pendingProposals"]["count"].as_u64().unwrap() > 0, "pending proposals touching the clip: {r}");
    assert_eq!(r["audio"]["available"], json!(true), "audio measured by the existing engine: {r}");
    assert!(r["violations"]["uncertainCaptionWords"].as_u64().unwrap() >= 1, "uncertain captions flagged: {r}");
    assert_eq!(r["violations"]["musicGuardCount"], json!(0));
    // Unknown clip refuses; sequence target works without a selection.
    assert!(s.execute("ai.inspector", json!({"clip": 999_999})).is_err());
    s.execute("edit.deselectAll", json!({})).unwrap();
    let r = s.execute("ai.inspector", json!({"includeProposals": false})).unwrap();
    assert_eq!(r["target"]["type"], json!("sequence"));
    assert_eq!(r["audio"]["available"], json!(false), "sequence audio is summarised, not invented: {r}");
}
