//! AI Shorts Generator v1 (`shorts.propose`, spec §7 + §14 F5 wiring + §19).
//!
//! Rule-based, like the director: deterministic patterns over the sequence transcript,
//! NOT a language model. An LLM scorer (choosing moments by meaning) is a future
//! external-cost decision (spec §31) — stated in the dialog and docs, never faked.
//!
//! Detection: candidate windows start and end on sentence boundaries (terminal
//! punctuation, a >1.2 s pause, or a speaker change) so a Short is a complete thought,
//! never a sentence cut out of context. Scoring weighs hook strength of the opening
//! sentence (question, number, negation, «تخيل» / «عارف إن» style openers, emphasis),
//! completeness (openings that lean on earlier context — «زي ما قلت» — are refused or
//! scored down), ending strength, retention signals (emphasis density, speaking pace,
//! long pauses, filler density) and fit to the target duration (30/45/60 s or custom).
//! Confidence is capped at 0.97 (§29) and scaled by recogniser confidence; uncertain
//! words never make a hook.
//!
//! No misleading hooks (§7): the hook/title text is the opening sentence's own words,
//! verbatim from the transcript. Nothing is invented or reworded.
//!
//! Generation (assisted mode only, §26): preview with `dryRun: true`, then apply
//! accepted candidates via `confirm`. Each accepted candidate becomes a NEW independent
//! 1080×1920 sequence — the source sequence is never modified — holding the segment's
//! clips copied and trimmed, a kinetic caption track (`shorts-highlight` preset, 9:16
//! safe zone), the Arabic Shorts title template carrying the verbatim hook, and a 9:16
//! reframing: Smart Reframe face tracking when it can run, otherwise an honest
//! centre-crop fallback with a warning saying so. Silence/filler cleanup is *proposed*
//! in the preview (counts) and only applied when the confirm entry opts in
//! (`cleanup: true`); review-tier fillers are never removed by it. No music is added
//! or touched (§32); no SFX are added by default. The whole confirm batch folds into
//! ONE grouped undo step; a failure rolls the batch back. The last generated Short
//! becomes the active sequence so it can be reviewed immediately.

use filmcraft_edit::transcript::{self as tx, FillerTier, SeqWord, filler_match_key};
use filmcraft_media::MediaKind;
use filmcraft_project::{Caption, CaptionFormat, CaptionTrack, ClipId, ItemId, ItemKind, Label, Param, ParamValue, Sequence, TrackId};
use filmcraft_time::{TICKS_PER_SECOND, Tick};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, bool_p, f64_p, has_seq};
use crate::graphic_templates::fold_undo;
use crate::{EngineError, Result, Session};

const CMD: &str = "shorts.propose";
const MAX_CONFIDENCE: f64 = 0.97;
const UNCERTAIN: f32 = 0.60;
/// Generated Shorts are always 1080×1920 (9:16, spec §7/§19).
const SHORT_W: u32 = 1080;
const SHORT_H: u32 = 1920;

fn secs(t: Tick) -> f64 {
    t.0 as f64 / TICKS_PER_SECOND as f64
}

fn key(word: &str) -> String {
    filler_match_key(word)
}

fn quote(words: &[SeqWord]) -> String {
    words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")
}

fn certain(w: &SeqWord) -> bool {
    w.confidence >= UNCERTAIN
}

