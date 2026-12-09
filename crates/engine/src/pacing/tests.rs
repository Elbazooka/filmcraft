use serde_json::json;

use super::*;
use crate::Session;
use filmcraft_project::{ClipId, ItemId, Transcript, Word};

/// Words at `step` s apiece starting at `at`, all confident.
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

fn kinds(r: &Report) -> Vec<&str> {
    r.flags.iter().map(|f| f.kind).collect()
}

/// Slow, pausy, filler-dense opening; a question answered very late; one long
/// static presenter clip; trailing silence.
fn bad_fixture() -> (Vec<SeqWord>, Vec<ClipSpan>) {
    let mut ws = Vec::new();
    // First word at 4s, slow speech, fillers, no emphasis in first 15s.
    ws.extend(words("يعني بص يعني احنا يعني النهاردة يعني هنتكلم يعني عن موضوع يعني مهم", 4.0, 1.1));
    // A question at ~20s…
    ws.extend(words("ليه الحاجة دي بتحصل أصلًا؟", 20.0, 0.5));
    // …plain narration with a 3.5s pause and a repeated phrase…
    ws.extend(words("الكلام بيكمل عادي هنا من غير أي حاجة", 23.0, 0.5));
    ws.extend(words("نفس الجملة بتتكرر هنا", 27.0, 0.5));
    ws.extend(words("نفس الجملة بتتكرر هنا", 30.0, 0.5));
    ws.extend(words("وبعدين كلام تاني خالص بيكمل", 37.0, 0.5)); // 3.5s+ pause before this
    // …answer marker only at 55s (open loop > 20s), then trailing silence to 70s.
    ws.extend(words("الإجابة ببساطة إن السبب معروف.", 55.0, 0.5));
    let clips = vec![ClipSpan { clip: ClipId(7), name: "Presenter".into(), start: Tick::ZERO, end: tick(70.0), still: false, motion: false }];
    (ws, clips)
}

#[test]
fn bad_pacing_flags_with_evidence() {
    let (ws, clips) = bad_fixture();
    let r = analyse(&ws, &clips, Opts::default());
    let ks = kinds(&r);
    for want in ["slowStart", "longPause", "fillerDensity", "repeatedContent", "overlongSegment", "openLoop", "abruptEnding"] {
        assert!(ks.contains(&want), "missing {want} in {ks:?}");
    }
    assert!(r.flags.iter().all(|f| f.confidence <= MAX_CONFIDENCE && f.confidence > 0.0), "confidence capped ≤0.97");
    assert!(r.flags.iter().all(|f| !f.evidence.is_empty() && !f.reasons.is_empty() && !f.fix_description.is_empty()));
    assert!(r.flags.windows(2).all(|w| w[0].start <= w[1].start), "time order");
    // Measured numbers, not invented ones.
    assert_eq!(r.summary["words"], json!(ws.len()));
    assert!(r.summary["longestPauseSeconds"].as_f64().unwrap() > 3.0, "{}", r.summary);
    assert_eq!(r.hook["first15"]["emphasisMoments"], json!(0));
    assert!(r.hook["score"].as_f64().unwrap() < 70.0);
    assert!(!r.segments.is_empty() && r.segments.iter().all(|s| s.score <= 98.0));
    assert!(r.open_loops.iter().any(|l| l["open"] == json!(true)), "{:?}", r.open_loops);
    // Fix mapping points at real commands.
    let pause = r.flags.iter().find(|f| f.kind == "longPause").unwrap();
    assert_eq!(pause.fix_command, "clip.removeSilence");
    let filler = r.flags.iter().find(|f| f.kind == "fillerDensity").unwrap();
    assert_eq!(filler.fix_command, "transcript.removeFillers");
    assert!(filler.fix_scope.contains("wherever they occur"), "scope stated: {}", filler.fix_scope);
}

