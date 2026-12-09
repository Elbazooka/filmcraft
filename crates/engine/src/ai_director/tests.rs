use super::*;
use filmcraft_project::{ClipId, ItemId};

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

fn fixture() -> (Vec<SentenceInfo>, Vec<ClipSpan>, Vec<String>) {
    let mut ws = Vec::new();
    ws.extend(words("عدد المشتركين وصل 45000 مشترك النهاردة.", 0.0));
    ws.extend(words("هنتكلم عن القاهرة وتاريخها الطويل.", 10.0));
    ws.extend(words("قال الحكيم العلم نور والجهل ظلام.", 20.0));
    ws.extend(words("خد بالك من النقطة دي كويس.", 30.0));
    let infos = sentence_infos(&ws);
    let keys = word_keys(&quote(&ws));
    let clips = vec![ClipSpan { clip: ClipId(7), name: "Presenter".into(), start: Tick::ZERO, end: Tick::from_seconds_f64(60.0), still: false, motion: false }];
    (infos, clips, keys)
}

#[test]
fn valid_model_proposals_pass_local_validation() {
    let (infos, clips, keys) = fixture();
    let reply = json!({"proposals": [
        {"kind": "infographicCounter", "sentence": 0, "evidence": "عدد المشتركين وصل 45000 مشترك النهاردة.", "reason": "milestone", "confidence": 0.99, "value": 45000, "suffix": "مشترك"},
        {"kind": "map", "sentence": 1, "evidence": "هنتكلم عن القاهرة وتاريخها الطويل.", "reason": "place", "confidence": 0.9, "place": "القاهرة"},
        {"kind": "quoteCard", "sentence": 2, "evidence": "قال الحكيم العلم نور والجهل ظلام.", "reason": "quote", "confidence": 0.85, "quote": "العلم نور والجهل ظلام"},
        {"kind": "punchIn", "sentence": 3, "evidence": "خد بالك من النقطة دي كويس.", "reason": "emphasis", "confidence": 0.8},
        {"kind": "shortsCandidate", "sentence": 3, "endSentence": 3, "evidence": "خد بالك من النقطة دي كويس.", "reason": "hook", "confidence": 0.7, "hook": "خد بالك من النقطة دي"}
    ]})
    .to_string();
    let (proposals, dropped) = parse_director_reply(&reply, &infos, &clips, &keys, 24).unwrap();
    assert!(dropped.is_empty(), "{dropped:?}");
    assert_eq!(proposals.len(), 5);
    let counter = proposals.iter().find(|p| p.kind == "infographicCounter").unwrap();
    assert_eq!(counter.payload["to"], json!(45000.0));
    assert!(counter.confidence <= 0.97, "model confidence capped");
    let quote_card = proposals.iter().find(|p| p.kind == "quoteCard").unwrap();
    assert_eq!(quote_card.payload["values"]["source"], json!(""), "source never invented");
    assert!(proposals.iter().all(|p| p.reasons.iter().any(|r| r.contains("model-estimated"))));
}

#[test]
fn invented_evidence_numbers_hooks_and_places_are_dropped() {
    let (infos, clips, keys) = fixture();
    let reply = json!({"proposals": [
        {"kind": "infographicCounter", "sentence": 0, "evidence": "وصلنا مليون مشترك", "reason": "x", "confidence": 0.9, "value": 1000000},
        {"kind": "infographicCounter", "sentence": 0, "evidence": "عدد المشتركين وصل 45000 مشترك النهاردة.", "reason": "x", "confidence": 0.9, "value": 99999},
        {"kind": "map", "sentence": 1, "evidence": "هنتكلم عن القاهرة وتاريخها الطويل.", "reason": "x", "confidence": 0.9, "place": "باريس"},
        {"kind": "shortsCandidate", "sentence": 3, "evidence": "خد بالك من النقطة دي كويس.", "reason": "x", "confidence": 0.9, "hook": "مش هتصدق اللي حصل"},
        {"kind": "quoteCard", "sentence": 2, "evidence": "قال الحكيم العلم نور والجهل ظلام.", "reason": "x", "confidence": 0.9, "quote": "العلم في الصغر كالنقش على الحجر"},
        {"kind": "lowerThird", "sentence": 1, "evidence": "هنتكلم عن القاهرة وتاريخها الطويل.", "reason": "x", "confidence": 0.9, "name": "أحمد سامي"}
    ]})
    .to_string();
    let (proposals, dropped) = parse_director_reply(&reply, &infos, &clips, &keys, 24).unwrap();
    assert!(proposals.is_empty(), "nothing invented may pass: {proposals:?}");
    assert_eq!(dropped.len(), 6, "{dropped:?}");
}

#[test]
fn invalid_json_rejects_the_whole_reply() {
    let (infos, clips, keys) = fixture();
    assert!(parse_director_reply("not json at all", &infos, &clips, &keys, 24).is_err());
    assert!(parse_director_reply("{\"nope\": []}", &infos, &clips, &keys, 24).is_err());
    // Markdown-fenced JSON is tolerated.
    let fenced = "```json\n{\"proposals\": []}\n```";
    assert!(parse_director_reply(fenced, &infos, &clips, &keys, 24).is_ok());
}

#[test]
fn sfx_suggestions_are_markers_and_music_is_refused() {
    let (infos, clips, keys) = fixture();
    let reply = json!({"proposals": [
        {"kind": "sfxSuggestion", "sentence": 3, "evidence": "خد بالك من النقطة دي كويس.", "reason": "tension", "confidence": 0.7, "sfxKind": "riser"},
        {"kind": "sfxSuggestion", "sentence": 3, "evidence": "خد بالك من النقطة دي كويس.", "reason": "x", "confidence": 0.7, "sfxKind": "music"}
    ]})
    .to_string();
    let (proposals, dropped) = parse_director_reply(&reply, &infos, &clips, &keys, 24).unwrap();
    assert_eq!(proposals.len(), 1);
    assert_eq!(proposals[0].command, "markers.add");
    assert_eq!(dropped.len(), 1);
}

#[test]
fn vision_reply_indices_are_checked_and_labelled() {
    let sent = vec![(0usize, 1.5f64, "A".to_string()), (1, 12.0, "B".to_string())];
    let reply = json!({"scenes": [
        {"index": 0, "description": "رجل يتحدث", "shotType": "medium", "people": 1, "continuityFlags": []},
        {"index": 1, "description": "نفس الرجل بقميص مختلف", "shotType": "medium", "people": 1,
         "continuityFlags": [{"kind": "clothingChange", "detail": "shirt colour changed", "severity": "medium"}]},
        {"index": 9, "description": "invented frame", "shotType": "wide"}
    ]})
    .to_string();
    let (scenes, dropped) = parse_vision_reply(&reply, &sent).unwrap();
    assert_eq!(scenes.len(), 2);
    assert_eq!(dropped.len(), 1);
    assert!(scenes.iter().all(|s| s["source"] == json!("model-generated")));
    assert_eq!(scenes[1]["continuityFlags"][0]["source"], json!("model-generated"));
    assert!(parse_vision_reply("garbage", &sent).is_err());
}
