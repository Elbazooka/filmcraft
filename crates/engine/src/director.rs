//! Director proposals (`director.propose`, spec §2-lite + §13, Slice G): a rule-based
//! "director" that reads the sequence transcript and proposes visual treatments —
//! infographics for spoken numbers, maps for gazetteer place names, punch-ins on
//! question/emphasis moments, lower thirds for speaker introductions, chapter titles
//! for transition phrases, quote cards for quoted speech, and camera-drift / B-roll
//! markers for long static stretches.
//!
//! This is deliberately NOT an LLM director: every proposal is a deterministic rule
//! over transcript evidence, quoted verbatim in the proposal so the user can judge it.
//! An LLM proposer is a future external-cost decision (spec §31) and is stated as such
//! in the dialog and docs — never faked here. Numbers and quotes are exactly as spoken
//! (never invented, religious text included); uncertain words (confidence < 0.60, §6)
//! never trigger a proposal on their own; confidence is capped at 0.97 (§29).
//!
//! Assisted mode is the only mode (§26): `director.propose {dryRun: true}` analyses and
//! changes nothing; applying needs an explicit per-proposal `confirm` list (accept),
//! optionally with `edits` merged into the proposal's command payload (only the fields
//! the proposal lists as editable). Rejected proposals are simply not confirmed.
//! Accepted proposals run their underlying commands (graphics.infographic, graphics.map,
//! clip.punchIn, clip.cameraDrift, graphics.template.apply, markers.add) and fold into
//! ONE grouped undo step; if any accepted proposal fails, everything applied in the
//! batch is rolled back and the error names the proposal. No music is ever proposed
//! or touched (§32).

use filmcraft_edit::transcript::{SeqWord, filler_match_key};
use filmcraft_media::MediaKind;
use filmcraft_project::ClipId;
use filmcraft_time::{TICKS_PER_SECOND, Tick};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, bool_p, has_seq};
use crate::graphic_templates::fold_undo;
use crate::maps::GAZETTEER;
use crate::{Result, Session};

const CMD: &str = "director.propose";
/// Hard confidence ceiling (§29: never 100% without evidence; rules are not evidence
/// of intent, only of a pattern match).
const MAX_CONFIDENCE: f64 = 0.97;
/// Uncertain transcript words never trigger proposals (§6).
const UNCERTAIN: f32 = 0.60;

fn secs(t: Tick) -> f64 {
    t.0 as f64 / TICKS_PER_SECOND as f64
}

/// One video clip on the timeline, as the director sees it.
#[derive(Clone, Debug)]
pub(crate) struct ClipSpan {
    pub clip: ClipId,
    pub name: String,
    pub start: Tick,
    pub end: Tick,
    pub still: bool,
    /// Animated Motion Position/Scale/Anchor already present (camera work exists).
    pub motion: bool,
}

/// One director proposal: evidence + the exact command that accepting would run.
#[derive(Clone, Debug)]
pub(crate) struct Proposal {
    pub id: String,
    pub kind: &'static str,
    pub start: Tick,
    pub end: Tick,
    pub evidence: String,
    pub confidence: f64,
    pub reasons: Vec<String>,
    pub command: &'static str,
    pub payload: Value,
    /// Payload fields the user may edit before accepting (merged shallowly).
    pub editable: Vec<&'static str>,
}

impl Proposal {
    pub(crate) fn json(&self) -> Value {
        json!({
            "id": self.id,
            "kind": self.kind,
            "start": secs(self.start),
            "end": secs(self.end),
            "startTicks": self.start.0,
            "endTicks": self.end.0,
            "evidence": self.evidence,
            "confidence": (self.confidence.min(MAX_CONFIDENCE) * 1000.0).round() / 1000.0,
            "reasons": self.reasons,
            "command": self.command,
            "payload": self.payload,
            "editable": self.editable,
        })
    }
}

// ---------------------------------------------------------------- text helpers

fn key(word: &str) -> String {
    filler_match_key(word)
}

fn keys(words: &[SeqWord]) -> Vec<String> {
    words.iter().map(|w| key(&w.text)).collect()
}

pub(crate) fn quote(words: &[SeqWord]) -> String {
    words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")
}

fn certain(w: &SeqWord) -> bool {
    w.confidence >= UNCERTAIN
}

fn avg_conf(words: &[SeqWord]) -> f64 {
    if words.is_empty() {
        return 0.0;
    }
    words.iter().map(|w| w.confidence as f64).sum::<f64>() / words.len() as f64
}

/// Scale a rule's base confidence by how sure the recogniser was about the evidence,
/// and cap it. Uncertain evidence words already prevented the proposal; this only
/// reflects the surrounding sentence.
fn conf(base: f64, evidence_words: &[SeqWord]) -> f64 {
    (base * (0.75 + 0.25 * avg_conf(evidence_words))).min(MAX_CONFIDENCE)
}