/// Sentence ranges over word indices (same rule as the director): terminal
/// punctuation, a >1.2 s gap, or a speaker change ends a sentence.
fn sentences(words: &[SeqWord]) -> Vec<std::ops::Range<usize>> {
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

fn has_phrase(ks: &[String], phrase: &[&str]) -> bool {
    let pk: Vec<String> = phrase.iter().map(|w| key(w)).collect();
    !pk.is_empty() && ks.windows(pk.len()).any(|w| w == pk.as_slice())
}

fn starts_with_phrase(ks: &[String], phrase: &[&str]) -> bool {
    let pk: Vec<String> = phrase.iter().map(|w| key(w)).collect();
    ks.len() >= pk.len() && ks[..pk.len()] == pk[..]
}

/// Openers that grab attention in Egyptian narration.
const HOOK_PHRASES: &[&[&str]] = &[
    &["تخيل"],
    &["عارف", "ان"],
    &["عارف", "إن"],
    &["خد", "بالك"],
    &["خلي", "بالك"],
    &["اسمع", "كده"],
    &["بص", "بقى"],
    &["السر"],
    &["الحقيقه"],
    &["محدش"],
    &["كل", "الناس"],
    &["اول", "مره"],
    &["أول", "مرة"],
    &["ركز", "معايا"],
    &["انتبه"],
    &["ليه"],
    &["ازاي"],
    &["إزاي"],
    &["ايه"],
    &["إيه"],
];

const NEGATIONS: &[&str] = &["مش", "مفيش", "ابدا", "أبدا", "عمر", "لا", "لن", "مستحيل", "غلط"];

const EMPHASIS_PHRASES: &[&[&str]] =
    &[&["خد", "بالك"], &["خلي", "بالك"], &["اهم", "حاجه"], &["أهم", "حاجة"], &["ركز", "معايا"], &["تخيل"], &["انتبه"], &["صدقني"], &["والله"]];

/// Openings that lean on earlier context: the segment would not stand alone.
/// Strong ones refuse the candidate; weak ones only score it down.
const DANGLING_STRONG: &[&[&str]] = &[
    &["زي", "ما", "قلت"],
    &["زي", "ما", "قولت"],
    &["زي", "ما", "قلنا"],
    &["زي", "ما", "قولنا"],
    &["كما", "ذكرت"],
    &["كما", "ذكرنا"],
    &["زي", "ما", "شفت"],
    &["زي", "ما", "شفتوا"],
    &["اللي", "قلته"],
    &["اللي", "قولته"],
];

const DANGLING_WEAK: &[&[&str]] =
    &[&["وكمان"], &["عشان", "كده"], &["علشان", "كده"], &["وبعدين"], &["وهو", "ده"], &["وهي", "دي"], &["يعني"], &["طيب", "وبعدين"], &["كمان"]];

const CONCLUSION_PHRASES: &[&[&str]] =
    &[&["في", "النهايه"], &["الخلاصه"], &["عشان", "كده"], &["علشان", "كده"], &["وده", "اللي"], &["هي", "دي"], &["هو", "ده"], &["افتكر"], &["خليك", "فاكر"]];

#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    pub id: String,
    pub start: Tick,
    pub end: Tick,
    pub words: std::ops::Range<usize>,
    pub hook: String,
    pub confidence: f64,
    pub reasons: Vec<String>,
    pub evidence_open: String,
    pub evidence_close: String,
    pub filler_auto: usize,
    pub filler_review: usize,
    pub long_pauses: usize,
}

impl Candidate {
    fn json(&self) -> Value {
        json!({
            "id": self.id,
            "start": secs(self.start),
            "end": secs(self.end),
            "startTicks": self.start.0,
            "endTicks": self.end.0,
            "durationSeconds": (secs(self.end - self.start) * 10.0).round() / 10.0,
            "hook": self.hook,
            "title": self.hook,
            "confidence": (self.confidence.min(MAX_CONFIDENCE) * 1000.0).round() / 1000.0,
            "reasons": self.reasons,
            "evidence": {"opening": self.evidence_open, "closing": self.evidence_close},
            "cleanup": {
                "fillerAuto": self.filler_auto,
                "fillerReview": self.filler_review,
                "longPauses": self.long_pauses,
                "note": "proposed only: confirm with cleanup:true to remove auto-tier fillers and long pauses inside the generated Short; review-tier fillers are never removed by it",
            },
        })
    }
}

pub(crate) struct Opts {
    pub target: f64,
    pub max: usize,
}

fn hook_score(open: &[SeqWord], oks: &[String]) -> (f64, Vec<String>) {
    let mut score = 0.25f64;
    let mut reasons = Vec::new();
    let last = open.last().map(|w| w.text.trim_end()).unwrap_or("");
    if last.ends_with(['؟', '?']) {
        score += 0.30;
        reasons.push("opens with a question — curiosity hook".into());
    }
    if last.ends_with('!') {
        score += 0.15;
        reasons.push("opens with an exclamation".into());
    }
    // A number in the opening (digits, Arabic-Indic included) is a concrete hook.
    let number = open.iter().find(|w| certain(w) && w.text.chars().any(|c| c.is_ascii_digit() || ('\u{660}'..='\u{669}').contains(&c)));
    if let Some(n) = number {
        score += 0.20;
        reasons.push(format!("number in the opening: «{}»", n.text));
    }
    if let Some(p) = HOOK_PHRASES.iter().find(|p| has_phrase(oks, p)) {
        score += 0.25;
        reasons.push(format!("hook opener «{}»", p.join(" ")));
    }
    if oks.iter().any(|k| NEGATIONS.iter().any(|n| key(n) == *k)) {
        score += 0.12;
        reasons.push("negation in the opening — contradicts an assumption".into());
    }
    if open.len() <= 12 {
        score += 0.08;
        reasons.push("short opening sentence — lands fast".into());
    }
    (score.min(1.0), reasons)
}

