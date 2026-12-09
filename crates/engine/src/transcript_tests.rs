use std::sync::Arc;

use serde_json::json;

use crate::Session;
use filmcraft_project::{ItemId, Transcript, Word};
use filmcraft_speech::FixedTranscriber;
use filmcraft_time::Tick;

/// The demo project with a fake transcriber whose transcript fits the first A1 clip's media:
/// "Hello um world." (Speaker 1), a 1.2 s pause, "Second speaker here." (Speaker 2).
fn session() -> (Session, ItemId, Tick) {
    let mut s = Session::default();
    s.execute("file.openDemoProject", json!({})).unwrap();
    let q = s.active_sequence().unwrap();
    let a = &q.audio_tracks[0].items[0];
    let (item, sin) = (a.item, a.source_in);
    let sec = |x: f64| sin + Tick::from_seconds_f64(x);
    let mut t = Transcript { language: "en".into(), ..Default::default() };
    for (text, a, b, sp) in
        [("Hello", 0.2, 0.5, 0), ("um", 0.6, 0.9, 0), ("world.", 1.0, 1.4, 0), ("Second", 2.6, 3.0, 1), ("speaker", 3.0, 3.5, 1), ("here.", 3.5, 4.0, 1)]
    {
        let mut w = Word::new(text, sec(a), sec(b));
        w.speaker = Some(sp);
        t.words.push(w);
    }
    t.normalize();
    s.transcriber = Some(Arc::new(FixedTranscriber { transcript: t, id: "fixed".into() }));
    let start = a_start(&s);
    (s, item, start)
}

fn a_start(s: &Session) -> Tick {
    s.active_sequence().unwrap().audio_tracks[0].items[0].start
}

fn words(s: &mut Session) -> Vec<String> {
    let r = s.execute("transcript.inspect", json!({})).unwrap();
    r["words"].as_array().unwrap().iter().map(|w| w["text"].as_str().unwrap().to_string()).collect()
}

#[test]
fn generate_inspect_search_and_rename() {
    let (mut s, item, start) = session();
    assert!(s.execute("transcript.select", json!({"from": 0})).is_err(), "disabled before transcribing");
    let r = s.execute("transcript.generate", json!({"items": [item.0]})).unwrap();
    assert_eq!(r["items"][0]["words"], 6, "{r}");
    assert_eq!(r["items"][0]["source"], "fixed");
    assert_eq!(s.project.transcripts[&item].words.len(), 6);

    let r = s.execute("transcript.inspect", json!({})).unwrap();
    assert_eq!(words(&mut s), ["Hello", "um", "world.", "Second", "speaker", "here."]);
    assert_eq!(r["words"][0]["start"].as_i64().unwrap(), (start + Tick::from_seconds_f64(0.2)).0, "mapped to sequence time");
    assert_eq!(r["paragraphs"].as_array().unwrap().len(), 2, "speaker change splits paragraphs: {}", r["paragraphs"]);
    assert_eq!(r["speakers"], json!(["Speaker 1", "Speaker 2"]));

    let r = s.execute("transcript.search", json!({"query": "second spea"})).unwrap();
    assert_eq!(r["matches"], json!([{"from": 3, "to": 4, "start": r["matches"][0]["start"], "end": r["matches"][0]["end"]}]));

    s.execute("transcript.renameSpeaker", json!({"speaker": "Speaker 2", "name": "Ann"})).unwrap();
    let r = s.execute("transcript.inspect", json!({})).unwrap();
    assert_eq!(r["words"][3]["speaker"], "Ann");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project.transcripts[&item].speakers[1].name, "Speaker 2");
    s.execute("transcript.renameSpeaker", json!({"speaker": 0, "item": item.0, "name": "Bo"})).unwrap();
    assert_eq!(s.project.transcripts[&item].speakers[0].name, "Bo");
    assert!(s.execute("transcript.renameSpeaker", json!({"speaker": "Nobody", "name": "X"})).is_err());

    // transcribing is one undo step
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.project.transcripts.is_empty());
}