/// Sentence ranges over word indices: terminal punctuation, a >1.2 s gap, or a
/// speaker change ends a sentence.
pub(crate) fn sentences(words: &[SeqWord]) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0usize;
    for i in 0..words.len() {
        let w = &words[i];
        let terminal = w.text.trim_end().ends_with(['.', '؟', '?', '!', '…']);
        let gap = words.get(i + 1).is_some_and(|n| secs(n.start - w.end) > 1.2);
        let speaker_change = words.get(i + 1).is_some_and(|n| n.speaker != w.speaker);
        if terminal || gap || speaker_change || i + 1 == words.len() {
            out.push(start..i + 1);
            start = i + 1;
        }
    }
    out.into_iter().filter(|r| !r.is_empty()).collect()
}

fn sentence_of(sentences: &[std::ops::Range<usize>], idx: usize) -> std::ops::Range<usize> {
    sentences.iter().find(|r| r.contains(&idx)).cloned().unwrap_or(idx..idx + 1)
}

// ---------------------------------------------------------------- numbers

/// Parse a digit token exactly as spoken: Western or Arabic-Indic digits, thousands
/// separators (`,` / ٬) and decimal separators (`.` / ٫). Returns (value, decimals).
fn parse_digits(token: &str) -> Option<(f64, u32)> {
    let t = token.trim_matches(|c: char| !c.is_alphanumeric() && c != '.' && c != '٫');
    if t.is_empty() || !t.chars().any(|c| c.is_ascii_digit() || ('\u{660}'..='\u{669}').contains(&c)) {
        return None;
    }
    let mut norm = String::new();
    let mut decimals = 0u32;
    let mut seen_dot = false;
    for c in t.chars() {
        match c {
            '0'..='9' => {
                norm.push(c);
                if seen_dot {
                    decimals += 1;
                }
            }
            '\u{660}'..='\u{669}' => {
                norm.push(char::from_digit(c as u32 - 0x660, 10)?);
                if seen_dot {
                    decimals += 1;
                }
            }
            ',' | '\u{66c}' => {}
            '.' | '\u{66b}' => {
                if seen_dot {
                    return None;
                }
                seen_dot = true;
                norm.push('.');
            }
            _ => return None,
        }
    }
    norm.parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| (v, decimals))
}

/// Arabic number words (Egyptian + fusha forms), match-keyed. Only used when a
/// multiplier or percent follows, so «واحد» the pronoun never becomes a statistic.
fn number_word(k: &str) -> Option<f64> {
    Some(match k {
        "واحد" | "واحده" | "احد" => 1.0,
        "اتنين" | "اثنين" | "اثنان" | "تنين" => 2.0,
        "تلاته" | "ثلاثه" | "تلات" | "ثلاث" => 3.0,
        "اربعه" | "اربع" => 4.0,
        "خمسه" | "خمس" => 5.0,
        "سته" | "ست" => 6.0,
        "سبعه" | "سبع" => 7.0,
        "تمانيه" | "ثمانيه" | "تمان" | "ثمان" => 8.0,
        "تسعه" | "تسع" => 9.0,
        "عشره" | "عشر" => 10.0,
        "حداشر" | "احدعشر" => 11.0,
        "اتناشر" | "اثناعشر" => 12.0,
        "تلتاشر" | "ثلاثهعشر" => 13.0,
        "اربعتاشر" => 14.0,
        "خمستاشر" => 15.0,
        "ستاشر" => 16.0,
        "سبعتاشر" => 17.0,
        "تمنتاشر" | "ثمنتاشر" => 18.0,
        "تسعتاشر" => 19.0,
        "عشرين" | "عشرون" => 20.0,
        "تلاتين" | "ثلاثين" => 30.0,
        "اربعين" => 40.0,
        "خمسين" => 50.0,
        "ستين" => 60.0,
        "سبعين" => 70.0,
        "تمانين" | "ثمانين" => 80.0,
        "تسعين" => 90.0,
        "ميه" | "مائه" | "مايه" => 100.0,
        "ميتين" | "مائتين" => 200.0,
        "تلتميه" | "ثلاثمائه" => 300.0,
        "ربعمائه" | "اربعميه" => 400.0,
        "خمسمائه" | "خمسميه" => 500.0,
        "ستمائه" | "ستميه" => 600.0,
        "سبعمائه" | "سبعميه" => 700.0,
        "ثمانمائه" | "تمنميه" => 800.0,
        "تسعمائه" | "تسعميه" => 900.0,
        _ => return None,
    })
}

fn multiplier(k: &str) -> Option<f64> {
    Some(match k {
        "الف" | "الاف" => 1_000.0,
        "الفين" => 2_000.0,
        "مليون" | "ملايين" => 1_000_000.0,
        "مليار" | "مليارات" => 1_000_000_000.0,
        _ => return None,
    })
}