/// The whole rule-based analysis. Pure over the word list, so fixtures test it
/// without a session.
pub(crate) fn analyse(words: &[SeqWord], opts: &Opts) -> Vec<Candidate> {
    let ks: Vec<String> = words.iter().map(|w| key(&w.text)).collect();
    let sents = sentences(words);
    let target = opts.target.clamp(15.0, 60.0);
    let min_dur = (target * 0.55).max(12.0);
    let max_dur = (target * 1.3).min(65.0);
    let arabic = words.iter().any(|w| w.text.chars().any(|c| ('\u{600}'..='\u{6ff}').contains(&c)));
    let strings = |list: &[&str]| list.iter().map(|f| f.to_string()).collect::<Vec<_>>();
    let (auto, review) =
        if arabic { (strings(tx::ARABIC_FILLERS_AUTO), strings(tx::ARABIC_FILLERS_REVIEW)) } else { (strings(tx::DEFAULT_FILLERS), Vec::new()) };

    let mut raw: Vec<Candidate> = Vec::new();
    for (si, sent) in sents.iter().enumerate() {
        let open = &words[sent.clone()];
        let oks = &ks[sent.clone()];
        // An opening whose hook words are uncertain cannot be trusted (§6).
        if open.iter().filter(|w| certain(w)).count() * 2 < open.len() {
            continue;
        }
        if DANGLING_STRONG.iter().any(|p| starts_with_phrase(oks, p)) {
            continue; // leans on earlier context: not a standalone Short
        }
        // Extend sentence by sentence; keep the end closest to the target duration.
        let start = open.first().map(|w| w.start).unwrap_or(Tick::ZERO);
        let mut best: Option<(usize, f64)> = None; // (last sentence index, |dur-target|)
        for (ei, esent) in sents.iter().enumerate().skip(si) {
            let end = words[esent.end - 1].end;
            let dur = secs(end - start);
            if dur > max_dur {
                break;
            }
            if dur >= min_dur {
                let diff = (dur - target).abs();
                if best.is_none_or(|(_, d)| diff < d) {
                    best = Some((ei, diff));
                }
            }
        }
        let Some((ei, _)) = best else { continue };
        let wrange = sent.start..sents[ei].end;
        let seg = &words[wrange.clone()];
        if seg.len() < 8 {
            continue;
        }
        let end = seg.last().map(|w| w.end).unwrap_or(start);
        let dur = secs(end - start);
        let mut reasons: Vec<String> = Vec::new();

        let (hook, mut hook_reasons) = hook_score(open, oks);
        reasons.append(&mut hook_reasons);
        if hook_reasons.is_empty() && hook <= 0.33 {
            reasons.push("plain opening — no strong hook pattern".into());
        }

        // Completeness.
        let mut completeness = 1.0f64;
        if let Some(p) = DANGLING_WEAK.iter().find(|p| starts_with_phrase(oks, p)) {
            completeness -= 0.35;
            reasons.push(format!("opening «{}» leans on earlier context — scored down", p.join(" ")));
        }
        let sentences_in = ei - si + 1;
        reasons.push(format!("{sentences_in} complete sentence(s), cut on sentence boundaries"));
        let open_is_question = open.last().is_some_and(|w| w.text.trim_end().ends_with(['؟', '?']));
        if open_is_question && sentences_in >= 2 {
            completeness = (completeness + 0.1).min(1.0);
            reasons.push("question → answer inside the segment".into());
        }

        // Ending strength.
        let close_sent = &words[sents[ei].clone()];
        let cks = &ks[sents[ei].clone()];
        let close_last = close_sent.last().map(|w| w.text.trim_end()).unwrap_or("");
        let mut ending = 0.45f64;
        if close_last.ends_with(['.', '!']) {
            ending += 0.30;
            reasons.push("ends on a full stop — complete thought".into());
        } else if close_last.ends_with(['؟', '?']) {
            ending += 0.18;
            reasons.push("ends on a question — invites comments".into());
        } else {
            reasons.push("ending has no terminal punctuation — check it lands".into());
        }
        if CONCLUSION_PHRASES.iter().any(|p| has_phrase(cks, p)) {
            ending = (ending + 0.25).min(1.0);
            reasons.push("closing sentence sounds like a conclusion".into());
        }

        // Retention signals.
        let mut retention = 0.55f64;
        let emphasis = seg.iter().filter(|w| w.text.trim_end().ends_with(['؟', '?', '!'])).count()
            + EMPHASIS_PHRASES.iter().filter(|p| has_phrase(&ks[wrange.clone()], p)).count();
        let per_min = emphasis as f64 * 60.0 / dur.max(1.0);
        if per_min >= 2.0 {
            retention += 0.20;
            reasons.push(format!("{emphasis} emphasis/question beat(s) — retention signals"));
        }
        let pace = seg.len() as f64 / dur.max(1.0);
        if (2.0..=3.4).contains(&pace) {
            retention += 0.12;
            reasons.push(format!("speaking pace {pace:.1} words/s suits Shorts"));
        } else if pace < 1.6 {
            retention -= 0.15;
            reasons.push(format!("slow pace {pace:.1} words/s — may drag"));
        }
        let long_pauses = seg.windows(2).filter(|p| secs(p[1].start - p[0].end) > 1.2).count();
        if long_pauses > 0 {
            retention -= 0.08 * long_pauses as f64;
            reasons.push(format!("{long_pauses} long pause(s) inside — cleanup proposed"));
        }
        let hits = tx::find_filler_hits(seg, &auto, &review);
        let filler_auto = hits.iter().filter(|h| h.tier == FillerTier::Auto).count();
        let filler_review = hits.iter().filter(|h| h.tier == FillerTier::Review).count();
        if filler_auto + filler_review > 0 {
            reasons.push(format!("cleanup proposed: {filler_auto} auto filler(s), {filler_review} review-only"));
        }
        let uncertain_ratio = seg.iter().filter(|w| !certain(w)).count() as f64 / seg.len() as f64;
        if uncertain_ratio > 0.15 {
            retention -= 0.15;
            reasons.push("many uncertain transcript words — review captions before publishing".into());
        }

        let fit = 1.0 - ((dur - target).abs() / target).min(1.0);
        reasons.push(format!("{dur:.0}s against a {target:.0}s target"));
        let score = 0.34 * hook + 0.24 * completeness + 0.18 * ending + 0.14 * retention.clamp(0.0, 1.0) + 0.10 * fit;
        let avg_conf = seg.iter().map(|w| w.confidence as f64).sum::<f64>() / seg.len() as f64;
        let confidence = ((0.30 + 0.67 * score) * (0.75 + 0.25 * avg_conf)).min(MAX_CONFIDENCE);
        if confidence < 0.45 {
            continue;
        }
        // Hook/title: the opening sentence's own words, verbatim (first 8 at most).
        let hook_text = quote(&open[..open.len().min(8)]);
        raw.push(Candidate {
            id: String::new(),
            start,
            end,
            words: wrange,
            hook: hook_text,
            confidence,
            reasons,
            evidence_open: quote(open),
            evidence_close: quote(close_sent),
            filler_auto,
            filler_review,
            long_pauses,
        });
    }

    // Non-maximum suppression: strongest first, drop heavy overlaps, then time order.
    raw.sort_by(|a, b| b.confidence.partial_cmp(&a.confidence).unwrap_or(std::cmp::Ordering::Equal));
    let mut kept: Vec<Candidate> = Vec::new();
    for c in raw {
        let overlap = kept.iter().any(|k: &Candidate| {
            let lo = c.start.max(k.start);
            let hi = c.end.min(k.end);
            hi > lo && secs(hi - lo) > 0.5 * secs(c.end - c.start).min(secs(k.end - k.start))
        });
        if !overlap {
            kept.push(c);
        }
        if kept.len() >= opts.max {
            break;
        }
    }
    kept.sort_by_key(|c| c.start);
    for (i, c) in kept.iter_mut().enumerate() {
        c.id = format!("short-{}-{}", c.start.0, i);
    }
    kept
}

