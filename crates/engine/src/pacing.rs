//! Pacing & Retention Analyzer v1 (`pacing.analyze`, spec §8): a rule-based report
//! over the sequence transcript + video clip spans — words-per-second curve per
//! segment, pause map, filler density, repeated-content flags, static-visual
//! stretches, cut frequency, hook assessment of the first 5/15/30 s, open-loop
//! heuristics, and per-segment scores with reasons.
//!
//! Deliberately NOT an LLM and NOT a retention predictor: every number is measured
//! from word timings / clip spans (never invented), every flag cites its evidence
//! numbers, scores are labelled heuristics, and confidence is capped at 0.97 (§29).
//! Uncertain words (confidence < 0.60, §6) never count as emphasis/hook evidence.
//!
//! Assisted mode only (§26): `pacing.analyze {dryRun: true}` reports and changes
//! nothing. Each flag carries a suggested fix mapped to an existing command
//! (clip.removeSilence, transcript.removeFillers, transcript.findDuplicates,
//! clip.punchIn, clip.cameraDrift, markers.add) with its scope stated plainly —
//! some fixes act wider than the flagged range, and the payload says so. Applying
//! needs an explicit per-flag `confirm` list; unknown ids refuse the whole batch
//! before anything changes; accepted fixes fold into ONE grouped undo and roll
//! back whole if any fails. Non-ripple fixes run first, ripple fixes last in
//! reverse time order, so word-index payloads stay valid as long as possible.
//! Nothing important is ever deleted automatically (§8) and no music is proposed
//! or touched (§32).

use filmcraft_edit::transcript::{
    ARABIC_FILLERS_AUTO, ARABIC_FILLERS_REVIEW, DEFAULT_FILLERS, DuplicateOptions, FillerTier, SeqWord, filler_match_key, find_duplicates, find_filler_hits,
};
use filmcraft_time::{TICKS_PER_SECOND, Tick};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, bool_p, f64_p, has_seq};
use crate::director::{ClipSpan, clip_spans};
use crate::graphic_templates::fold_undo;
use crate::{Result, Session};

const CMD: &str = "pacing.analyze";
const MAX_CONFIDENCE: f64 = 0.97;
const UNCERTAIN: f32 = 0.60;