const STOPWORDS: &[&str] = &[
    "في", "من", "على", "الى", "إلى", "عن", "ان", "إن", "ما", "لا", "مش", "هو", "هي", "ده", "دي", "كده", "يعني", "بس", "او", "أو", "و", "ثم",
    "لما", "علشان", "عشان", "كان", "كانت", "يكون", "فيه", "فيها", "عليه", "عليها", "مع", "بعد", "قبل", "عند", "لدى", "ذو", "ذات", "كل",
    "اي", "أي", "ده", "ذلك", "تلك", "هذا", "هذه", "اللي", "التي", "الذي",
];

fn is_stopword(k: &str) -> bool {
    STOPWORDS.iter().any(|s| key(s) == k)
}

/// One spoken number found in the transcript.
struct SpokenNumber {
    range: std::ops::Range<usize>,
    value: f64,
    decimals: u32,
    percent: bool,
    /// Unit noun right after the number (exact transcript word), if any.
    unit: Option<String>,
    spelled: bool,
}

fn find_numbers(words: &[SeqWord], ks: &[String]) -> Vec<SpokenNumber> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < words.len() {
        if !certain(&words[i]) {
            i += 1;
            continue;
        }
        // Digit token, optionally scaled by a following multiplier word.
        if let Some((mut value, decimals)) = parse_digits(&words[i].text) {
            let mut end = i + 1;
            if end < words.len() && certain(&words[end]) {
                if let Some(m) = multiplier(&ks[end]) {
                    value *= m;
                    end += 1;
                }
            }
            let (percent, pend) = percent_after(words, ks, end);
            let unit = if percent { None } else { unit_after(words, ks, end) };
            out.push(SpokenNumber { range: i..end.max(pend), value, decimals, percent, unit, spelled: false });
            i = end.max(pend);
            continue;
        }
        // Spelled-out number: only with a multiplier or percent after it.
        if number_word(&ks[i]).is_some() {
            let mut total = 0.0f64;
            let mut j = i;
            while j < words.len() && certain(&words[j]) {
                let bare = ks[j].strip_prefix('و').unwrap_or(&ks[j]);
                if let Some(v) = number_word(&ks[j]).or_else(|| if j > i { number_word(bare) } else { None }) {
                    total += v;
                    j += 1;
                } else if ks[j] == "و" && j + 1 < words.len() && number_word(&ks[j + 1]).is_some() {
                    j += 1; // «خمسة وأربعين»: the و may be its own token
                } else {
                    break;
                }
            }
            if j < words.len() && certain(&words[j]) {
                if let Some(m) = multiplier(&ks[j]) {
                    // «ألفين» already carries its two; a bare multiplier after a
                    // spelled group scales the group («خمسة وأربعين ألف»).
                    let value = if total == 0.0 { m } else { total * m };
                    let end = j + 1;
                    let unit = unit_after(words, ks, end);
                    out.push(SpokenNumber { range: i..end, value, decimals: 0, percent: false, unit, spelled: true });
                    i = end;
                    continue;
                }
            }
            let (percent, pend) = percent_after(words, ks, j);
            if percent && total > 0.0 {
                out.push(SpokenNumber { range: i..pend, value: total, decimals: 0, percent: true, unit: None, spelled: true });
                i = pend;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// «في المية» / «بالمية» / «في المائة» / a trailing % or ٪ on the number token.
fn percent_after(words: &[SeqWord], ks: &[String], at: usize) -> (bool, usize) {
    if at > 0 && (words[at - 1].text.contains('%') || words[at - 1].text.contains('٪')) {
        return (true, at);
    }
    let get = |n: usize| ks.get(at + n).map(String::as_str).unwrap_or("");
    if matches!(get(0), "بالمية" | "بالميه" | "بالمائه" | "بالمئه") && certain(&words[at]) {
        return (true, at + 1);
    }
    if get(0) == "في" && matches!(get(1), "الميه" | "المائه" | "المئه") && words.get(at + 1).is_some_and(certain) {
        return (true, at + 2);
    }
    (false, at)
}

fn unit_after(words: &[SeqWord], ks: &[String], at: usize) -> Option<String> {
    let w = words.get(at)?;
    if !certain(w) || is_stopword(&ks[at]) || number_word(&ks[at]).is_some() || multiplier(&ks[at]).is_some() {
        return None;
    }
    if w.text.trim_end().ends_with(['.', '؟', '?', '!', '،', ',']) && w.text.chars().count() <= 2 {
        return None;
    }
    Some(w.text.trim_matches(|c: char| !c.is_alphanumeric()).to_string()).filter(|u| !u.is_empty())
}

// ---------------------------------------------------------------- proposers

fn propose_numbers(words: &[SeqWord], ks: &[String], sents: &[std::ops::Range<usize>], out: &mut Vec<Proposal>) {
    let numbers = find_numbers(words, ks);
    // Bars: one sentence with 2+ labelled numbers («القاهرة ٢٠ مليون والإسكندرية ٥ مليون»
    // style: a label word right before each number). Otherwise one counter/ring each.
    let mut consumed = vec![false; numbers.len()];
    for sent in sents {
        let in_sent: Vec<usize> = numbers.iter().enumerate().filter(|(_, n)| sent.contains(&n.range.start) && !n.percent).map(|(i, _)| i).collect();
        if in_sent.len() >= 2 {
            let items: Vec<Value> = in_sent
                .iter()
                .filter_map(|&ni| {
                    let n = &numbers[ni];
                    let label_idx = n.range.start.checked_sub(1)?;
                    if !sent.contains(&label_idx) || !certain(&words[label_idx]) || is_stopword(&ks[label_idx]) {
                        return None;
                    }
                    Some(json!({"label": words[label_idx].text.trim_matches(|c: char| !c.is_alphanumeric()), "value": n.value}))
                })
                .collect();
            if items.len() >= 2 && items.len() == in_sent.len() {
                for &ni in &in_sent {
                    consumed[ni] = true;
                }
                let ev = &words[sent.clone()];
                out.push(Proposal {
                    id: String::new(),
                    kind: "infographicBars",
                    start: words[sent.start].start,
                    end: words[sent.end - 1].end,
                    evidence: quote(ev),
                    confidence: conf(0.82, ev),
                    reasons: vec![format!("{} labelled numbers in one sentence — a bar chart shows the comparison exactly as spoken", items.len())],
                    command: "graphics.infographic",
                    payload: json!({
                        "kind": "bars", "items": items, "rtl": true, "digits": "arabic",
                        "seconds": 6, "source": quote(ev), "time": words[sent.start].start.0,
                    }),
                    editable: vec!["title", "items", "seconds", "source"],
                });
            }
        }
    }
    for (ni, n) in numbers.iter().enumerate() {
        if consumed[ni] {
            continue;
        }
        let sent = sentence_of(sents, n.range.start);
        let ev = &words[sent.clone()];
        let spoken = quote(&words[n.range.clone()]);
        let (kind, payload, reason) = if n.percent {
            (
                "infographicRing",
                json!({
                    "kind": "ring", "percent": n.value, "decimals": n.decimals, "rtl": true,
                    "digits": "arabic", "seconds": 5, "source": quote(ev),
                    "time": words[n.range.start].start.0,
                }),
                format!("percentage spoken: «{spoken}» — a ring shows it exactly as said"),
            )
        } else {
            (
                "infographicCounter",
                json!({
                    "kind": "counter", "from": 0, "to": n.value, "decimals": n.decimals,
                    "suffix": n.unit.clone().unwrap_or_default(), "rtl": true, "digits": "arabic",
                    "seconds": 5, "source": quote(ev), "time": words[n.range.start].start.0,
                }),
                format!(
                    "{} number spoken: «{spoken}»{} — a counter lands on the exact value",
                    if n.spelled { "spelled-out" } else { "digit" },
                    n.unit.as_ref().map(|u| format!(" with unit «{u}»")).unwrap_or_default()
                ),
            )
        };
        out.push(Proposal {
            id: String::new(),
            kind,
            start: words[n.range.start].start,
            end: words[n.range.end - 1].end,
            evidence: quote(ev),
            confidence: conf(if n.spelled { 0.8 } else { 0.9 }, ev),
            reasons: vec![reason],
            command: "graphics.infographic",
            payload,
            editable: vec!["title", "label", "to", "percent", "suffix", "seconds", "source"],
        });
    }
}

fn propose_places(words: &[SeqWord], ks: &[String], sents: &[std::ops::Range<usize>], out: &mut Vec<Proposal>) {
    // Longest gazetteer names first so «مدينة الكويت» wins over a shorter match.
    let mut places: Vec<(Vec<String>, &'static crate::maps::Place)> = GAZETTEER
        .iter()
        .flat_map(|p| [(p.name_ar, p), (p.name, p)])
        .map(|(name, p)| (name.split_whitespace().map(key).collect::<Vec<_>>(), p))
        .collect();
    places.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
    let mut last_seen: Vec<(&str, f64)> = Vec::new();
    let mut i = 0usize;
    while i < words.len() {
        if !certain(&words[i]) {
            i += 1;
            continue;
        }
        let mut matched = None;
        for (name_keys, place) in &places {
            let n = name_keys.len();
            if i + n <= words.len() && ks[i..i + n] == name_keys[..] && words[i..i + n].iter().all(certain) {
                matched = Some((n, *place));
                break;
            }
        }
        let Some((n, place)) = matched else {
            i += 1;
            continue;
        };
        let at = secs(words[i].start);
        let recent = last_seen.iter().any(|(name, t)| *name == place.name && at - t < 60.0);
        if !recent {
            last_seen.push((place.name, at));
            let sent = sentence_of(sents, i);
            let ev = &words[sent.clone()];
            // City names that are also country names (الجزائر، تونس، جيبوتي) or shared
            // by two countries (طرابلس) are honestly less certain.
            let ambiguous = matches!(place.name, "Algiers" | "Tunis" | "Djibouti" | "Tripoli");
            let mut reasons = vec![format!(
                "place name «{}» is in the Natural Earth gazetteer — a map pin shows where the narration is",
                quote(&words[i..i + n])
            )];
            if ambiguous {
                reasons.push("this name can also mean the country (or another city) — check the pin before accepting".into());
            }
            out.push(Proposal {
                id: String::new(),
                kind: "map",
                start: words[i].start,
                end: words[i + n - 1].end,
                evidence: quote(ev),
                confidence: conf(if ambiguous { 0.68 } else { 0.88 }, ev),
                reasons,
                command: "graphics.map",
                payload: json!({
                    "region": if place.country == "EGY" { "egypt" } else { "arab" },
                    "title": place.name_ar, "highlight": place.country,
                    "pins": [place.name_ar], "rtl": true, "seconds": 6,
                    "time": words[i].start.0,
                }),
                editable: vec!["title", "region", "highlight", "pins", "seconds"],
            });
        }
        i += n;
    }
}

const EMPHASIS_PHRASES: &[&[&str]] = &[
    &["خد", "بالك"],
    &["خلي", "بالك"],
    &["اسمع", "كده"],
    &["بص", "بقى"],
    &["اهم", "حاجه"],
    &["ركز", "معايا"],
    &["ركز", "كده"],
    &["انتبه"],
    &["تخيل"],
];

fn propose_punch(words: &[SeqWord], ks: &[String], sents: &[std::ops::Range<usize>], clips: &[ClipSpan], out: &mut Vec<Proposal>) {
    let mut accepted_at: Vec<f64> = Vec::new();
    for sent in sents {
        let last = &words[sent.end - 1];
        let question = last.text.trim_end().ends_with(['؟', '?']);
        let exclaim = last.text.trim_end().ends_with('!');
        let phrase_at = (sent.start..sent.end).find(|&i| {
            EMPHASIS_PHRASES.iter().any(|p| {
                let pk: Vec<String> = p.iter().map(|w| key(w)).collect();
                i + pk.len() <= sent.end && ks[i..i + pk.len()] == pk[..] && words[i..i + pk.len()].iter().all(certain)
            })
        });
        if !question && !exclaim && phrase_at.is_none() {
            continue;
        }
        let at_idx = phrase_at.unwrap_or(sent.end - 1);
        if !certain(&words[at_idx]) {
            continue;
        }
        let at = secs(words[at_idx].start);
        // Same pacing caps as clip.punchIn itself.
        if accepted_at.iter().any(|t| (t - at).abs() < 8.0) || accepted_at.iter().filter(|t| (*t - at).abs() < 60.0).count() >= 3 {
            continue;
        }
        let Some(clip) = clips.iter().find(|c| !c.still && words[at_idx].start >= c.start && words[at_idx].start < c.end) else {
            continue;
        };
        accepted_at.push(at);
        let ev = &words[sent.clone()];
        let why = if question {
            "rhetorical question"
        } else if exclaim {
            "exclamation"
        } else {
            "emphasis phrase"
        };
        out.push(Proposal {
            id: String::new(),
            kind: "punchIn",
            start: words[at_idx].start,
            end: words[at_idx].end,
            evidence: quote(ev),
            confidence: conf(0.78, ev),
            reasons: vec![format!("{why} at «{}» — a brief punch-in underlines the moment, then returns to baseline", words[at_idx].text)],
            command: "clip.punchIn",
            payload: json!({
                "clips": [clip.clip.0],
                "confirm": [{"clip": clip.clip.0, "time": at}],
            }),
            editable: vec!["zoomPercent", "anchor"],
        });
    }
}

const INTRO_PHRASES: &[&[&str]] = &[
    &["معانا", "النهارده"],
    &["معنا", "اليوم"],
    &["ضيفنا", "النهارده"],
    &["ضيفنا", "اليوم"],
    &["انا", "اسمي"],
    &["اسمي"],
    &["معاكم"],
    &["يقدمه"],
    &["تقديم"],
];

fn generic_speaker(name: &str) -> bool {
    let k = key(name);
    k.starts_with("speaker") || k.starts_with("المتحدث") || k.is_empty()
}

fn propose_lower_thirds(words: &[SeqWord], ks: &[String], sents: &[std::ops::Range<usize>], out: &mut Vec<Proposal>) {
    let mut shown: Vec<String> = Vec::new();
    // Named speaker's first appearance.
    let mut seen_speakers: Vec<String> = Vec::new();
    for (i, w) in words.iter().enumerate() {
        let Some(sp) = &w.speaker else { continue };
        if seen_speakers.contains(sp) {
            continue;
        }
        seen_speakers.push(sp.clone());
        if generic_speaker(sp) || !certain(w) || shown.contains(&key(sp)) {
            continue;
        }
        shown.push(key(sp));
        let sent = sentence_of(sents, i);
        let ev = &words[sent.clone()];
        out.push(Proposal {
            id: String::new(),
            kind: "lowerThird",
            start: w.start,
            end: w.end,
            evidence: quote(ev),
            confidence: conf(0.85, ev),
            reasons: vec![format!("named speaker «{sp}» first speaks here — a lower third introduces them (check the spelling)")],
            command: "graphics.template.apply",
            payload: json!({
                "template": "builtin:ar-lower-third",
                "values": {"name": sp, "role": ""},
                "time": w.start.0,
            }),
            editable: vec!["values"],
        });
    }
    // Spoken introductions: name = the words right after the intro phrase.
    for sent in sents {
        for i in sent.start..sent.end {
            let Some(phrase) = INTRO_PHRASES.iter().find(|p| {
                let pk: Vec<String> = p.iter().map(|w| key(w)).collect();
                i + pk.len() <= sent.end && ks[i..i + pk.len()] == pk[..] && words[i..i + pk.len()].iter().all(certain)
            }) else {
                continue;
            };
            let name_start = i + phrase.len();
            let mut name_words: Vec<String> = Vec::new();
            for j in name_start..sent.end.min(name_start + 3) {
                if !certain(&words[j]) || is_stopword(&ks[j]) {
                    break;
                }
                name_words.push(words[j].text.trim_matches(|c: char| !c.is_alphanumeric()).to_string());
                if words[j].text.trim_end().ends_with(['.', '،', ',', '؟', '?']) {
                    break;
                }
            }
            if name_words.is_empty() {
                continue;
            }
            let name = name_words.join(" ");
            if shown.contains(&key(&name)) {
                continue;
            }
            shown.push(key(&name));
            let ev = &words[sent.clone()];
            out.push(Proposal {
                id: String::new(),
                kind: "lowerThird",
                start: words[i].start,
                end: words[name_start + name_words.len() - 1].end,
                evidence: quote(ev),
                confidence: conf(0.66, ev),
                reasons: vec![format!(
                    "spoken introduction «{}» — the name «{name}» is taken from the next words; verify its spelling before accepting",
                    quote(&words[i..name_start])
                )],
                command: "graphics.template.apply",
                payload: json!({
                    "template": "builtin:ar-lower-third",
                    "values": {"name": name, "role": ""},
                    "time": words[i].start.0,
                }),
                editable: vec!["values"],
            });
        }
    }
}

const CHAPTER_PHRASES: &[&[&str]] = &[
    &["النقطه", "اللي", "بعدها"],
    &["نروح", "للنقطه"],
    &["خلينا", "نبدا"],
    &["نبدا", "ب"],
    &["اولا"],
    &["ثانيا"],
    &["ثالثا"],
    &["رابعا"],
    &["خامسا"],
    &["سادسا"],
    &["اخيرا"],
    &["في", "النهايه"],
    &["الفصل", "الاول"],
    &["الفصل", "الثاني"],
    &["الفصل", "الثالث"],
];

fn propose_chapters(words: &[SeqWord], ks: &[String], sents: &[std::ops::Range<usize>], out: &mut Vec<Proposal>) {
    for sent in sents {
        // Transition phrases count at the start of a sentence (allowing a leading و/طيب).
        let mut i = sent.start;
        if i < sent.end && matches!(ks[i].as_str(), "و" | "طيب" | "طب" | "يبقى") {
            i += 1;
        }
        let Some(phrase) = CHAPTER_PHRASES.iter().find(|p| {
            let pk: Vec<String> = p.iter().map(|w| key(w)).collect();
            i + pk.len() <= sent.end && ks[i..i + pk.len()] == pk[..] && words[i..i + pk.len()].iter().all(certain)
        }) else {
            continue;
        };
        let title_start = i + phrase.len();
        let title_words: Vec<String> = words[title_start..sent.end.min(title_start + 7)]
            .iter()
            .filter(|w| certain(w))
            .map(|w| w.text.trim_matches(|c: char| matches!(c, '.' | '،' | ',' | '؟' | '?' | '!')).to_string())
            .filter(|t| !t.is_empty())
            .collect();
        if title_words.is_empty() {
            continue;
        }
        let ev = &words[sent.clone()];
        let chapter = quote(&words[i..title_start]);
        let title = title_words.join(" ");
        out.push(Proposal {
            id: String::new(),
            kind: "chapterTitle",
            start: words[i].start,
            end: words[sent.end - 1].end,
            evidence: quote(ev),
            confidence: conf(0.8, ev),
            reasons: vec![format!("transition phrase «{chapter}» opens a new point — a chapter title marks it; the title text is the sentence's own words")],
            command: "graphics.template.apply",
            payload: json!({
                "template": "builtin:ar-chapter-title",
                "values": {"chapter": chapter, "title": title, "note": ""},
                "time": words[i].start.0,
            }),
            editable: vec!["values"],
        });
    }
}

fn propose_quotes(words: &[SeqWord], sents: &[std::ops::Range<usize>], out: &mut Vec<Proposal>) {
    let mut i = 0usize;
    while i < words.len() {
        if !words[i].text.contains('«') {
            i += 1;
            continue;
        }
        // Find the closing » within the same sentence.
        let sent = sentence_of(sents, i);
        let Some(close) = (i..sent.end).find(|&j| words[j].text.contains('»')) else {
            i += 1;
            continue;
        };
        let span = &words[i..=close];
        if span.len() >= 4 && span.iter().all(certain) {
            let text = quote(span).trim_matches(|c| c == '«' || c == '»').trim().to_string();
            let ev = &words[sent.clone()];
            out.push(Proposal {
                id: String::new(),
                kind: "quoteCard",
                start: words[i].start,
                end: words[close].end,
                evidence: quote(ev),
                confidence: conf(0.84, ev),
                reasons: vec![
                    "quoted speech in the transcript — the card shows the exact words as spoken, nothing added".into(),
                    "the source line is left empty: fill it from a verified source before publishing".into(),
                ],
                command: "graphics.template.apply",
                payload: json!({
                    "template": "builtin:ar-quote-dark",
                    "values": {"quote": text, "source": ""},
                    "time": words[i].start.0,
                }),
                editable: vec!["values"],
            });
        }
        i = close + 1;
    }
}

fn propose_static(words: &[SeqWord], clips: &[ClipSpan], existing: &[Proposal], out: &mut Vec<Proposal>) {
    for clip in clips {
        let dur = secs(clip.end - clip.start);
        if dur < 25.0 || clip.motion {
            continue;
        }
        // Speech through most of the clip, and no other proposal breaking it up.
        let spoken: Vec<&SeqWord> = words.iter().filter(|w| w.start >= clip.start && w.start < clip.end && certain(w)).collect();
        if spoken.len() < 20 {
            continue;
        }
        let covered = existing.iter().any(|p| p.start > clip.start + Tick::from_seconds_f64(5.0) && p.start < clip.end - Tick::from_seconds_f64(5.0));
        if covered {
            continue;
        }
        let mid = clip.start + Tick::from_seconds_f64(dur / 2.0);
        let near: Vec<SeqWord> = words.iter().filter(|w| (secs(w.start - mid)).abs() < 4.0).cloned().collect();
        if clip.still {
            out.push(Proposal {
                id: String::new(),
                kind: "cameraDrift",
                start: clip.start,
                end: clip.end,
                evidence: format!("«{}» is a still image held for {:.0}s under narration", clip.name, dur),
                confidence: 0.8,
                reasons: vec!["long static still — a slow Ken Burns drift keeps it alive without inventing imagery".into()],
                command: "clip.cameraDrift",
                payload: json!({"clips": [clip.clip.0], "preset": "auto"}),
                editable: vec!["preset", "zoomPercent", "panPercent"],
            });
        } else {
            out.push(Proposal {
                id: String::new(),
                kind: "brollMarker",
                start: mid,
                end: mid,
                evidence: if near.is_empty() { format!("«{}» runs {:.0}s with no visual change proposed", clip.name, dur) } else { quote(&near) },
                confidence: 0.62,
                reasons: vec![
                    format!("presenter clip «{}» runs {:.0}s uninterrupted — a marker flags where B-roll would help (marker only, no imagery generated)", clip.name, dur),
                ],
                command: "markers.add",
                payload: json!({
                    "time": mid.0,
                    "name": "B-Roll؟",
                    "comment": format!("Director (rule-based): long static stretch in «{}» — consider B-roll here. Evidence: {}", clip.name, quote(&near)),
                }),
                editable: vec!["name", "comment"],
            });
        }
    }
}

/// The whole rule-based analysis. Pure over words + clip spans, so fixtures test it
/// without a session.
pub(crate) fn analyse(words: &[SeqWord], clips: &[ClipSpan], types: Option<&[String]>, max: usize) -> Vec<Proposal> {
    let ks = keys(words);
    let sents = sentences(words);
    let mut out: Vec<Proposal> = Vec::new();
    propose_numbers(words, &ks, &sents, &mut out);
    propose_places(words, &ks, &sents, &mut out);
    propose_chapters(words, &ks, &sents, &mut out);
    propose_quotes(words, &sents, &mut out);
    propose_lower_thirds(words, &ks, &sents, &mut out);
    propose_punch(words, &ks, &sents, clips, &mut out);
    let existing = out.clone();
    propose_static(words, clips, &existing, &mut out);
    if let Some(types) = types {
        out.retain(|p| types.iter().any(|t| t == p.kind));
    }
    out.sort_by(|a, b| a.start.cmp(&b.start).then(a.kind.cmp(b.kind)));
    out.truncate(max);
    for (i, p) in out.iter_mut().enumerate() {
        p.id = format!("{}-{}-{}", p.kind, p.start.0, i);
        p.confidence = p.confidence.min(MAX_CONFIDENCE);
    }
    out
}

pub(crate) fn clip_spans(s: &Session) -> Vec<ClipSpan> {
    let Some(q) = s.active_sequence() else { return Vec::new() };
    let mut out = Vec::new();
    for track in &q.video_tracks {
        if track.locked {
            continue;
        }
        for it in &track.items {
            if !it.enabled {
                continue;
            }
            let Some((_, media, _)) = s.project.resolve_media(it.item) else { continue };
            if media.info.video.is_none() {
                continue;
            }
            let motion = it.effect("motion");
            let animated = |id: &str| motion.and_then(|m| m.param(id)).is_some_and(filmcraft_project::Param::is_animated);
            out.push(ClipSpan {
                clip: it.id,
                name: it.name.clone(),
                start: it.start,
                end: it.start + it.duration,
                still: media.info.kind == MediaKind::Still,
                motion: animated("position") || animated("scale") || animated("scale_width") || animated("anchor"),
            });
        }
    }
    out
}

fn propose(s: &mut Session, p: &Value) -> Result<Value> {
    let dry_run = bool_p(p, "dryRun").unwrap_or(false);
    let confirm = p.get("confirm").and_then(Value::as_array).cloned();
    if !dry_run && confirm.is_none() {
        return Err(bad(CMD, "preview with `dryRun: true` first, then apply accepted proposals via `confirm` (assisted mode: nothing auto-applies)"));
    }
    let types: Option<Vec<String>> = p
        .get("types")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect());
    let max = p.get("maxProposals").and_then(Value::as_u64).map(|n| (n as usize).clamp(1, 200)).unwrap_or(40);
    let words = crate::transcript::sequence_words(s);
    if words.is_empty() {
        return Err(bad(CMD, "the sequence has no transcript; transcribe first so proposals can cite the spoken words"));
    }
    let clips = clip_spans(s);
    let proposals = analyse(&words, &clips, types.as_deref(), max);

    let mut applied: Vec<Value> = Vec::new();
    if let Some(confirm) = &confirm {
        // Resolve every confirm first: an unknown id or a non-editable edit refuses
        // the whole batch before anything changes.
        let mut batch: Vec<(&Proposal, Value)> = Vec::new();
        for entry in confirm {
            let id = entry.get("id").and_then(Value::as_str).ok_or_else(|| bad(CMD, "`confirm` entries need an `id`"))?;
            let Some(prop) = proposals.iter().find(|pr| pr.id == id) else {
                return Err(bad(CMD, format!("no proposal `{id}` in the current analysis; preview again and confirm from the current proposals")));
            };
            let mut payload = prop.payload.clone();
            if let Some(edits) = entry.get("edits") {
                let edits = edits.as_object().ok_or_else(|| bad(CMD, "`edits` must be an object of payload fields"))?;
                for (k, v) in edits {
                    if !prop.editable.contains(&k.as_str()) {
                        return Err(bad(
                            CMD,
                            format!("proposal `{id}` does not allow editing `{k}` (editable: {})", prop.editable.join(", ")),
                        ));
                    }
                    payload[k] = v.clone();
                }
            }
            if !batch.iter().any(|(pr, _)| pr.id == prop.id) {
                batch.push((prop, payload));
            }
        }
        if !batch.is_empty() {
            let before = s.history.undo.len();
            for (prop, payload) in &batch {
                match s.execute(prop.command, payload.clone()) {
                    Ok(result) => applied.push(json!({"id": prop.id, "kind": prop.kind, "command": prop.command, "result": result})),
                    Err(e) => {
                        // Roll the whole batch back: one grouped undo, then undo it.
                        fold_undo(s, before, "Director: Apply Proposals");
                        if s.history.undo.len() > before {
                            let _ = s.execute("edit.undo", json!({}));
                        }
                        return Err(bad(CMD, format!("proposal `{}` ({}) failed and the batch was rolled back: {e}", prop.id, prop.command)));
                    }
                }
            }
            fold_undo(s, before, "Director: Apply Proposals");
            s.toast(format!("Director: {} proposal(s) applied (one undo step)", applied.len()));
        }
    }
    Ok(json!({
        "dryRun": dry_run,
        "mode": "assisted",
        "engine": "rule-based",
        "note": "Rule-based director v1: deterministic rules over transcript evidence. An LLM director is a future external-cost decision (spec §31), not included here.",
        "applied": applied.len(),
        "appliedProposals": applied,
        "proposals": proposals.iter().map(Proposal::json).collect::<Vec<_>>(),
    }))
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "Director Proposals…",
        menu: &["Sequence"],
        shortcut: None,
        params: r#"{"dryRun":bool? (analyse and propose and change nothing),"types":[str]? (infographicCounter|infographicRing|infographicBars|map|punchIn|lowerThird|chapterTitle|quoteCard|cameraDrift|brollMarker),"maxProposals":1..200=40,"confirm":[{"id":str,"edits":{field:value}?}]? (accepted proposals only; rejected ones are simply not confirmed; applied as ONE grouped undo and rolled back whole if any fails)}"#,
        enabled: has_seq,
        run: propose,
        journal: true,
        named: crate::commands::NamedKeys::NONE,
    }]
}

#[cfg(test)]
mod tests;