// ---------------------------------------------------------------- generation

struct GenOpts {
    title: Option<String>,
    cleanup: bool,
    reframe: bool,
    title_card: bool,
    captions: bool,
}

/// Trim one track item to the segment window, shifted so the segment starts at 0.
/// `None` when the item does not overlap the window.
fn trim_item(it: &filmcraft_project::TrackItem, seg_start: Tick, seg_end: Tick) -> Option<filmcraft_project::TrackItem> {
    if it.end() <= seg_start || it.start >= seg_end || it.duration <= Tick::ZERO {
        return None;
    }
    let mut out = it.clone();
    let head = (seg_start - it.start).max(Tick::ZERO);
    let tail = (it.end() - seg_end).max(Tick::ZERO);
    let speed = it.speed.abs().max(0.01);
    if head > Tick::ZERO && !it.reverse && it.frame_hold.is_none() {
        out.source_in += Tick((head.0 as f64 * speed).round() as i64);
    }
    if tail > Tick::ZERO && it.reverse && it.frame_hold.is_none() {
        out.source_in += Tick((tail.0 as f64 * speed).round() as i64);
    }
    out.start = it.start.max(seg_start) - seg_start;
    out.duration = it.duration - head - tail;
    if out.duration <= Tick::ZERO {
        return None;
    }
    out.markers.retain(|m| m.start >= seg_start && m.start < seg_end);
    for m in &mut out.markers {
        m.start -= seg_start;
    }
    Some(out)
}

