use serde_json::json;

use super::*;
use crate::Session;
use filmcraft_project::{ItemId, Transcript, Word};

/// Words at 0.5 s apiece starting at `at`, all confident unless marked.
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

fn kinds(props: &[Proposal]) -> Vec<&str> {
    props.iter().map(|p| p.kind).collect()
}

fn find<'a>(props: &'a [Proposal], kind: &str) -> &'a Proposal {
    props.iter().find(|p| p.kind == kind).unwrap_or_else(|| panic!("no {kind} in {:?}", kinds(props)))
}

#[test]
fn numbers_places_chapters_quotes_and_intros_become_proposals() {
    let mut ws = Vec::new();
    ws.extend(words("أولًا هنتكلم عن القاهرة.", 0.0));
    ws.extend(words("عدد المشتركين وصل ٤٥ ألف مشترك.", 10.0));
    ws.extend(words("ونسبة النجاح خمسة وسبعين في المية.", 20.0));
    ws.extend(words("قال الحكيم «العلم نور والجهل ظلام دامس» وخلص.", 30.0));
    ws.extend(words("معانا النهاردة أحمد سامي.", 40.0));
    let props = analyse(&ws, &[], None, 40);
    let ks = kinds(&props);
    for want in ["chapterTitle", "map", "infographicCounter", "infographicRing", "quoteCard", "lowerThird"] {
        assert!(ks.contains(&want), "missing {want} in {ks:?}");
    }
    let counter = find(&props, "infographicCounter");
    assert_eq!(counter.payload["to"], json!(45000.0), "٤٥ ألف exactly as spoken");
    assert_eq!(counter.payload["suffix"], json!("مشترك"));
    assert!(counter.evidence.contains("٤٥ ألف مشترك"), "evidence quotes the sentence: {}", counter.evidence);
    let ring = find(&props, "infographicRing");
    assert_eq!(ring.payload["percent"], json!(75.0), "خمسة وسبعين في المية");
    let map = find(&props, "map");
    assert_eq!(map.payload["pins"], json!(["القاهرة"]));
    assert_eq!(map.payload["highlight"], json!("EGY"));
    let quote = find(&props, "quoteCard");
    assert_eq!(quote.payload["values"]["quote"], json!("العلم نور والجهل ظلام دامس"), "exact transcript words, nothing added");
    assert_eq!(quote.payload["values"]["source"], json!(""), "source never invented");
    let lower = find(&props, "lowerThird");
    assert_eq!(lower.payload["values"]["name"], json!("أحمد سامي"));
    let chapter = find(&props, "chapterTitle");
    assert_eq!(chapter.payload["values"]["chapter"], json!("أولًا"));
    assert!(props.iter().all(|p| p.confidence <= MAX_CONFIDENCE && p.confidence > 0.0), "confidence capped, never 100%");
    assert!(props.windows(2).all(|w| w[0].start <= w[1].start), "time order");
    assert!(props.iter().all(|p| !p.id.is_empty() && !p.reasons.is_empty() && !p.evidence.is_empty()));
}

