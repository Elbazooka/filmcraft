use serde_json::json;

use super::*;
use crate::Session;
use filmcraft_media::generators::GeneratorSource;
use filmcraft_media::{DemoScene, Generator, MediaSource};
use filmcraft_project::{ItemKind, Label, MediaClip, MediaRef, Project, SequenceSettings, TrackKind, Transcript, Word};
use filmcraft_time::{FrameRate, TimeRange};

/// Sentences at 0.45 s/word with a small breath between sentences.
fn script(sentences: &[&str]) -> Vec<SeqWord> {
    let mut out = Vec::new();
    let mut at = 0.0f64;
    for s in sentences {
        for text in s.split_whitespace() {
            out.push(SeqWord {
                text: text.to_string(),
                start: Tick::from_seconds_f64(at),
                end: Tick::from_seconds_f64(at + 0.42),
                clip: ClipId(1),
                item: ItemId(1),
                index: out.len(),
                track: 0,
                speaker: None,
                confidence: 0.95,
            });
            at += 0.45;
        }
        at += 0.35;
    }
    out
}

const PLAIN: &[&str] = &[
    "النهاردة هنتكلم عن موضوع مهم وهنشرحه خطوة خطوة بالراحة خالص.",
    "هنبدأ من الأول ونرتب الأفكار واحدة واحدة من غير استعجال.",
    "الموضوع ده ناس كتير سألت عنه في التعليقات الفترة اللي فاتت.",
    "هنحاول نبسطه على قد ما نقدر ونخليه واضح للكل.",
];

const HOOK_SEGMENT: &[&str] = &[
    "تخيل إنك تصحى تلاقي البيت بيولع لوحده؟",
    "ده حصل فعلا في قرية صغيرة والناس كلها شافت النار بعينيها إمم.",
    "الغريب إن النار كانت بتظهر في أوض مقفولة ومحدش عارف السبب.",
    "الشرطة جت وحققت والنيابة عاينت البيت بنفسها قدام الناس كلها.",
    "وفي النهاية البيت اتهد وفضل السؤال من غير إجابة لحد النهاردة.",
];

const DANGLING: &[&str] = &[
    "زي ما قلت قبل كده الموضوع ده خطير جدا ومحتاج تركيز كبير.",
    "وكمان النقطة دي مرتبطة باللي شرحته في أول الحلقة خالص.",
    "عشان كده لازم نكمل من نفس الحتة اللي وقفنا عندها امبارح.",
    "وبعدين هنشوف النتيجة بنفسنا في آخر المشهد ده على طول.",
    "وهو ده اللي كنت بقصده من أول كلامي في الحلقة دي.",
];

fn all_words() -> Vec<SeqWord> {
    let mut v: Vec<&str> = Vec::new();
    v.extend(PLAIN);
    v.extend(HOOK_SEGMENT);
    v.extend(DANGLING);
    script(&v)
}

#[test]
fn hook_segment_wins_and_dangling_opening_is_refused() {
    let words = all_words();
    let cands = analyse(&words, &Opts { target: 30.0, max: 8 });
    assert!(!cands.is_empty(), "candidates found");
    let best = cands.iter().max_by(|a, b| a.confidence.partial_cmp(&b.confidence).unwrap()).unwrap();
    assert!(best.evidence_open.starts_with("تخيل"), "hook segment wins: {}", best.evidence_open);
    assert!(best.reasons.iter().any(|r| r.contains("question")), "question hook reason: {:?}", best.reasons);
    assert!(best.reasons.iter().any(|r| r.contains("complete sentence")), "complete-thought reason");
    // No candidate may open on the dangling reference.
    assert!(
        cands.iter().all(|c| !c.evidence_open.starts_with("زي ما قلت")),
        "dangling opening refused: {:?}",
        cands.iter().map(|c| &c.evidence_open).collect::<Vec<_>>()
    );
    // Boundaries land on sentence starts/ends.
    let sents = sentences(&words);
    for c in &cands {
        assert!(sents.iter().any(|s| s.start == c.words.start), "start on a sentence boundary");
        assert!(sents.iter().any(|s| s.end == c.words.end), "end on a sentence boundary");
        assert!(c.confidence <= MAX_CONFIDENCE && c.confidence > 0.0, "confidence capped, never 100%");
        // Hook text is verbatim segment words, in order — never invented.
        let seg_text = quote(&words[c.words.clone()]);
        assert!(seg_text.starts_with(&c.hook), "hook «{}» verbatim from segment", c.hook);
    }
    // Cleanup is proposed (the إمم hesitation), not applied by analysis.
    assert!(best.filler_auto >= 1, "filler cleanup proposed: {}", best.filler_auto);
}

#[test]
fn weak_dangling_opening_is_scored_down() {
    // Same content, but the segment opens with «وكمان» instead of the hook.
    let mut v: Vec<&str> = vec!["وكمان تخيل إنك تصحى تلاقي البيت بيولع لوحده؟"];
    v.extend(&HOOK_SEGMENT[1..]);
    let weak = analyse(&script(&v), &Opts { target: 30.0, max: 8 });
    let strong = analyse(&script(HOOK_SEGMENT), &Opts { target: 30.0, max: 8 });
    let w = weak.iter().map(|c| c.confidence).fold(0.0f64, f64::max);
    let s = strong.iter().map(|c| c.confidence).fold(0.0f64, f64::max);
    assert!(s > w, "weak dangling opening scores below the clean hook: {s} vs {w}");
}