/// Centre-crop fallback: scale a video clip to cover 1080×1920, centred. Returns
/// false when the clip has no resolvable video stream (nested/graphic/audio).
fn centre_crop(p: &filmcraft_project::Project, it: &mut filmcraft_project::TrackItem) -> bool {
    let Some((_, media, _)) = p.resolve_media(it.item) else { return false };
    let Some(v) = &media.info.video else { return false };
    if v.width == 0 || v.height == 0 {
        return false;
    }
    let (sw, sh) = (v.width as f64, v.height as f64);
    if ((sw / sh) - (SHORT_W as f64 / SHORT_H as f64)).abs() < 0.01 {
        return true; // already 9:16
    }
    let fit = if it.scale_to_frame { (SHORT_W as f64 / sw).min(SHORT_H as f64 / sh) } else { 1.0 };
    let cover = (SHORT_W as f64 / sw).max(SHORT_H as f64 / sh) / fit.max(1e-9);
    if it.effect("motion").is_none() {
        if let Some(def) = filmcraft_project::find_effect("motion") {
            it.effects.insert(0, def.instance());
        }
    }
    let Some(motion) = it.effect_mut("motion") else { return false };
    motion.enabled = true;
    if let Some(scale) = motion.param_mut("scale") {
        *scale = Param::new(ParamValue::Float(cover * 100.0));
    }
    if let Some(uniform) = motion.param_mut("uniform_scale") {
        *uniform = Param::new(ParamValue::Bool(true));
    }
    if let Some(position) = motion.param_mut("position") {
        *position = Param::new(ParamValue::Vec2(filmcraft_geom::Vec2::new(SHORT_W as f64 / 2.0, SHORT_H as f64 / 2.0)));
    }
    true
}