#[test]
fn labelled_numbers_in_one_sentence_become_bars() {
    let ws = words("القاهرة ٢٠ مليون والإسكندرية ٥ مليون.", 0.0);
    let props = analyse(&ws, &[], None, 40);
    let bars = find(&props, "infographicBars");
    let items = bars.payload["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["value"], json!(20_000_000.0));
    assert_eq!(items[1]["value"], json!(5_000_000.0));
    assert!(!kinds(&props).contains(&"infographicCounter"), "bars replace the individual counters");
}

#[test]
fn uncertain_words_never_trigger_proposals() {
    let mut ws = words("الرقم ٩٩٩ ألف جنيه والقاهرة بعيدة.", 0.0);
    for w in &mut ws {
        if w.text == "٩٩٩" || w.text == "والقاهرة" {
            w.confidence = 0.4;
        }
    }
    let props = analyse(&ws, &[], None, 40);
    assert!(!kinds(&props).contains(&"infographicCounter"), "uncertain number: {props:?}");
    assert!(!kinds(&props).contains(&"map"), "uncertain place: {props:?}");
    // A spelled-out number without multiplier/percent is not a statistic.
    let ws = words("عندي واحد صاحب واتنين إخوات.", 0.0);
    assert!(analyse(&ws, &[], None, 40).iter().all(|p| !p.kind.starts_with("infographic")));
}

#[test]
fn punch_and_static_stretch_proposals() {
    let clip = ClipSpan { clip: ClipId(7), name: "Presenter".into(), start: Tick::ZERO, end: Tick::from_seconds_f64(40.0), still: false, motion: false };
    let mut ws = words("خد بالك من النقطة دي؟", 2.0);
    // Fill the rest of the clip with plain narration so it counts as a static stretch.
    for i in 0..60 {
        let mut w = words("كلام", 6.0 + i as f64 * 0.5);
        ws.append(&mut w);
    }
    let props = analyse(&ws, &[clip], None, 40);
    let punch = find(&props, "punchIn");
    assert_eq!(punch.payload["confirm"][0]["clip"], json!(7));
    assert!(kinds(&props).contains(&"brollMarker"), "long presenter stretch flagged: {:?}", kinds(&props));
    let marker = find(&props, "brollMarker");
    assert_eq!(marker.command, "markers.add", "marker only, no imagery generated");

    let still = ClipSpan { clip: ClipId(8), name: "Scene".into(), start: Tick::ZERO, end: Tick::from_seconds_f64(30.0), still: true, motion: false };
    let props = analyse(&ws, &[still], None, 40);
    assert!(kinds(&props).contains(&"cameraDrift"), "long still gets drift: {:?}", kinds(&props));
}

#[test]
fn named_speaker_gets_a_lower_third_once() {
    let mut ws = words("أهلا بيكم في الحلقة.", 0.0);
    for w in &mut ws {
        w.speaker = Some("أحمد سامي".into());
    }
    let mut more = words("نكمل كلامنا عادي.", 10.0);
    for w in &mut more {
        w.speaker = Some("أحمد سامي".into());
    }
    ws.extend(more);
    let props = analyse(&ws, &[], None, 40);
    assert_eq!(props.iter().filter(|p| p.kind == "lowerThird").count(), 1);
    // Generic diarization labels are not names.
    for w in &mut ws {
        w.speaker = Some("Speaker 1".into());
    }
    assert!(analyse(&ws, &[], None, 40).iter().all(|p| p.kind != "lowerThird"));
}

/// Demo project + an Arabic transcript on the first audio clip's media.
fn session() -> (Session, ItemId) {
    let mut s = Session::default();
    s.execute("file.openDemoProject", json!({})).unwrap();
    let q = s.active_sequence().unwrap();
    let a = &q.audio_tracks[0].items[0];
    let (item, sin) = (a.item, a.source_in);
    let sec = |x: f64| sin + Tick::from_seconds_f64(x);
    let mut t = Transcript { language: "ar".into(), ..Default::default() };
    let script = "أولًا هنتكلم عن القاهرة. عدد المشتركين وصل ٤٥ ألف مشترك.";
    for (i, text) in script.split_whitespace().enumerate() {
        let mut w = Word::new(text, sec(i as f64 * 0.5), sec(i as f64 * 0.5 + 0.45));
        w.confidence = 0.95;
        t.words.push(w);
    }
    t.normalize();
    s.execute("transcript.set", json!({"item": item.0, "transcript": serde_json::to_value(&t).unwrap()})).unwrap();
    (s, item)
}

#[test]
fn propose_preview_accept_reject_and_grouped_undo() {
    let (mut s, _item) = session();
    // No preview, no apply (assisted mode).
    assert!(s.execute("director.propose", json!({})).is_err());
    let undo_before = s.history.undo.len();
    let r = s.execute("director.propose", json!({"dryRun": true})).unwrap();
    assert_eq!(r["engine"], json!("rule-based"));
    assert_eq!(s.history.undo.len(), undo_before, "preview changes nothing");
    let props = r["proposals"].as_array().unwrap();
    assert!(!props.is_empty(), "{r}");
    let counter = props.iter().find(|p| p["kind"] == "infographicCounter").expect("counter proposal");
    let chapter = props.iter().find(|p| p["kind"] == "chapterTitle").expect("chapter proposal");
    // Unknown id and non-editable edits refuse before anything changes.
    assert!(s.execute("director.propose", json!({"confirm": [{"id": "nope"}]})).is_err());
    assert!(
        s.execute("director.propose", json!({"confirm": [{"id": counter["id"], "edits": {"kind": "ring"}}]})).is_err(),
        "kind is not an editable field"
    );
    assert_eq!(s.history.undo.len(), undo_before);
    // Rejecting everything applies nothing.
    let r = s.execute("director.propose", json!({"confirm": []})).unwrap();
    assert_eq!(r["applied"], json!(0));
    assert_eq!(s.history.undo.len(), undo_before);
    // Accept two proposals (one with an edit): ONE grouped undo step.
    let clips_before: usize = s.active_sequence().unwrap().video_tracks.iter().map(|t| t.items.len()).sum();
    let r = s
        .execute(
            "director.propose",
            json!({"confirm": [
                {"id": counter["id"], "edits": {"title": "المشتركين"}},
                {"id": chapter["id"]},
            ]}),
        )
        .unwrap();
    assert_eq!(r["applied"], json!(2), "{r}");
    assert_eq!(s.history.undo.len(), undo_before + 1, "grouped into one undo step");
    let clips_after: usize = s.active_sequence().unwrap().video_tracks.iter().map(|t| t.items.len()).sum();
    assert_eq!(clips_after, clips_before + 2, "infographic + chapter title placed");
    s.execute("edit.undo", json!({})).unwrap();
    let clips_undone: usize = s.active_sequence().unwrap().video_tracks.iter().map(|t| t.items.len()).sum();
    assert_eq!(clips_undone, clips_before, "one undo removes both");
}
