use serde_json::json;

use super::*;
use crate::Session;
use crate::media_test_util::tmp_dir;
use filmcraft_project::ParamValue;

fn demo(dir: &str) -> Session {
    let mut s = Session::default();
    s.execute("file.openDemoProject", json!({})).unwrap();
    s.prefs_path = Some(tmp_dir(dir).join("prefs.json"));
    s.execute("playhead.set", json!({"seconds": 600})).unwrap();
    s
}

fn layer<'a>(built: &'a Built, name: &str) -> &'a EffectInstance {
    built
        .layers
        .iter()
        .find(|e| matches!(e.params.get("name").map(|p| &p.value), Some(ParamValue::Text(n)) if n == name))
        .unwrap_or_else(|| panic!("no layer {name}"))
}

fn text_of(e: &EffectInstance) -> String {
    match e.params.get("text").map(|p| &p.value) {
        Some(ParamValue::Text(t)) => t.clone(),
        _ => panic!("not a text layer"),
    }
}

fn float_of(e: &EffectInstance, param: &str) -> f64 {
    e.params.get(param).and_then(|p| p.value.as_f64()).unwrap_or_else(|| panic!("no float param {param}"))
}

fn vec2_of(e: &EffectInstance, param: &str) -> Vec2 {
    e.params.get(param).and_then(|p| p.value.as_vec2()).unwrap_or_else(|| panic!("no vec2 param {param}"))
}

#[test]
fn number_formatting_arabic_and_western() {
    assert_eq!(format_number(100_000.0, 0, Digits::ArabicIndic, true), "١٠٠٬٠٠٠");
    assert_eq!(format_number(100_000.0, 0, Digits::Western, true), "100,000");
    assert_eq!(format_number(1234.5, 1, Digits::ArabicIndic, true), "١٬٢٣٤٫٥");
    assert_eq!(format_number(1234.5, 2, Digits::Western, false), "1234.50");
    assert_eq!(format_number(75.0, 0, Digits::ArabicIndic, true), "٧٥");
    assert_eq!(format_number(-42.0, 0, Digits::ArabicIndic, true), "\u{2212}٤٢");
    assert_eq!(format_number(0.0, 0, Digits::ArabicIndic, true), "٠");
    // separators off: no grouping even for large values
    assert_eq!(format_number(2026.0, 0, Digits::ArabicIndic, false), "٢٠٢٦");
}

#[test]
fn spec_validation_refuses_bad_data() {
    assert!(parse_spec(&json!({"kind": "pie"})).is_err());
    assert!(parse_spec(&json!({"kind": "counter"})).is_err(), "counter without `to`");
    assert!(parse_spec(&json!({"kind": "ring"})).is_err(), "ring without `percent`");
    assert!(parse_spec(&json!({"kind": "bars", "items": []})).is_err());
    let seven: Vec<_> = (0..7).map(|i| json!({"label": format!("x{i}"), "value": i})).collect();
    assert!(parse_spec(&json!({"kind": "bars", "items": seven})).is_err(), "more than 6 bars");
    assert!(parse_spec(&json!({"kind": "bars", "items": [{"label": " ", "value": 1}]})).is_err(), "blank label");
    assert!(parse_spec(&json!({"kind": "bars", "items": [{"label": "a"}]})).is_err(), "missing value");
    assert!(parse_spec(&json!({"kind": "timeline", "items": [{"label": "a"}]})).is_err(), "missing year");
    // a text year is kept verbatim; a numeric year is formatted in the digit system
    let spec = parse_spec(&json!({"kind": "timeline", "items": [{"year": "٥٧١م", "label": "عام الفيل"}, {"year": 622, "label": "الهجرة"}]})).unwrap();
    assert_eq!(spec.milestones[0].0, "٥٧١م");
    assert_eq!(spec.milestones[1].0, "٦٢٢");
}

#[test]
fn counter_counts_to_the_exact_entered_value() {
    let spec = parse_spec(&json!({
        "kind": "counter", "title": "عدد المشتركين", "to": 100000, "suffix": "مشترك",
        "label": "شكرًا لكم", "source": "إحصائيات القناة"
    }))
    .unwrap();
    let built = build(&spec, (1920, 1080));
    let num = layer(&built, "Counter");
    assert_eq!(text_of(num), "١٠٠٬٠٠٠ مشترك", "settled text is the exact entered value");
    let keys = &num.params["text"].keyframes;
    assert!(keys.len() > 5 && keys.len() <= MAX_COUNT_STEPS + 1, "{} count steps", keys.len());
    assert_eq!(keys.last().unwrap().value, ParamValue::Text("١٠٠٬٠٠٠ مشترك".into()), "final keyframe exact");
    assert_eq!(keys.first().unwrap().value, ParamValue::Text("٠ مشترك".into()), "starts at `from`");
    // Arabic font, centred anchor (count-up does not drift sideways)
    assert_eq!(num.params["font"].value, ParamValue::Text(ARABIC_FONT.into()));
    assert_eq!(num.params["align"].value, ParamValue::Choice(1));
    assert_eq!(vec2_of(num, "position").x, 960.0);
    // source line rendered verbatim with its prefix
    assert!(final_texts(&built.layers).iter().any(|t| t == "المصدر: إحصائيات القناة"));
}