/// Build the independent 9:16 sequence for one candidate inside one project edit.
/// Returns (new sequence id, presenter clip ids eligible for Smart Reframe, warnings).
fn build_short(
    s: &mut Session,
    source_id: ItemId,
    cand: &Candidate,
    words: &[SeqWord],
    language: &str,
    title: &str,
    with_captions: bool,
) -> Result<(ItemId, Vec<ClipId>, Vec<String>)> {
    let source = s.project.sequence(source_id).cloned().ok_or(EngineError::NoSequence)?;
    let source_name = s.project.item(source_id).map(|i| i.name.clone()).unwrap_or_default();
    let rate = source.settings.frame_rate;
    let seg_words: Vec<SeqWord> = words[cand.words.clone()]
        .iter()
        .map(|w| {
            let mut w = w.clone();
            w.start = (w.start - cand.start).max(Tick::ZERO);
            w.end = (w.end - cand.start).max(w.start);
            w
        })
        .collect();
    let language = language.to_string();
    let name: String = format!("Short — {title}").chars().take(70).collect();
    let (seg_start, seg_end) = (cand.start, cand.end);
    s.edit("Shorts: Generate", move |p, state| {
        let mut seq: Sequence = source.clone();
        seq.settings.width = SHORT_W;
        seq.settings.height = SHORT_H;
        seq.settings.par = (1, 1);
        seq.settings.preset = "Vertical 1080x1920 (Shorts)".into();
        seq.mark_in = None;
        seq.mark_out = None;
        seq.work_area = None;
        seq.multicam = None;
        seq.merged = None;
        seq.split = Default::default();
        seq.caption_tracks.clear(); // fresh kinetic captions below, rebased to the segment
        seq.markers.retain(|m| m.start >= seg_start && m.start < seg_end);
        for m in &mut seq.markers {
            m.start -= seg_start;
        }
        let mut warnings: Vec<String> = Vec::new();
        for track in seq.video_tracks.iter_mut().chain(seq.audio_tracks.iter_mut()) {
            track.locked = false; // the copy is a new sequence; source locks stay on the source
            let kept_ids: Vec<ClipId> = track.items.iter().filter(|it| it.end() > seg_start && it.start < seg_end).map(|it| it.id).collect();
            track.items = track.items.iter().filter_map(|it| trim_item(it, seg_start, seg_end)).collect();
            track.transitions.retain(|t| {
                t.from.is_none_or(|f| kept_ids.contains(&f)) && t.to.is_none_or(|t2| kept_ids.contains(&t2)) && t.start >= seg_start && t.start < seg_end
            });
            for t in &mut track.transitions {
                t.start -= seg_start;
            }
        }
        // Centre-crop fallback first; Smart Reframe overwrites it when it can run.
        let mut presenter: Vec<ClipId> = Vec::new();
        for track in seq.video_tracks.iter_mut() {
            for it in track.items.iter_mut() {
                if !it.enabled {
                    continue;
                }
                let media_kind = p.resolve_media(it.item).map(|(_, m, _)| m.info.kind);
                match media_kind {
                    Some(MediaKind::Movie) | Some(MediaKind::Still) | Some(MediaKind::ImageSequence) | Some(MediaKind::Synthetic) => {
                        if !centre_crop(p, it) {
                            warnings.push(format!("«{}» could not be centre-cropped (no video stream resolved)", it.name));
                        }
                        if media_kind == Some(MediaKind::Movie) && !it.reverse && it.frame_hold.is_none() {
                            presenter.push(it.id);
                        }
                    }
                    _ => warnings.push(format!("«{}» is nested/graphic — left unreframed in the Short", it.name)),
                }
            }
        }
        // Kinetic captions from the segment's own words (word timings kept).
        if with_captions {
            let rules = tx::CaptionRules {
                max_chars: 22,
                lines: 2,
                min_duration: Tick::from_seconds_f64(0.8),
                max_duration: Tick::from_seconds_f64(4.0),
                gap_frames: 0,
                break_pause: Tick::from_seconds_f64(0.9),
            };
            let blocks = tx::caption_blocks(&seg_words, &rules, rate);
            let mut track = CaptionTrack::new(TrackId(p.alloc_id()), "Shorts Captions".into(), CaptionFormat::Subtitle);
            track.language = language.clone();
            if let Some(preset) = filmcraft_project::kinetic_preset("shorts-highlight") {
                track.style.kinetic = preset.kinetic;
                if let Some(font) = preset.font {
                    track.style.font = font.into();
                }
                if let Some(size) = preset.size {
                    track.style.size = size;
                }
            }
            track.captions = blocks
                .iter()
                .map(|b| Caption {
                    id: ClipId(p.alloc_id()),
                    start: b.start,
                    duration: (b.end - b.start).max(Tick(1)),
                    text: b.text.clone(),
                    speaker: b.speaker.clone(),
                    cue_id: None,
                    settings: String::new(),
                    words: b.word_spans.clone(),
                })
                .collect();
            seq.caption_tracks.insert(0, track);
        }
        seq.reassign_ids(&mut || p.alloc_id());
        // Presenter ids changed under reassign; collect them again from the copy:
        // movie clips on video tracks that can be face-tracked.
        presenter.clear();
        for track in &seq.video_tracks {
            for it in &track.items {
                if it.enabled
                    && !it.reverse
                    && it.frame_hold.is_none()
                    && p.resolve_media(it.item).is_some_and(|(_, m, _)| m.info.kind == MediaKind::Movie && m.info.video.is_some())
                {
                    presenter.push(it.id);
                }
            }
        }
        seq.check().map_err(EngineError::Other)?;
        let id = p.add_item(&name, Label::Forest, ItemKind::Sequence(std::sync::Arc::new(seq)), None);
        let _ = source_name;
        state.active_sequence = Some(id);
        if !state.open_sequences.contains(&id) {
            state.open_sequences.push(id);
        }
        state.selection.clear();
        state.caption_selection.clear();
        Ok((id, presenter, warnings))
    })
}