#[test]
fn select_extract_and_lift_by_words() {
    let (mut s, item, _) = session();
    s.execute("transcript.generate", json!({"items": [item.0]})).unwrap();
    let rate = s.sequence_rate();
    let before = s.active_sequence().unwrap().duration();

    let r = s.execute("transcript.select", json!({"from": 3, "to": 5})).unwrap();
    let (a, b) = (Tick(r["start"].as_i64().unwrap()), Tick(r["end"].as_i64().unwrap()));
    let q = s.active_sequence().unwrap();
    assert_eq!(q.mark_in, Some(a));
    assert_eq!(q.mark_out, Some(b - rate.frame_duration()), "Out is the last frame inside");
    assert_eq!(rate.snap(a), a, "frame aligned");
    assert_eq!(s.playhead(), a);

    // Extract "um": the sequence gets shorter by the word's frames and the word is gone
    let r = s.execute("transcript.extract", json!({"from": 1})).unwrap();
    let cut = Tick(r["end"].as_i64().unwrap()) - Tick(r["start"].as_i64().unwrap());
    assert!(cut > Tick::ZERO);
    assert_eq!(s.active_sequence().unwrap().duration(), before - cut);
    assert!(!words(&mut s).contains(&"um".to_string()), "{:?}", words(&mut s));
    s.active_sequence().unwrap().check().unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().duration(), before);

    // Lift leaves a gap: same duration, word gone
    s.execute("transcript.lift", json!({"from": 1, "to": 1})).unwrap();
    assert_eq!(s.active_sequence().unwrap().duration(), before);
    assert_eq!(words(&mut s), ["Hello", "world.", "Second", "speaker", "here."]);
    assert!(s.execute("transcript.extract", json!({"from": 99})).is_err());
}

#[test]
fn remove_fillers_pauses_and_create_captions() {
    let (mut s, item, _) = session();
    s.execute("transcript.generate", json!({"items": [item.0]})).unwrap();
    let before = s.active_sequence().unwrap().duration();
    let r = s.execute("transcript.removeFillers", json!({})).unwrap();
    assert_eq!(r["removed"], 1, "{r}");
    assert!(!words(&mut s).contains(&"um".to_string()));
    let r = s.execute("transcript.removePauses", json!({"minSeconds": 1.0, "keepSeconds": 0.1})).unwrap();
    assert_eq!(r["removed"], 1, "{r}");
    let after = s.active_sequence().unwrap().duration();
    assert!(after < before - Tick::from_seconds_f64(1.0), "the pause and the filler are gone");
    assert_eq!(words(&mut s).len(), 5);
    s.active_sequence().unwrap().check().unwrap();

    let r = s.execute("transcript.createCaptions", json!({"maxChars": 32})).unwrap();
    assert_eq!(r["captions"], 2, "one caption per speaker: {r}");
    let q = s.active_sequence().unwrap();
    let tr = &q.caption_tracks[0];
    assert_eq!(tr.captions[0].text, "Hello world.");
    assert_eq!(tr.captions[1].speaker.as_deref(), Some("Speaker 2"));
    q.check().unwrap();
}

#[test]
fn set_delete_and_models() {
    let (mut s, item, _) = session();
    let t = json!({"language": "en", "words": [
        {"text": "b", "start": 2000, "end": 3000, "speaker": 1},
        {"text": "a", "start": 0, "end": 1000},
    ]});
    let r = s.execute("transcript.set", json!({"item": item.0, "transcript": t})).unwrap();
    assert_eq!(r["words"], 2);
    let tr = &s.project.transcripts[&item];
    assert_eq!(tr.words[0].text, "a", "normalized: sorted");
    assert_eq!(tr.speakers.len(), 2, "missing speaker labels added");
    assert_eq!(tr.source, "imported");
    assert!(s.execute("transcript.set", json!({"item": 999_999, "transcript": {}})).is_err());
    assert!(s.execute("transcript.set", json!({"item": item.0, "transcript": {"words": 3}})).is_err());

    // survives save/load
    let bytes = filmcraft_format::encode(&s.project, true);
    let back = filmcraft_format::decode(&bytes).unwrap();
    assert_eq!(back.project.transcripts[&item].words.len(), 2);

    s.execute("transcript.delete", json!({"items": [item.0]})).unwrap();
    assert!(s.project.transcripts.is_empty());
    assert!(s.execute("transcript.delete", json!({})).is_err());

    let m = s.execute("transcript.models", json!({})).unwrap();
    assert_eq!(m["available"], filmcraft_speech::available());
    assert!(m["models"].as_array().unwrap().iter().any(|x| x["id"] == "whisper-base"));
}