fn secs(t: Tick) -> f64 {
    t.0 as f64 / TICKS_PER_SECOND as f64
}
fn tick(s: f64) -> Tick {
    Tick::from_seconds_f64(s)
}
fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}
fn key(w: &str) -> String {
    filler_match_key(w)
}
fn certain(w: &SeqWord) -> bool {
    w.confidence >= UNCERTAIN
}
fn quote(words: &[SeqWord]) -> String {
    words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")
}
fn avg_conf(words: &[SeqWord]) -> f64 {
    if words.is_empty() { 0.0 } else { words.iter().map(|w| w.confidence as f64).sum::<f64>() / words.len() as f64 }
}
fn conf(base: f64, words: &[SeqWord]) -> f64 {
    if words.is_empty() { base.min(MAX_CONFIDENCE) } else { (base * (0.75 + 0.25 * avg_conf(words))).min(MAX_CONFIDENCE) }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Opts {
    pub segment_seconds: f64,
    pub long_pause_seconds: f64,
    pub static_seconds: f64,
    pub open_loop_seconds: f64,
}
impl Default for Opts {
    fn default() -> Self {
        Self { segment_seconds: 15.0, long_pause_seconds: 2.0, static_seconds: 20.0, open_loop_seconds: 20.0 }
    }
}

/// One retention-risk flag: measured evidence + the exact fix accepting would run.
#[derive(Clone, Debug)]
pub(crate) struct Flag {
    pub id: String,
    pub kind: &'static str,
    pub severity: &'static str, // low | medium | high
    pub start: Tick,
    pub end: Tick,
    pub evidence: String,
    pub confidence: f64,
    pub reasons: Vec<String>,
    pub fix_command: &'static str,
    pub fix_payload: Value,
    pub fix_description: String,
    pub fix_scope: &'static str,
    /// Ripple fixes shift the timeline; they run last, latest first.
    pub ripple: bool,
}

impl Flag {
    fn json(&self) -> Value {
        json!({
            "id": self.id, "kind": self.kind, "severity": self.severity,
            "start": round3(secs(self.start)), "end": round3(secs(self.end)),
            "startTicks": self.start.0, "endTicks": self.end.0,
            "evidence": self.evidence,
            "confidence": round3(self.confidence.min(MAX_CONFIDENCE)),
            "reasons": self.reasons,
            "suggestedFix": {
                "command": self.fix_command, "payload": self.fix_payload,
                "description": self.fix_description, "scope": self.fix_scope,
            },
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Segment {
    pub start: f64,
    pub end: f64,
    pub words: usize,
    pub words_per_second: f64,
    pub speech_seconds: f64,
    pub pause_seconds: f64,
    pub longest_pause: f64,
    pub fillers: usize,
    pub filler_density_per_100: f64,
    pub emphasis: usize,
    pub cuts: usize,
    pub static_seconds: f64,
    pub score: f64,
    pub reasons: Vec<String>,
}

impl Segment {
    fn json(&self) -> Value {
        json!({
            "start": round3(self.start), "end": round3(self.end), "words": self.words,
            "wordsPerSecond": round3(self.words_per_second),
            "speechSeconds": round3(self.speech_seconds), "pauseSeconds": round3(self.pause_seconds),
            "longestPauseSeconds": round3(self.longest_pause),
            "fillers": self.fillers, "fillerDensityPer100Words": round3(self.filler_density_per_100),
            "emphasis": self.emphasis, "cuts": self.cuts,
            "staticSeconds": round3(self.static_seconds),
            "score": round3(self.score), "reasons": self.reasons,
        })
    }
}

pub(crate) struct Report {
    pub duration: f64,
    pub segments: Vec<Segment>,
    pub flags: Vec<Flag>,
    pub hook: Value,
    pub summary: Value,
    pub pauses: Vec<Value>,
    pub open_loops: Vec<Value>,
}

// ---------------------------------------------------------------- text signals

const NEGATIONS: &[&str] = &["لا", "مش", "ابدا", "مستحيل", "never", "not", "no"];
const QUESTION_WORDS: &[&str] = &["ليه", "ازاي", "ايه", "هل", "متى", "فين", "مين", "امتى", "why", "how", "what", "when", "where", "who"];
const ANSWER_MARKERS: &[&str] = &["الاجابه", "الحل", "لان", "عشان", "علشان", "بسبب", "النتيجه", "answer", "because"];
const EMPHASIS_PHRASES: &[&[&str]] = &[&["خد", "بالك"], &["خلي", "بالك"], &["اهم", "حاجه"], &["ركز", "معايا"], &["انتبه"], &["تخيل"]];

fn has_digit(text: &str) -> bool {
    text.chars().any(|c| c.is_ascii_digit() || ('\u{660}'..='\u{669}').contains(&c))
}

/// Why word `i` counts as an emphasis moment, if it does (certain words only).
fn emphasis_at(words: &[SeqWord], ks: &[String], i: usize) -> Option<&'static str> {
    let w = &words[i];
    if !certain(w) {
        return None;
    }
    if w.text.trim_end().ends_with(['؟', '?']) {
        return Some("question");
    }
    if w.text.trim_end().ends_with('!') {
        return Some("exclamation");
    }
    if has_digit(&w.text) {
        return Some("number");
    }
    if NEGATIONS.contains(&ks[i].as_str()) {
        return Some("negation");
    }
    if w.text.contains('«') {
        return Some("quote");
    }
    if EMPHASIS_PHRASES.iter().any(|p| {
        let pk: Vec<String> = p.iter().map(|x| key(x)).collect();
        i + pk.len() <= words.len() && ks[i..i + pk.len()] == pk[..] && words[i..i + pk.len()].iter().all(certain)
    }) {
        return Some("emphasis phrase");
    }
    None
}

/// Sentence ranges over word indices (terminal punctuation, >1.2 s gap, speaker change).
fn sentences(words: &[SeqWord]) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0usize;
    for i in 0..words.len() {
        let w = &words[i];
        let terminal = w.text.trim_end().ends_with(['.', '؟', '?', '!', '…']);
        let gap = words.get(i + 1).is_some_and(|n| secs(n.start - w.end) > 1.2);
        let speaker = words.get(i + 1).is_some_and(|n| n.speaker != w.speaker);
        if terminal || gap || speaker || i + 1 == words.len() {
            out.push(start..i + 1);
            start = i + 1;
        }
    }
    out.into_iter().filter(|r| !r.is_empty()).collect()
}

fn is_question(words: &[SeqWord], ks: &[String], sent: &std::ops::Range<usize>) -> bool {
    words[sent.end - 1].text.trim_end().ends_with(['؟', '?']) || (certain(&words[sent.start]) && QUESTION_WORDS.contains(&ks[sent.start].as_str()))
}

fn marker_fix(at: Tick, name: &str, comment: String) -> (&'static str, Value, String, &'static str, bool) {
    (
        "markers.add",
        json!({"time": at.0, "name": name, "comment": comment}),
        format!("add a «{name}» marker here for manual restructuring (marker only, nothing is cut)"),
        "marker only",
        false,
    )
}

fn clip_at(clips: &[ClipSpan], t: Tick) -> Option<&ClipSpan> {
    clips.iter().find(|c| t >= c.start && t < c.end)
}

// ---------------------------------------------------------------- analysis

pub(crate) fn analyse(words: &[SeqWord], clips: &[ClipSpan], opts: Opts) -> Report {
    let ks: Vec<String> = words.iter().map(|w| key(&w.text)).collect();
    let sents = sentences(words);
    let last_word_end = words.last().map_or(0.0, |w| secs(w.end));
    let duration = clips.iter().map(|c| secs(c.end)).fold(last_word_end, f64::max);
    let emphasis: Vec<Option<&'static str>> = (0..words.len()).map(|i| emphasis_at(words, &ks, i)).collect();

    // Pauses between consecutive words.
    let mut pauses: Vec<(f64, f64, usize)> = Vec::new(); // start, length, word index before
    for i in 0..words.len().saturating_sub(1) {
        let gap = secs(words[i + 1].start - words[i].end);
        if gap > 0.35 {
            pauses.push((secs(words[i].end), gap, i));
        }
    }
    // Fillers (Arabic tiers + English hesitations; a hit is a hit in either list).
    let auto: Vec<String> = ARABIC_FILLERS_AUTO.iter().chain(DEFAULT_FILLERS).map(|s| s.to_string()).collect();
    let review: Vec<String> = ARABIC_FILLERS_REVIEW.iter().map(|s| s.to_string()).collect();
    let filler_hits = find_filler_hits(words, &auto, &review);
    let filler_at = |from: f64, to: f64| -> Vec<usize> {
        filler_hits
            .iter()
            .enumerate()
            .filter(|(_, h)| secs(words[h.range.start].start) >= from && secs(words[h.range.start].start) < to)
            .map(|(i, _)| i)
            .collect()
    };

    // Segments + scores.
    let seg_len = opts.segment_seconds.clamp(5.0, 60.0);
    let n_seg = ((duration / seg_len).ceil() as usize).max(1);
    let mut segments: Vec<Segment> = Vec::new();
    for s in 0..n_seg {
        let (from, to) = (s as f64 * seg_len, ((s + 1) as f64 * seg_len).min(duration.max(seg_len)));
        let idx: Vec<usize> = (0..words.len()).filter(|&i| secs(words[i].start) >= from && secs(words[i].start) < to).collect();
        let span = (to - from).max(0.001);
        let speech: f64 = idx.iter().map(|&i| secs(words[i].end - words[i].start).max(0.0)).sum();
        let seg_pauses: Vec<&(f64, f64, usize)> = pauses.iter().filter(|(at, _, _)| *at >= from && *at < to).collect();
        let pause_seconds: f64 = seg_pauses.iter().map(|(_, g, _)| *g).sum();
        let longest = seg_pauses.iter().map(|(_, g, _)| *g).fold(0.0, f64::max);
        let fillers = filler_at(from, to).len();
        let density = if idx.is_empty() { 0.0 } else { fillers as f64 * 100.0 / idx.len() as f64 };
        let emph = idx.iter().filter(|&&i| emphasis[i].is_some()).count();
        let cuts = clips.iter().filter(|c| secs(c.start) > from && secs(c.start) < to).count();
        let static_seconds = clips.iter().filter(|c| !c.motion).map(|c| (secs(c.end).min(to) - secs(c.start).max(from)).max(0.0)).fold(0.0, f64::max);
        let wps = idx.len() as f64 / span;
        let mut score = 100.0f64;
        let mut reasons: Vec<String> = Vec::new();
        if idx.len() >= 5 && wps < 1.2 {
            score -= 20.0;
            reasons.push(format!("slow speech: {wps:.2} words/s"));
        } else if idx.len() >= 5 && wps < 1.8 {
            score -= 10.0;
            reasons.push(format!("measured speech: {wps:.2} words/s"));
        }
        if longest > 2.5 {
            score -= 15.0;
            reasons.push(format!("longest pause {longest:.1}s"));
        } else if longest > 1.5 {
            score -= 8.0;
            reasons.push(format!("longest pause {longest:.1}s"));
        }
        if density > 8.0 {
            score -= 15.0;
            reasons.push(format!("filler density {density:.0}/100 words"));
        } else if density > 4.0 {
            score -= 8.0;
            reasons.push(format!("filler density {density:.0}/100 words"));
        }
        if static_seconds >= span * 0.9 && span >= 10.0 {
            score -= 10.0;
            reasons.push(format!("one static clip covers {static_seconds:.0}s of the segment"));
        }
        if emph == 0 && idx.len() > 10 {
            score -= 10.0;
            reasons.push("no emphasis moment (question/number/negation/exclamation)".into());
        }
        if idx.is_empty() && duration > to {
            score -= 25.0;
            reasons.push("no speech in this segment".into());
        }
        segments.push(Segment {
            start: from,
            end: to,
            words: idx.len(),
            words_per_second: wps,
            speech_seconds: speech,
            pause_seconds,
            longest_pause: longest,
            fillers,
            filler_density_per_100: density,
            emphasis: emph,
            cuts,
            static_seconds,
            score: score.clamp(5.0, 98.0),
            reasons,
        });
    }

    // Hook: first 5/15/30 s.
    let hook_window = |secs_n: f64| -> Value {
        let idx: Vec<usize> = (0..words.len()).filter(|&i| secs(words[i].start) < secs_n).collect();
        let has = |want: &str| idx.iter().any(|&i| emphasis[i] == Some(want));
        let first_emph = idx.iter().find(|&&i| emphasis[i].is_some()).map(|&i| round3(secs(words[i].start)));
        json!({
            "seconds": secs_n, "words": idx.len(),
            "wordsPerSecond": round3(idx.len() as f64 / secs_n),
            "question": has("question"), "number": has("number"),
            "negation": has("negation"), "exclamation": has("exclamation"),
            "emphasisMoments": idx.iter().filter(|&&i| emphasis[i].is_some()).count(),
            "timeToFirstEmphasis": first_emph,
        })
    };
    let first_word_at = words.first().map_or(0.0, |w| secs(w.start));
    let hook15 = hook_window(15.0);
    let mut hook_score = 100.0f64;
    if first_word_at > 2.0 {
        hook_score -= 25.0;
    }
    if hook15["wordsPerSecond"].as_f64().unwrap_or(0.0) < 1.2 {
        hook_score -= 25.0;
    }
    if hook15["emphasisMoments"].as_u64().unwrap_or(0) == 0 {
        hook_score -= 30.0;
    }
    if hook15["timeToFirstEmphasis"].as_f64().is_some_and(|t| t > 10.0) {
        hook_score -= 10.0;
    }
    let hook = json!({
        "firstWordAt": round3(first_word_at),
        "first5": hook_window(5.0), "first15": hook15, "first30": hook_window(30.0),
        "score": round3(hook_score.clamp(5.0, 98.0)),
        "note": "heuristic over measured signals (question/number/negation/exclamation presence, speech rate, time to first emphasis) — not a retention prediction",
    });

    // Open loops: a question whose answer markers arrive late or never.
    let mut open_loops: Vec<Value> = Vec::new();
    let mut flags: Vec<Flag> = Vec::new();
    for sent in &sents {
        if !is_question(words, &ks, sent) || !certain(&words[sent.start]) {
            continue;
        }
        let q_end = secs(words[sent.end - 1].end);
        let answer_at = (sent.end..words.len()).find(|&i| certain(&words[i]) && ANSWER_MARKERS.contains(&ks[i].as_str())).map(|i| secs(words[i].start));
        let delay = answer_at.map(|a| a - q_end);
        let open = match delay {
            Some(d) => d > opts.open_loop_seconds,
            None => duration - q_end > opts.open_loop_seconds,
        };
        open_loops.push(json!({
            "questionAt": round3(secs(words[sent.start].start)),
            "question": quote(&words[sent.clone()]),
            "answerMarkerAt": answer_at.map(round3),
            "delaySeconds": delay.map(round3),
            "open": open,
        }));
        if open {
            let ev = &words[sent.clone()];
            let (cmd, payload, desc, scope, ripple) = match clip_at(clips, words[sent.start].start).filter(|c| !c.still && !c.motion) {
                Some(c) => (
                    "clip.punchIn",
                    json!({"clips": [c.clip.0], "confirm": [{"clip": c.clip.0, "time": secs(words[sent.end - 1].start)}]}),
                    "punch in on the question so the open loop lands visually".into(),
                    "this clip, at the question",
                    false,
                ),
                None => marker_fix(
                    words[sent.start].start,
                    "حلقة مفتوحة؟",
                    format!(
                        "Pacing (rule-based): question «{}» stays open {} — consider answering sooner or teasing the answer.",
                        quote(ev),
                        delay.map_or("to the end".into(), |d| format!("{d:.0}s"))
                    ),
                ),
            };
            flags.push(Flag {
                id: String::new(),
                kind: "openLoop",
                severity: if delay.is_none() { "medium" } else { "low" },
                start: words[sent.start].start,
                end: words[sent.end - 1].end,
                evidence: format!(
                    "question «{}» at {:.1}s; {}",
                    quote(ev),
                    secs(words[sent.start].start),
                    delay.map_or("no answer marker (الإجابة/الحل/لأن/عشان…) follows".into(), |d| format!(
                        "first answer marker {d:.0}s later"
                    ))
                ),
                confidence: conf(0.66, ev),
                reasons: vec![format!(
                    "an open loop held over {:.0}s risks losing viewers before the payoff (heuristic: answer-marker search, not comprehension)",
                    opts.open_loop_seconds
                )],
                fix_command: cmd,
                fix_payload: payload,
                fix_description: desc,
                fix_scope: scope,
                ripple,
            });
        }
    }

    // Slow start.
    if duration >= 15.0 && hook_score < 70.0 {
        let early: Vec<SeqWord> = words.iter().filter(|w| secs(w.start) < 15.0).cloned().collect();
        let early_pauses: Vec<&(f64, f64, usize)> = pauses.iter().filter(|(at, g, _)| *at < 15.0 && *g > 1.0).collect();
        let (cmd, payload, desc, scope, ripple) = if !early_pauses.is_empty() {
            (
                "transcript.removePauses",
                json!({"minSeconds": 1.0, "keepSeconds": 0.15}),
                "remove pauses over 1.0s (keeping 0.15s) so the opening starts faster".into(),
                "sequence-wide: every pause over 1.0s, not only the opening",
                true,
            )
        } else {
            marker_fix(
                Tick::ZERO,
                "البداية؟",
                "Pacing (rule-based): weak hook signals in the first 15s — consider opening with the question/number/result first.".into(),
            )
        };
        flags.push(Flag {
            id: String::new(),
            kind: "slowStart",
            severity: if hook_score < 45.0 { "high" } else { "medium" },
            start: Tick::ZERO,
            end: tick(15.0),
            evidence: format!(
                "first word at {first_word_at:.1}s; {:.2} words/s in the first 15s; {} emphasis moment(s); hook score {:.0}/100",
                hook15["wordsPerSecond"].as_f64().unwrap_or(0.0),
                hook15["emphasisMoments"].as_u64().unwrap_or(0),
                hook_score
            ),
            confidence: conf(0.78, &early),
            reasons: vec!["the opening carries few measured hook signals (question/number/negation) and/or starts late or slow".into()],
            fix_command: cmd,
            fix_payload: payload,
            fix_description: desc,
            fix_scope: scope,
            ripple,
        });
    }

    // Long pauses + clusters.
    for (at, gap, wi) in pauses.iter().filter(|(_, g, _)| *g > opts.long_pause_seconds) {
        let around = &words[(*wi).saturating_sub(3)..=(wi + 1).min(words.len() - 1)];
        let (cmd, payload, desc, scope, ripple) = match clip_at(clips, words[*wi].end) {
            Some(c) => (
                "clip.removeSilence",
                json!({"clips": [c.clip.0], "minSilenceSeconds": 1.0, "keepSeconds": 0.15, "wait": true}),
                format!("remove silence over 1.0s in «{}» (audio-measured, 0.15s kept around speech)", c.name),
                "the whole clip containing this pause, not only this gap",
                true,
            ),
            None => (
                "transcript.removePauses",
                json!({"minSeconds": 1.0, "keepSeconds": 0.15}),
                "remove pauses over 1.0s (keeping 0.15s)".into(),
                "sequence-wide: every pause over 1.0s",
                true,
            ),
        };
        flags.push(Flag {
            id: String::new(),
            kind: "longPause",
            severity: if *gap > 4.0 {
                "high"
            } else if *gap > 3.0 {
                "medium"
            } else {
                "low"
            },
            start: tick(*at),
            end: tick(at + gap),
            evidence: format!("{gap:.1}s of no speech at {at:.1}s, after «{}»", quote(around)),
            confidence: conf(0.9, around),
            reasons: vec![format!(
                "a {gap:.1}s pause exceeds the {:.1}s threshold; deliberate dramatic pauses are the exception to check",
                opts.long_pause_seconds
            )],
            fix_command: cmd,
            fix_payload: payload,
            fix_description: desc,
            fix_scope: scope,
            ripple,
        });
    }
    for seg in &segments {
        let cluster: Vec<&(f64, f64, usize)> = pauses.iter().filter(|(at, g, _)| *at >= seg.start && *at < seg.end && *g > 1.2).collect();
        if cluster.len() >= 3 {
            let total: f64 = cluster.iter().map(|(_, g, _)| *g).sum();
            flags.push(Flag {
                id: String::new(),
                kind: "pauseCluster",
                severity: "medium",
                start: tick(seg.start),
                end: tick(seg.end),
                evidence: format!("{} pauses over 1.2s totalling {total:.1}s between {:.0}–{:.0}s", cluster.len(), seg.start, seg.end),
                confidence: 0.85,
                reasons: vec!["repeated long pauses in one stretch read as hesitation, not drama".into()],
                fix_command: "transcript.removePauses",
                fix_payload: json!({"minSeconds": 1.2, "keepSeconds": 0.15}),
                fix_description: "remove pauses over 1.2s (keeping 0.15s)".into(),
                fix_scope: "sequence-wide: every pause over 1.2s",
                ripple: true,
            });
        }
    }

    // Filler density per segment.
    for seg in &segments {
        if seg.filler_density_per_100 > 6.0 && seg.fillers >= 3 {
            let hits = filler_at(seg.start, seg.end);
            let mut texts: Vec<String> = Vec::new();
            let mut confirm: Vec<Value> = Vec::new();
            for &hi in &hits {
                let h = &filler_hits[hi];
                let text = quote(&words[h.range.clone()]);
                if !texts.contains(&text) {
                    texts.push(text);
                }
                confirm.push(json!({"from": h.range.start, "to": h.range.end - 1}));
            }
            let seg_words: Vec<SeqWord> = words.iter().filter(|w| secs(w.start) >= seg.start && secs(w.start) < seg.end).cloned().collect();
            flags.push(Flag {
                id: String::new(),
                kind: "fillerDensity",
                severity: if seg.filler_density_per_100 > 10.0 { "high" } else { "medium" },
                start: tick(seg.start),
                end: tick(seg.end),
                evidence: format!(
                    "{} filler hits in {} words ({:.0}/100) between {:.0}–{:.0}s: {}",
                    seg.fillers,
                    seg.words,
                    seg.filler_density_per_100,
                    seg.start,
                    seg.end,
                    texts.join("، ")
                ),
                confidence: conf(0.82, &seg_words),
                reasons: vec!["dense fillers slow the narration; review-tier words (يعني/بص/آه…) are confirmed individually here, never auto-deleted".into()],
                fix_command: "transcript.removeFillers",
                fix_payload: json!({"fillers": texts, "confirm": confirm}),
                fix_description: "remove these filler words (review hits confirmed per hit)".into(),
                fix_scope: "the listed filler words wherever they occur, plus the confirmed review hits in this segment",
                ripple: true,
            });
        }
    }

    // Repeated content (text+context layer; acoustic verification stays in its command).
    let mut dups = find_duplicates(words, DuplicateOptions::default());
    dups.sort_by(|a, b| (b.text_score * b.context_score).partial_cmp(&(a.text_score * a.context_score)).unwrap_or(std::cmp::Ordering::Equal));
    for d in dups.iter().take(10) {
        let ev = &words[d.second.clone()];
        flags.push(Flag {
            id: String::new(),
            kind: "repeatedContent",
            severity: if d.possibly_intentional { "low" } else { "medium" },
            start: words[d.second.start].start,
            end: words[d.second.end - 1].end,
            evidence: format!(
                "«{}» at {:.1}s repeats the phrase from {:.1}s ({:?}{})",
                quote(ev),
                secs(words[d.second.start].start),
                secs(words[d.first.start].start),
                d.kind,
                if d.possibly_intentional { ", possibly intentional" } else { "" }
            ),
            confidence: ((0.4 * d.text_score + 0.3 * d.context_score) as f64).clamp(0.05, 0.8),
            reasons: d.reasons.clone(),
            fix_command: "transcript.findDuplicates",
            fix_payload: json!({"confirm": [{
                "firstFrom": d.first.start, "firstTo": d.first.end - 1,
                "secondFrom": d.second.start, "secondTo": d.second.end - 1,
            }]}),
            fix_description: "remove the earlier occurrence, keeping the later complete one — the command still verifies the audio first and refuses if it cannot (then use Find Repeated Speech to review)".into(),
            fix_scope: "this repeated phrase only",
            ripple: true,
        });
    }

    // Static visual / overlong clips.
    for c in clips {
        let dur = secs(c.end - c.start);
        if dur < opts.static_seconds || c.motion {
            continue;
        }
        let spoken = words.iter().filter(|w| w.start >= c.start && w.start < c.end).count();
        if spoken < 10 {
            continue;
        }
        let overlong = dur >= 45.0;
        let mid = c.start + tick(dur / 2.0);
        let (cmd, payload, desc, scope, ripple) = if c.still {
            (
                "clip.cameraDrift",
                json!({"clips": [c.clip.0], "preset": "auto"}),
                format!("add a slow Ken Burns drift to «{}»", c.name),
                "this still clip",
                false,
            )
        } else {
            marker_fix(
                mid,
                "B-Roll؟",
                format!("Pacing (rule-based): «{}» runs {dur:.0}s with no cut or camera motion — consider B-roll or a punch-in here.", c.name),
            )
        };
        flags.push(Flag {
            id: String::new(),
            kind: if overlong { "overlongSegment" } else { "staticVisual" },
            severity: if overlong { "high" } else { "medium" },
            start: c.start,
            end: c.end,
            evidence: format!(
                "«{}» runs {dur:.0}s ({:.0}–{:.0}s) under {spoken} spoken words with no cut{}",
                c.name,
                secs(c.start),
                secs(c.end),
                if c.still { " (still image)" } else { " and no animated camera motion" }
            ),
            confidence: 0.84,
            reasons: vec!["a long stretch without visual change is where attention drops; overlay graphics/captions are not counted here, so check what is already on screen".into()],
            fix_command: cmd,
            fix_payload: payload,
            fix_description: desc,
            fix_scope: scope,
            ripple,
        });
    }

    // Mid-video sag: weak middle segments.
    if segments.len() >= 3 {
        let (lo, hi) = (segments.len() / 3, (2 * segments.len()).div_ceil(3));
        for seg in &segments[lo..hi.max(lo + 1).min(segments.len())] {
            if seg.score < 55.0 && seg.words >= 5 {
                let seg_words: Vec<SeqWord> = words.iter().filter(|w| secs(w.start) >= seg.start && secs(w.start) < seg.end).cloned().collect();
                let emph_idx = (0..words.len()).find(|&i| secs(words[i].start) >= seg.start && secs(words[i].start) < seg.end && emphasis[i].is_some());
                let (cmd, payload, desc, scope, ripple) =
                    match emph_idx.and_then(|i| clip_at(clips, words[i].start).filter(|c| !c.still && !c.motion).map(|c| (i, c))) {
                        Some((i, c)) => (
                            "clip.punchIn",
                            json!({"clips": [c.clip.0], "confirm": [{"clip": c.clip.0, "time": secs(words[i].start)}]}),
                            format!("punch in on the emphasis moment «{}» to lift the sag", words[i].text),
                            "this clip, at the emphasis word",
                            false,
                        ),
                        None => marker_fix(
                            tick(seg.start),
                            "إيقاع بطيء؟",
                            format!(
                                "Pacing (rule-based): segment {:.0}–{:.0}s scores {:.0}/100 ({}). Consider tightening pauses/fillers or adding a visual beat.",
                                seg.start,
                                seg.end,
                                seg.score,
                                seg.reasons.join("; ")
                            ),
                        ),
                    };
                flags.push(Flag {
                    id: String::new(),
                    kind: "midSag",
                    severity: if seg.score < 40.0 { "high" } else { "medium" },
                    start: tick(seg.start),
                    end: tick(seg.end),
                    evidence: format!(
                        "middle segment {:.0}–{:.0}s scores {:.0}/100: {:.2} words/s, longest pause {:.1}s, {} emphasis, {:.0}s static",
                        seg.start, seg.end, seg.score, seg.words_per_second, seg.longest_pause, seg.emphasis, seg.static_seconds
                    ),
                    confidence: conf(0.72, &seg_words),
                    reasons: seg.reasons.clone(),
                    fix_command: cmd,
                    fix_payload: payload,
                    fix_description: desc,
                    fix_scope: scope,
                    ripple,
                });
            }
        }
    }

    // Abrupt ending.
    if duration >= 20.0 && !words.is_empty() {
        let trailing = duration - last_word_end;
        let last_sent = sents.last().cloned().unwrap_or(0..words.len());
        let incomplete = !words[last_sent.end - 1].text.trim_end().ends_with(['.', '؟', '?', '!', '…']);
        if trailing > 2.5 || incomplete {
            let ev = &words[last_sent.clone()];
            let (cmd, payload, desc, scope, ripple) = if trailing > 2.5 {
                (
                    "transcript.removePauses",
                    json!({"minSeconds": 1.0, "keepSeconds": 0.15}),
                    "tighten long pauses including the trailing silence".into(),
                    "sequence-wide: every pause over 1.0s",
                    true,
                )
            } else {
                marker_fix(
                    words[last_sent.start].start,
                    "النهاية؟",
                    format!("Pacing (rule-based): the final sentence «{}» has no closing punctuation — check the ending lands.", quote(ev)),
                )
            };
            flags.push(Flag {
                id: String::new(),
                kind: "abruptEnding",
                severity: "medium",
                start: words[last_sent.start].start,
                end: tick(duration),
                evidence: format!(
                    "last words «{}» end at {last_word_end:.1}s of {duration:.1}s ({trailing:.1}s trailing){}",
                    quote(ev),
                    if incomplete { "; final sentence has no terminal punctuation" } else { "" }
                ),
                confidence: conf(0.7, ev),
                reasons: vec!["an ending that trails off or stops mid-thought weakens the close and the next-video click".into()],
                fix_command: cmd,
                fix_payload: payload,
                fix_description: desc,
                fix_scope: scope,
                ripple,
            });
        }
    }

    flags.sort_by(|a, b| a.start.cmp(&b.start).then(a.kind.cmp(b.kind)));
    for (i, f) in flags.iter_mut().enumerate() {
        f.id = format!("{}-{}-{}", f.kind, f.start.0, i);
        f.confidence = f.confidence.min(MAX_CONFIDENCE);
    }

    let cuts = clips.iter().filter(|c| secs(c.start) > 0.0).count();
    let pacing_score = if segments.is_empty() { 0.0 } else { segments.iter().map(|s| s.score).sum::<f64>() / segments.len() as f64 };
    let visual_score = if duration > 0.0 {
        (100.0 - (flags.iter().filter(|f| matches!(f.kind, "staticVisual" | "overlongSegment")).count() as f64 * 18.0)).clamp(5.0, 98.0)
    } else {
        0.0
    };
    let summary = json!({
        "durationSeconds": round3(duration),
        "words": words.len(),
        "avgWordsPerSecond": round3(if duration > 0.0 { words.len() as f64 / duration } else { 0.0 }),
        "cuts": cuts,
        "cutsPerMinute": round3(if duration > 0.0 { cuts as f64 * 60.0 / duration } else { 0.0 }),
        "pausesOver1s": pauses.iter().filter(|(_, g, _)| *g > 1.0).count(),
        "pauseSecondsTotal": round3(pauses.iter().map(|(_, g, _)| *g).sum()),
        "longestPauseSeconds": round3(pauses.iter().map(|(_, g, _)| *g).fold(0.0, f64::max)),
        "fillersAuto": filler_hits.iter().filter(|h| h.tier == FillerTier::Auto).count(),
        "fillersReview": filler_hits.iter().filter(|h| h.tier == FillerTier::Review).count(),
        "repeatedCandidates": dups.len(),
        "scores": {
            "pacing": round3(pacing_score.clamp(5.0, 98.0)),
            "hook": hook["score"].clone(),
            "visualVariety": round3(visual_score),
        },
        "scoreNote": "heuristic scores over measured signals only — not retention predictions",
    });
    let pause_map: Vec<Value> =
        pauses.iter().filter(|(_, g, _)| *g > 1.0).take(50).map(|(at, g, _)| json!({"at": round3(*at), "seconds": round3(*g)})).collect();

    Report { duration, segments, flags, hook, summary, pauses: pause_map, open_loops }
}

fn analyze_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    let dry_run = bool_p(p, "dryRun").unwrap_or(false);
    let confirm = p.get("confirm").and_then(Value::as_array).cloned();
    if !dry_run && confirm.is_none() {
        return Err(bad(CMD, "preview with `dryRun: true` first, then apply accepted fixes via `confirm` (assisted mode: nothing auto-applies)"));
    }
    let opts = Opts {
        segment_seconds: f64_p(p, "segmentSeconds").unwrap_or(15.0).clamp(5.0, 60.0),
        long_pause_seconds: f64_p(p, "longPauseSeconds").unwrap_or(2.0).clamp(0.5, 30.0),
        static_seconds: f64_p(p, "staticSeconds").unwrap_or(20.0).clamp(5.0, 300.0),
        open_loop_seconds: f64_p(p, "openLoopSeconds").unwrap_or(20.0).clamp(5.0, 300.0),
    };
    let words = crate::transcript::sequence_words(s);
    if words.is_empty() {
        return Err(bad(CMD, "the sequence has no transcript; transcribe first so pacing can be measured from word timings"));
    }
    let clips = clip_spans(s);
    let report = analyse(&words, &clips, opts);

    let mut applied: Vec<Value> = Vec::new();
    if let Some(confirm) = &confirm {
        // Resolve every confirm first: an unknown id refuses the whole batch.
        let mut batch: Vec<&Flag> = Vec::new();
        for entry in confirm {
            let id = entry.get("id").and_then(Value::as_str).ok_or_else(|| bad(CMD, "`confirm` entries need an `id`"))?;
            let Some(flag) = report.flags.iter().find(|f| f.id == id) else {
                return Err(bad(CMD, format!("no flag `{id}` in the current analysis; preview again and confirm from the current flags")));
            };
            if !batch.iter().any(|f| f.id == flag.id) {
                batch.push(flag);
            }
        }
        // Non-ripple fixes first (clip ids/times still valid), ripple fixes last,
        // latest first (word-index payloads survive earlier-timeline cuts).
        batch.sort_by(|a, b| a.ripple.cmp(&b.ripple).then(if a.ripple { b.start.cmp(&a.start) } else { a.start.cmp(&b.start) }));
        if !batch.is_empty() {
            let before = s.history.undo.len();
            for flag in &batch {
                match s.execute(flag.fix_command, flag.fix_payload.clone()) {
                    Ok(result) => applied.push(json!({"id": flag.id, "kind": flag.kind, "command": flag.fix_command, "result": result})),
                    Err(e) => {
                        fold_undo(s, before, "Pacing: Apply Fixes");
                        if s.history.undo.len() > before {
                            let _ = s.execute("edit.undo", json!({}));
                        }
                        return Err(bad(CMD, format!("fix for flag `{}` ({}) failed and the batch was rolled back: {e}", flag.id, flag.fix_command)));
                    }
                }
            }
            fold_undo(s, before, "Pacing: Apply Fixes");
            s.toast(format!("Pacing: {} fix(es) applied (one undo step)", applied.len()));
        }
    }
    Ok(json!({
        "dryRun": dry_run,
        "mode": "assisted",
        "engine": "rule-based",
        "note": "Rule-based pacing v1: measured word timings and clip spans only. No LLM, no retention prediction; overlay graphics/captions are not counted as visual change.",
        "summary": report.summary,
        "hook": report.hook,
        "segments": report.segments.iter().map(Segment::json).collect::<Vec<_>>(),
        "pauses": report.pauses,
        "openLoops": report.open_loops,
        "applied": applied.len(),
        "appliedFixes": applied,
        "flags": report.flags.iter().map(Flag::json).collect::<Vec<_>>(),
    }))
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "Pacing & Retention…",
        menu: &["Sequence"],
        shortcut: None,
        params: r#"{"dryRun":bool? (analyse and report and change nothing),"segmentSeconds":5..60=15,"longPauseSeconds":0.5..30=2,"staticSeconds":5..300=20,"openLoopSeconds":5..300=20,"confirm":[{"id":str}]? (accepted flags only; rejected ones are simply not confirmed; fixes applied as ONE grouped undo and rolled back whole if any fails)}"#,
        enabled: has_seq,
        run: analyze_cmd,
        journal: true,
        named: crate::commands::NamedKeys::NONE,
    }]
}

#[cfg(test)]
mod tests;