fn generate_one(s: &mut Session, source_id: ItemId, cand: &Candidate, words: &[SeqWord], language: &str, opts: &GenOpts) -> Result<Value> {
    let title = opts.title.clone().unwrap_or_else(|| cand.hook.clone());
    let (seq_id, presenter, mut warnings) = build_short(s, source_id, cand, words, language, &title, opts.captions)?;
    // The generated Short is active now; title card + reframe + cleanup run on it and
    // fold into the batch's single undo step (see propose()).
    let mut reframed = false;
    if opts.title_card {
        let payload = json!({
            "template": "builtin:ar-shorts-title",
            "values": {"title": title, "kicker": "", "subtitle": ""},
            "time": 0,
        });
        if let Err(e) = s.execute("graphics.template.apply", payload) {
            warnings.push(format!("Shorts title template was not applied: {e}"));
        }
    }
    if opts.reframe {
        if presenter.is_empty() {
            warnings.push("no presenter clip to face-track — centre-crop fallback kept".into());
        } else {
            let payload = json!({
                "clips": presenter.iter().map(|c| c.0).collect::<Vec<_>>(),
                "aspect": "9:16",
                "subject": "auto",
                "keepOutBottom": 0.22,
                "keepOutRight": 0.12,
                "wait": true,
            });
            match s.execute("clip.smartReframe", payload) {
                Ok(r) => {
                    reframed = r["applied"].as_bool().unwrap_or(false) || r["clips"].as_array().is_some_and(|c| !c.is_empty());
                    if !reframed {
                        warnings.push("Smart Reframe found no face track — centre-crop fallback kept".into());
                    }
                }
                Err(e) => warnings.push(format!("Smart Reframe could not run ({e}) — centre-crop fallback kept")),
            }
        }
    } else {
        warnings.push("reframe disabled for this Short — centre-crop fallback kept".into());
    }
    let mut cleanup_applied = false;
    if opts.cleanup {
        let fillers = s.execute("transcript.removeFillers", json!({}));
        let pauses = s.execute("transcript.removePauses", json!({"minSeconds": 1.2, "keepSeconds": 0.15}));
        match (fillers, pauses) {
            (Ok(_), Ok(_)) => cleanup_applied = true,
            (Err(e), _) | (_, Err(e)) => warnings.push(format!("cleanup was not fully applied: {e}")),
        }
    }
    let (w, h, dur) = s.project.sequence(seq_id).map(|q| (q.settings.width, q.settings.height, secs(q.duration()))).unwrap_or((SHORT_W, SHORT_H, 0.0));
    Ok(json!({
        "id": cand.id,
        "sequence": seq_id.0,
        "name": s.project.item(seq_id).map(|i| i.name.clone()).unwrap_or_default(),
        "title": title,
        "width": w,
        "height": h,
        "durationSeconds": (dur * 10.0).round() / 10.0,
        "captions": opts.captions,
        "kineticPreset": if opts.captions { json!("shorts-highlight") } else { Value::Null },
        "reframed": reframed,
        "cleanupApplied": cleanup_applied,
        "warnings": warnings,
    }))
}