#[test]
fn generate_without_a_transcriber() {
    let (mut s, item, _) = session();
    s.transcriber = None;
    let e = s.execute("transcript.generate", json!({"items": [item.0], "model": "nope"})).unwrap_err().to_string();
    // a build without speech-to-text says that first: the command is disabled (#97)
    let why = if filmcraft_speech::available() { "unknown speech model" } else { "not available in this build" };
    assert!(e.contains(why), "{e}");
    if !filmcraft_speech::available() {
        assert!(!s.is_enabled("sequence.transcribe"), "Transcribe Sequence follows transcript.generate");
        let e = s.execute("transcript.generate", json!({"items": [item.0]})).unwrap_err().to_string();
        assert!(e.contains("whisper") && e.contains("not available"), "{e}");
        #[cfg(not(feature = "speech-download"))]
        assert!(s.execute("transcript.downloadModel", json!({})).unwrap_err().to_string().contains("not available"));
    }
    // defaults to the media of the open sequence's audio clips
    s.transcriber = Some(Arc::new(FixedTranscriber { transcript: Transcript::default(), id: "empty".into() }));
    assert!(s.is_enabled("sequence.transcribe"), "an installed recogniser enables Transcribe Sequence");
    let r = s.execute("transcript.generate", json!({})).unwrap();
    assert!(r["items"].as_array().unwrap().len() >= 2, "{r}");
}

#[test]
fn arabic_captions_carry_arabic_track_language() {
    let (mut s, item, _) = session();
    let sin = s.active_sequence().unwrap().audio_tracks[0].items[0].source_in;
    let sec = |x: f64| sin + Tick::from_seconds_f64(x);
    let mut t = Transcript { language: "ar".into(), ..Default::default() };
    for (text, a, b) in [("أهلا", 0.2, 0.6), ("بيكم؟", 0.7, 1.2), ("النهارده", 1.3, 1.9)] {
        t.words.push(Word::new(text, sec(a), sec(b)));
    }
    t.words[1].confidence = 0.42;
    t.normalize();
    s.execute("transcript.set", json!({"item": item.0, "transcript": serde_json::to_value(&t).unwrap()})).unwrap();
    let r = s.execute("transcript.createCaptions", json!({})).unwrap();
    assert_eq!(r["language"], "ar", "{r}");
    assert_eq!(r["uncertainWords"], 1, "low-confidence word reported, not corrected: {r}");
    assert_eq!(r["uncertain"][0]["text"], "بيكم؟");
    let tr = &s.active_sequence().unwrap().caption_tracks[0];
    assert_eq!(tr.language, "ar", "Arabic captions must not export as English");
    assert!(tr.captions.iter().any(|c| c.text.contains("أهلا")), "{:?}", tr.captions);
}

#[test]
fn set_word_text_corrects_and_marks_certain() {
    let (mut s, item, _) = session();
    s.execute("transcript.generate", json!({"items": [item.0]})).unwrap();
    // sequence-index addressing
    let r = s.execute("transcript.setWordText", json!({"from": 2, "text": "words."})).unwrap();
    assert_eq!(r["was"], "world.");
    assert_eq!(words(&mut s)[2], "words.");
    assert_eq!(s.project.transcripts[&item].words[2].confidence, 1.0);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(words(&mut s)[2], "world.", "one undo step");
    // stored-transcript addressing + validation
    s.execute("transcript.setWordText", json!({"item": item.0, "index": 0, "text": "Hallo"})).unwrap();
    assert_eq!(words(&mut s)[0], "Hallo");
    assert!(s.execute("transcript.setWordText", json!({"from": 99, "text": "x"})).is_err());
    assert!(s.execute("transcript.setWordText", json!({"from": 0, "text": "  "})).is_err());
    assert!(s.execute("transcript.setWordText", json!({"text": "x"})).is_err());
}