/// Session with one long presenter clip (1920×1080 generator) + Arabic transcript.
fn session() -> (Session, ItemId) {
    let rate = FrameRate::FPS_25;
    let dur = Tick::from_seconds_f64(180.0);
    let src = GeneratorSource::new(Generator::Demo(DemoScene::Aurora), 1920, 1080, rate, dur);
    let info = src.info().clone();
    let mut p = Project::new("shorts fixture");
    let clip = MediaClip {
        media: MediaRef::Generator(Generator::Demo(DemoScene::Aurora)),
        info,
        interpret: Default::default(),
        mark_in: None,
        mark_out: None,
        markers: vec![],
        offline: false,
        proxy: None,
        identity: None,
    };
    let item = p.add_item("presenter.mp4", Label::Iris, ItemKind::Media(Box::new(clip)), None);
    let seq = p.new_sequence("Main Edit", SequenceSettings { width: 1920, height: 1080, frame_rate: rate, ..Default::default() }, 2, 2, None);
    let range = TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(150.0));
    let mut v = p.make_track_item(item, TrackKind::Video, Tick::ZERO, range, rate).unwrap();
    for e in &mut v.effects {
        filmcraft_project::resolve_auto_points(e, (1920, 1080), (1920, 1080));
    }
    let a = p.make_track_item(item, TrackKind::Audio, Tick::ZERO, range, rate).unwrap();
    let q = p.sequence_mut(seq).unwrap();
    q.video_tracks[0].items.push(v);
    q.audio_tracks[0].items.push(a);

    let mut s = Session::default();
    s.project = std::sync::Arc::new(p);
    s.state.active_sequence = Some(seq);
    s.state.open_sequences = vec![seq];

    let words = all_words();
    let mut t = Transcript { language: "ar".into(), ..Default::default() };
    for w in &words {
        let mut word = Word::new(&w.text, w.start, w.end);
        word.confidence = w.confidence;
        t.words.push(word);
    }
    t.normalize();
    s.execute("transcript.set", json!({"item": item.0, "transcript": serde_json::to_value(&t).unwrap()})).unwrap();
    (s, seq)
}

#[test]
fn generate_makes_independent_vertical_short_and_one_undo_removes_it() {
    let (mut s, source_id) = session();
    // Assisted mode: no preview, no generation.
    assert!(s.execute("shorts.propose", json!({})).is_err());
    let preview = s.execute("shorts.propose", json!({"dryRun": true, "targetSeconds": 30})).unwrap();
    assert_eq!(preview["generated"], json!(0));
    let cands = preview["candidates"].as_array().unwrap();
    assert!(!cands.is_empty(), "candidates: {preview}");
    let best = cands.iter().max_by(|a, b| a["confidence"].as_f64().partial_cmp(&b["confidence"].as_f64()).unwrap()).unwrap();
    assert!(best["hook"].as_str().unwrap().starts_with("تخيل"), "verbatim hook: {best}");
    assert!(best["confidence"].as_f64().unwrap() <= 0.97);
    // Unknown id refuses the whole batch, generating nothing.
    let seqs_before = s.project.sequences().count();
    assert!(s.execute("shorts.propose", json!({"targetSeconds": 30, "confirm": [{"id": "nope"}]})).is_err());
    assert_eq!(s.project.sequences().count(), seqs_before);

    let source_before = s.project.sequence(source_id).unwrap().clone();
    let result = s.execute("shorts.propose", json!({"targetSeconds": 30, "confirm": [{"id": best["id"]}]})).unwrap();
    assert_eq!(result["generated"], json!(1), "{result}");
    let made = &result["generatedShorts"][0];
    assert_eq!(made["width"], json!(1080));
    assert_eq!(made["height"], json!(1920));
    let new_id = ItemId(made["sequence"].as_u64().unwrap());
    let q = s.project.sequence(new_id).unwrap();
    assert_eq!((q.settings.width, q.settings.height), (1080, 1920));
    // Kinetic captions with the shorts safe zone and word timings.
    assert_eq!(q.caption_tracks.len(), 1);
    let ct = &q.caption_tracks[0];
    assert_eq!(ct.language, "ar");
    assert_eq!(ct.style.kinetic.safe_zone, filmcraft_project::CaptionSafeZone::Shorts);
    assert!(!ct.captions.is_empty() && ct.captions.iter().any(|c| !c.words.is_empty()), "word-timed captions");
    // Reframe present: centre-crop fallback scale (face model absent in tests) or
    // Smart Reframe keyframes — either way Motion scale covers the 9:16 frame.
    let vclip = q.video_tracks.iter().flat_map(|t| &t.items).find(|it| it.graphic.is_none()).expect("presenter clip copied");
    let scale = vclip
        .effect("motion")
        .and_then(|m| m.params.get("scale"))
        .map(|p| match p.value {
            ParamValue::Float(f) => f,
            _ => 0.0,
        })
        .unwrap_or(0.0);
    assert!(scale > 120.0, "9:16 cover scale applied: {scale}");
    // Title card from the Arabic Shorts template.
    assert!(q.video_tracks.iter().flat_map(|t| &t.items).any(|it| it.graphic.is_some()), "shorts title template placed");
    // Source sequence untouched.
    assert_eq!(s.project.sequence(source_id).unwrap(), &source_before, "source never modified");
    // One undo removes the generated Short entirely.
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.project.sequence(new_id).is_none(), "one undo removes the Short");
    assert_eq!(s.project.sequence(source_id).unwrap(), &source_before);
}