#[test]
fn healthy_pacing_has_few_flags() {
    let mut ws = Vec::new();
    // Hook: question + number immediately, brisk speech, short clips (cuts), clean ending.
    ws.extend(words("ليه ٩٠ في المية من الناس بتغلط هنا؟", 0.2, 0.42));
    ws.extend(words("الإجابة لأن البداية دايمًا هي الأهم خالص.", 4.0, 0.42));
    let blocks = [
        "أول نقطة عن التخطيط قبل ما تبدأ أي شغل.",
        "تاني نقطة عن ترتيب الأفكار بشكل منطقي واضح.",
        "تالت نقطة عن مراجعة النتيجة قبل النشر دايمًا.",
        "رابع نقطة عن سماع رأي الجمهور وتطوير المحتوى.",
        "خامس نقطة عن الاستمرارية أهم من الكمال بكتير.",
        "سادس نقطة عن التعلم من كل تجربة تعدي عليك.",
    ];
    for (block, text) in blocks.iter().enumerate() {
        ws.extend(words(text, 8.0 + block as f64 * 4.4, 0.42));
    }
    ws.extend(words("وفي النهاية دي الخلاصة كاملة.", 35.2, 0.42));
    let clips: Vec<ClipSpan> = (0..5)
        .map(|i| ClipSpan {
            clip: ClipId(10 + i),
            name: format!("Shot {}", i + 1),
            start: tick(i as f64 * 7.6),
            end: tick((i + 1) as f64 * 7.6),
            still: false,
            motion: false,
        })
        .collect();
    let r = analyse(&ws, &clips, Opts::default());
    let serious: Vec<&str> = r.flags.iter().filter(|f| f.severity != "low").map(|f| f.kind).collect();
    assert!(serious.is_empty(), "healthy fixture flagged: {serious:?} ({:?})", r.flags.iter().map(|f| &f.evidence).collect::<Vec<_>>());
    assert!(r.hook["score"].as_f64().unwrap() >= 70.0, "hook {}", r.hook);
    assert!(r.summary["cutsPerMinute"].as_f64().unwrap() > 4.0);
}

/// Demo project + a slow Arabic transcript on the first audio clip's media.
fn session() -> Session {
    let mut s = Session::default();
    s.execute("file.openDemoProject", json!({})).unwrap();
    let q = s.active_sequence().unwrap();
    let a = &q.audio_tracks[0].items[0];
    let (item, sin) = (a.item, a.source_in);
    let mut t = Transcript { language: "ar".into(), ..Default::default() };
    // Slow filler-heavy opening with long pauses, spread over the demo clip.
    let script = "يعني بص يعني احنا يعني النهاردة يعني هنتكلم يعني عن موضوع يعني مهم يعني جدًا";
    for (i, text) in script.split_whitespace().enumerate() {
        let at = 3.0 + i as f64 * 1.6;
        let mut w = Word::new(text, sin + tick(at), sin + tick(at + 0.5));
        w.confidence = 0.95;
        t.words.push(w);
    }
    t.normalize();
    s.execute("transcript.set", json!({"item": item.0, "transcript": serde_json::to_value(&t).unwrap()})).unwrap();
    s
}

#[test]
fn analyze_preview_confirm_undo_and_unknown_refuses() {
    let mut s = session();
    assert!(s.execute("pacing.analyze", json!({})).is_err(), "no preview, no apply");
    let undo_before = s.history.undo.len();
    let r = s.execute("pacing.analyze", json!({"dryRun": true})).unwrap();
    assert_eq!(r["engine"], json!("rule-based"));
    assert_eq!(s.history.undo.len(), undo_before, "preview changes nothing");
    let flags = r["flags"].as_array().unwrap();
    assert!(!flags.is_empty(), "{r}");
    assert!(flags.iter().all(|f| f["confidence"].as_f64().unwrap() <= 0.97));
    // Unknown id refuses the whole batch before anything changes.
    assert!(s.execute("pacing.analyze", json!({"confirm": [{"id": "nope"}]})).is_err());
    assert_eq!(s.history.undo.len(), undo_before);
    // Rejecting everything applies nothing.
    let r = s.execute("pacing.analyze", json!({"confirm": []})).unwrap();
    assert_eq!(r["applied"], json!(0));
    assert_eq!(s.history.undo.len(), undo_before);
    // Accept one fix: exactly one grouped undo step, and undo restores.
    let fixable = flags.iter().find(|f| f["suggestedFix"]["command"] == json!("transcript.removePauses")).expect("a removePauses fix in the slow fixture");
    let r = s.execute("pacing.analyze", json!({"confirm": [{"id": fixable["id"]}]})).unwrap();
    assert_eq!(r["applied"], json!(1), "{r}");
    assert_eq!(s.history.undo.len(), undo_before + 1, "one grouped undo step");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.history.undo.len(), undo_before, "undo restores");
}