#[test]
fn arabic_fillers_preview_then_apply_keeps_review_words() {
    let (mut s, item, _) = session();
    let sin = s.active_sequence().unwrap().audio_tracks[0].items[0].source_in;
    let sec = |x: f64| sin + Tick::from_seconds_f64(x);
    let mut t = Transcript { language: "ar".into(), ..Default::default() };
    for (text, a, b) in [("آه", 0.2, 0.5), ("يعني", 0.6, 0.9), ("اممم", 1.0, 1.3), ("خلاص", 1.4, 1.8), ("كده", 1.9, 2.2)] {
        t.words.push(Word::new(text, sec(a), sec(b)));
    }
    t.normalize();
    s.execute("transcript.set", json!({"item": item.0, "transcript": serde_json::to_value(&t).unwrap()})).unwrap();
    let before = s.active_sequence().unwrap().duration();

    // Dry run: hits reported, nothing cut. آه/يعني/خلاص/كده review, اممم auto.
    let r = s.execute("transcript.removeFillers", json!({"dryRun": true})).unwrap();
    assert_eq!(r["language"], "ar", "{r}");
    assert_eq!((r["auto"].as_u64(), r["review"].as_u64(), r["removed"].as_u64()), (Some(1), Some(4), Some(0)), "{r}");
    assert_eq!(s.active_sequence().unwrap().duration(), before, "preview changes nothing");
    assert_eq!(words(&mut s).len(), 5);

    // Apply: only the hesitation goes; آه (yes) and the markers stay.
    let r = s.execute("transcript.removeFillers", json!({})).unwrap();
    assert_eq!(r["removed"], 1, "{r}");
    assert_eq!(r["reviewKept"], 4, "{r}");
    let w = words(&mut s);
    assert!(w.contains(&"آه".to_string()) && w.contains(&"يعني".to_string()) && !w.contains(&"اممم".to_string()), "{w:?}");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(words(&mut s).len(), 5, "one undo step");

    // Explicit per-hit confirmation removes exactly that review word (يعني at index 1).
    let r = s.execute("transcript.removeFillers", json!({"confirm": [{"from": 1, "to": 1}]})).unwrap();
    assert_eq!(r["removed"], 2, "auto + confirmed: {r}");
    let w = words(&mut s);
    assert!(!w.contains(&"يعني".to_string()) && w.contains(&"آه".to_string()), "{w:?}");
    s.execute("edit.undo", json!({})).unwrap();

    // Whole-tier confirmation removes review words too.
    let r = s.execute("transcript.removeFillers", json!({"includeReview": true})).unwrap();
    assert_eq!(r["removed"], 5, "{r}");
    assert_eq!(r["reviewKept"], 0);
}

#[test]
fn find_duplicates_preview_then_confirmed_removal_and_undo() {
    let (mut s, item, _) = session();
    let sin = s.active_sequence().unwrap().audio_tracks[0].items[0].source_in;
    let sec = |x: f64| sin + Tick::from_seconds_f64(x);
    let mut t = Transcript { language: "ar".into(), ..Default::default() };
    for (text, a, b) in
        [("رحنا", 0.2, 0.5), ("السوق", 0.6, 0.9), ("رحنا", 1.0, 1.3), ("السوق", 1.4, 1.7), ("واشترينا", 1.8, 2.2), ("خضار", 2.3, 2.7)]
    {
        t.words.push(Word::new(text, sec(a), sec(b)));
    }
    t.normalize();
    s.execute("transcript.set", json!({"item": item.0, "transcript": serde_json::to_value(&t).unwrap()})).unwrap();
    let before = s.active_sequence().unwrap().duration();

    // Preview (the default): candidate with Audio+Text+Context verification, nothing cut.
    let r = s.execute("transcript.findDuplicates", json!({})).unwrap();
    assert_eq!(r["dryRun"], true, "{r}");
    assert_eq!(r["removed"], 0);
    let cands = r["candidates"].as_array().unwrap();
    assert_eq!(cands.len(), 1, "{r}");
    let c = &cands[0];
    assert_eq!(c["kind"], "falseStart", "{c}");
    assert_eq!((c["first"]["from"].as_u64(), c["second"]["from"].as_u64()), (Some(0), Some(2)));
    assert!(c["confidence"].as_f64().unwrap() < 1.0, "never 100%: {c}");
    assert!(c["verification"]["text"]["score"].is_number());
    assert!(c["verification"]["audio"]["reason"].is_string());
    assert!(c["verification"]["context"]["score"].is_number());
    assert_eq!(s.active_sequence().unwrap().duration(), before, "preview changes nothing");
    assert_eq!(words(&mut s).len(), 6);

    // A candidate that is not acoustically verified is never removed on text alone.
    let entry = json!({"firstFrom": 0, "firstTo": 1, "secondFrom": 2, "secondTo": 3});
    if c["verification"]["audio"]["verified"] != true {
        assert_eq!(c["autoEligible"], false, "unverified audio demotes the candidate: {c}");
        assert!(s.execute("transcript.findDuplicates", json!({"confirm": [entry.clone()]})).is_err(), "needs force after review");
        assert_eq!(words(&mut s).len(), 6, "refusal changes nothing");
    }
    // Unknown candidates are refused, not guessed.
    assert!(s
        .execute("transcript.findDuplicates", json!({"confirm": [{"firstFrom": 0, "firstTo": 0, "secondFrom": 2, "secondTo": 2, "force": true}]}))
        .is_err());

    // Explicit acceptance (force = the human override if audio was unverifiable) removes the
    // first, abandoned occurrence and keeps the complete second one; one undo restores.
    let mut accepted = entry.clone();
    accepted["force"] = json!(true);
    let r = s.execute("transcript.findDuplicates", json!({"confirm": [accepted]})).unwrap();
    assert_eq!(r["accepted"], 1, "{r}");
    assert_eq!(words(&mut s), ["رحنا", "السوق", "واشترينا", "خضار"]);
    s.active_sequence().unwrap().check().unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(words(&mut s).len(), 6, "one undo step");
    assert_eq!(s.active_sequence().unwrap().duration(), before);
}