fn propose(s: &mut Session, p: &Value) -> Result<Value> {
    let dry_run = bool_p(p, "dryRun").unwrap_or(false);
    let confirm = p.get("confirm").and_then(Value::as_array).cloned();
    if !dry_run && confirm.is_none() {
        return Err(bad(CMD, "preview with `dryRun: true` first, then generate accepted candidates via `confirm` (assisted mode: nothing auto-generates)"));
    }
    let target = f64_p(p, "targetSeconds").unwrap_or(45.0);
    if !(15.0..=60.0).contains(&target) {
        return Err(bad(CMD, "`targetSeconds` must be between 15 and 60 (typical Shorts targets: 30, 45, 60)"));
    }
    let max = p.get("maxCandidates").and_then(Value::as_u64).map(|n| (n as usize).clamp(1, 50)).unwrap_or(8);
    let source_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let words = crate::transcript::sequence_words(s);
    if words.is_empty() {
        return Err(bad(CMD, "the sequence has no transcript; transcribe first so candidates can cite the spoken words"));
    }
    let language = crate::transcript::sequence_language(s, &words);
    let candidates = analyse(&words, &Opts { target, max });

    let mut generated: Vec<Value> = Vec::new();
    if let Some(confirm) = &confirm {
        // Resolve every confirm first: an unknown id refuses the whole batch.
        let mut batch: Vec<(&Candidate, GenOpts)> = Vec::new();
        for entry in confirm {
            let id = entry.get("id").and_then(Value::as_str).ok_or_else(|| bad(CMD, "`confirm` entries need an `id`"))?;
            let Some(cand) = candidates.iter().find(|c| c.id == id) else {
                return Err(bad(CMD, format!("no candidate `{id}` in the current analysis; preview again and confirm from the current candidates")));
            };
            if batch.iter().any(|(c, _)| c.id == cand.id) {
                continue;
            }
            batch.push((
                cand,
                GenOpts {
                    title: entry.get("title").and_then(Value::as_str).map(str::to_string).filter(|t| !t.trim().is_empty()),
                    cleanup: entry.get("cleanup").and_then(Value::as_bool).unwrap_or(false),
                    reframe: entry.get("reframe").and_then(Value::as_bool).unwrap_or(true),
                    title_card: entry.get("titleCard").and_then(Value::as_bool).unwrap_or(true),
                    captions: entry.get("captions").and_then(Value::as_bool).unwrap_or(true),
                },
            ));
        }
        if !batch.is_empty() {
            let before = s.history.undo.len();
            for (cand, opts) in &batch {
                match generate_one(s, source_id, cand, &words, &language, opts) {
                    Ok(v) => generated.push(v),
                    Err(e) => {
                        fold_undo(s, before, "Shorts: Generate");
                        if s.history.undo.len() > before {
                            let _ = s.execute("edit.undo", json!({}));
                        }
                        s.state.active_sequence = Some(source_id);
                        return Err(bad(CMD, format!("candidate `{}` failed and the batch was rolled back: {e}", cand.id)));
                    }
                }
            }
            fold_undo(s, before, "Shorts: Generate");
            s.toast(format!("Shorts: {} independent 9:16 sequence(s) generated (one undo step)", generated.len()));
        }
    }
    Ok(json!({
        "dryRun": dry_run,
        "mode": "assisted",
        "engine": "rule-based",
        "note": "Rule-based Shorts generator v1: deterministic rules over transcript evidence (hook, completeness, ending, retention, duration fit). Hook/title text is the opening sentence's own words, verbatim — never invented. An LLM scorer is a future external-cost decision (spec §31), not included here. No music is added or touched.",
        "targetSeconds": target,
        "generated": generated.len(),
        "generatedShorts": generated,
        "candidates": candidates.iter().map(Candidate::json).collect::<Vec<_>>(),
    }))
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "Shorts Generator…",
        menu: &["Sequence"],
        shortcut: None,
        params: r#"{"dryRun":bool? (analyse and propose and change nothing),"targetSeconds":15..60=45 (typical 30|45|60),"maxCandidates":1..50=8,"confirm":[{"id":str,"title":str? (default: verbatim hook),"cleanup":bool=false (opt-in filler/pause cleanup inside the Short),"reframe":bool=true (Smart Reframe with centre-crop fallback),"titleCard":bool=true,"captions":bool=true}]? (accepted candidates only; each becomes a NEW independent 1080x1920 sequence with source untouched; batch is ONE grouped undo and rolled back whole if any fails)}"#,
        enabled: has_seq,
        run: propose,
        journal: true,
        named: crate::commands::NamedKeys::NONE,
    }]
}

#[cfg(test)]
mod tests;