#[test]
fn bars_are_proportional_and_grow_left_in_rtl() {
    let spec = parse_spec(&json!({
        "kind": "bars", "title": "المشاهدات",
        "items": [{"label": "أ", "value": 100}, {"label": "ب", "value": 50}, {"label": "ج", "value": -25}]
    }))
    .unwrap();
    let built = build(&spec, (1920, 1080));
    let (b1, b2, b3) = (layer(&built, "Bar 1"), layer(&built, "Bar 2"), layer(&built, "Bar 3"));
    let (w1, w2, w3) = (vec2_of(b1, "size").x, vec2_of(b2, "size").x, vec2_of(b3, "size").x);
    assert!((w1 / w2 - 2.0).abs() < 0.01, "widths proportional: {w1} {w2}");
    assert!((w2 / w3 - 2.0).abs() < 0.01, "negative magnitude proportional: {w2} {w3}");
    // RTL: positive bars end left of their baseline edge; the negative bar grows right.
    let right_edge = |e: &EffectInstance| vec2_of(e, "position").x + vec2_of(e, "size").x / 2.0;
    let left_edge = |e: &EffectInstance| vec2_of(e, "position").x - vec2_of(e, "size").x / 2.0;
    assert!((right_edge(b1) - right_edge(b2)).abs() < 0.01, "positive bars share the zero baseline");
    assert!((left_edge(b3) - right_edge(b1)).abs() < 0.01, "negative bar starts at the same baseline, growing right");
    assert!(left_edge(b1) < right_edge(b1));
    // category labels anchored right; values exact
    assert_eq!(layer(&built, "Label 1").params["align"].value, ParamValue::Choice(2));
    assert_eq!(text_of(layer(&built, "Value 1")), "١٠٠");
    assert_eq!(text_of(layer(&built, "Value 3")), "\u{2212}٢٥");
    // growth keyframes: size starts near zero and settles at the proportional width
    let size_keys = &b1.params["size"].keyframes;
    let first_w = size_keys.first().unwrap().value.as_vec2().unwrap().x;
    assert!(first_w < w1 * 0.05, "bar grows from the baseline");
}

#[test]
fn timeline_rtl_starts_at_the_right_and_portrait_goes_vertical() {
    let spec = parse_spec(&json!({
        "kind": "timeline",
        "items": [{"year": "٥٧١م", "label": "عام الفيل"}, {"year": "٦١٠م", "label": "بدء الوحي"}, {"year": "٦٢٢م", "label": "الهجرة"}]
    }))
    .unwrap();
    let built = build(&spec, (1920, 1080));
    let xs: Vec<f64> = (1..=3).map(|i| vec2_of(layer(&built, &format!("Year {i}")), "position").x).collect();
    assert!(xs[0] > xs[1] && xs[1] > xs[2], "first milestone rightmost in RTL: {xs:?}");
    // portrait: auto orientation is vertical — milestones stack top to bottom
    let built = build(&spec, (1080, 1920));
    let ys: Vec<f64> = (1..=3).map(|i| vec2_of(layer(&built, &format!("Year {i}")), "position").y).collect();
    assert!(ys[0] < ys[1] && ys[1] < ys[2], "vertical timeline stacks downward: {ys:?}");
    // labels stay inside the frame width
    for i in 1..=3 {
        let x = vec2_of(layer(&built, &format!("Milestone {i}")), "position").x;
        assert!(x > 0.0 && x < 1080.0, "milestone {i} x={x}");
    }
}

#[test]
fn ring_sweeps_counter_clockwise_in_rtl_and_counter_stays_exact() {
    let spec = parse_spec(&json!({"kind": "ring", "percent": 75, "label": "نسبة الإنجاز"})).unwrap();
    let built = build(&spec, (1920, 1080));
    let arc = layer(&built, "Ring Progress");
    assert_eq!(float_of(arc, "arc_end"), -270.0, "75% counter-clockwise in RTL");
    assert_eq!(float_of(arc, "arc_inner"), 76.0);
    assert_eq!(text_of(layer(&built, "Percent")), "٧٥٪");
    // LTR sweeps clockwise
    let spec = parse_spec(&json!({"kind": "ring", "percent": 75, "rtl": false})).unwrap();
    let built = build(&spec, (1920, 1080));
    assert_eq!(float_of(layer(&built, "Ring Progress"), "arc_end"), 270.0);
    assert_eq!(text_of(layer(&built, "Percent")), "75%");
    // over 100: sweep clamps at one turn, counter still shows the entered value
    let spec = parse_spec(&json!({"kind": "ring", "percent": 150})).unwrap();
    let built = build(&spec, (1920, 1080));
    assert_eq!(float_of(layer(&built, "Ring Progress"), "arc_end"), -360.0);
    assert_eq!(text_of(layer(&built, "Percent")), "١٥٠٪");
}

#[test]
fn dry_run_places_nothing_and_apply_is_one_undo() {
    let mut s = demo("infographic");
    let undo_before = s.history.undo.len();
    let preview = s.execute("graphics.infographic", json!({"kind": "counter", "to": 500, "suffix": "مشترك", "dryRun": true})).unwrap();
    assert_eq!(preview["dryRun"], true);
    assert!(preview["finalTexts"].as_array().unwrap().iter().any(|t| t == "٥٠٠ مشترك"));
    assert_eq!(s.history.undo.len(), undo_before, "dryRun changes nothing");

    let r = s
        .execute("graphics.infographic", json!({"kind": "bars", "title": "المشاهدات", "items": [{"label": "أ", "value": 10}, {"label": "ب", "value": 20}]}))
        .unwrap();
    let clip = filmcraft_project::ClipId(r["clip"].as_u64().unwrap());
    assert!(s.active_sequence().unwrap().find_item(clip).is_some());
    assert_eq!(s.history.undo.len(), undo_before + 1, "apply is one undo step");
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.active_sequence().unwrap().find_item(clip).is_none(), "one undo removes the whole infographic");
}