#[test]
fn kinetic_captions_preview_apply_undo_and_refusal() {
    let (mut s, item, _) = session();
    s.execute("transcript.generate", json!({ "items": [item.0] })).unwrap();
    let r = s.execute("transcript.createCaptions", json!({ "maxChars": 32 })).unwrap();
    assert_eq!(r["timedWords"], 6, "word timings carried into captions: {r}");
    // preview first: coverage reported, nothing applied
    let r = s.execute("captions.kinetic", json!({ "preset": "arabic-highlight", "dryRun": true })).unwrap();
    assert_eq!(r["dryRun"], true);
    assert_eq!(r["applied"], false);
    assert_eq!(r["canApply"], true, "{r}");
    assert_eq!(r["timedBlocks"], 2);
    assert_eq!(r["words"], 6);
    assert!(r["meanConfidence"].as_f64().unwrap() <= 0.97, "confidence never 100%");
    assert_eq!(s.active_sequence().unwrap().caption_tracks[0].style.kinetic.mode, filmcraft_project::KineticMode::Off);
    // apply: one undo step
    let r = s.execute("captions.kinetic", json!({ "preset": "shorts-highlight" })).unwrap();
    assert_eq!(r["applied"], true);
    let st = &s.active_sequence().unwrap().caption_tracks[0].style;
    assert_eq!(st.kinetic.mode, filmcraft_project::KineticMode::Highlight);
    assert_eq!(st.kinetic.safe_zone, filmcraft_project::CaptionSafeZone::Shorts);
    assert_eq!(st.font, "Noto Sans Arabic");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().caption_tracks[0].style.kinetic.mode, filmcraft_project::KineticMode::Off);
    // unknown preset/mode are clear errors
    assert!(s.execute("captions.kinetic", json!({ "preset": "nope" })).is_err());
    assert!(s.execute("captions.kinetic", json!({ "mode": "spin" })).is_err());
}

#[test]
fn kinetic_captions_refuse_a_track_without_word_timings() {
    let mut s = Session::default();
    s.execute("file.openDemoProject", json!({})).unwrap();
    s.execute("captions.newTrack", json!({})).unwrap();
    s.execute("captions.add", json!({ "text": "hand written", "seconds": 1.0 })).unwrap();
    let r = s.execute("captions.kinetic", json!({ "mode": "highlight", "dryRun": true })).unwrap();
    assert_eq!(r["canApply"], false, "{r}");
    assert!(r["reason"].as_str().unwrap().contains("transcript.createCaptions"), "{r}");
    let err = s.execute("captions.kinetic", json!({ "mode": "highlight" })).unwrap_err().to_string();
    assert!(err.contains("word timings"), "{err}");
    // turning kinetic off is always allowed
    let r = s.execute("captions.kinetic", json!({ "mode": "off" })).unwrap();
    assert_eq!(r["applied"], true);
}
