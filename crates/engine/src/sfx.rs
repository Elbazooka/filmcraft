//! SFX Intelligence v1 (`sfx.propose`, spec §9): scene-based sound-design proposals
//! over the sequence transcript, video cuts, chapter markers and title graphics —
//! ambience bed per scene with rise/fall/stop automation, whooshes on transitions,
//! risers into reveals, hits on emphasis, heartbeat under dread lines, and echo
//! (keyframed Delay mix) on flagged scary lines.
//!
//! **Licensing:** every sound is procedurally synthesized by
//! `filmcraft_audio_dsp::sfx` — original DSP, no third-party sample, labelled
//! `synthesized/original` in every proposal and asset name. Pixabay / Mixkit /
//! Freesound search is a future decision needing API keys and per-file licence
//! verification (spec §9/§31); it is stated in the result, never faked.
//!
//! **No music ever (§32):** the synth catalogue has only SFX and Ambience categories;
//! there is no music kind to propose or place. Levels are stated as target RMS
//! relative to narration and every placed clip carries ducking keyframes under
//! speech, so effects never cover the narrator.
//!
//! Assisted mode (§26): preview by default; applying needs an explicit per-proposal
//! `confirm` list (never pre-checked in the dialog). Confirmed proposals render WAV
//! assets into the project media folder, place clips on SFX / SFX Beds tracks with
//! volume automation, and fold into ONE grouped undo step; any failure rolls the
//! whole batch back. Confidence is capped at 0.97 (§29); uncertain transcript words
//! never trigger a proposal (§6).

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Value, json};

use filmcraft_audio_dsp::sfx::{SfxKind, SfxParams, catalogue, render};
use filmcraft_edit::transcript::{SeqWord, filler_match_key};
use filmcraft_project::essential::{self as es, AudioType, EssentialSound};
use filmcraft_project::{ClipId, ItemId, ItemKind, MarkerKind, ParamValue, TrackId, TrackKind, find_effect};
use filmcraft_time::{TICKS_PER_SECOND, Tick, TimeRange};

use crate::commands::{CommandSpec, bad, bool_p, has_seq, str_p};
use crate::{EngineError, Result, Session};

const CMD: &str = "sfx.propose";
const MAX_CONFIDENCE: f64 = 0.97;
const UNCERTAIN: f32 = 0.60;
/// Assumed narration RMS for the stated relative level (the clip gain itself is
/// computed from the rendered asset's measured RMS, not from this assumption).
const NARRATION_RMS_DBFS: f64 = -20.0;
/// Longest single bed asset; longer scenes tile the loop-crossfaded asset.
const MAX_BED_ASSET_S: f64 = 90.0;

fn secs(t: Tick) -> f64 {
    t.0 as f64 / TICKS_PER_SECOND as f64
}
fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Intensity {
    Subtle,
    Standard,
    Intense,
}

impl Intensity {
    fn parse(p: &Value) -> Result<Intensity> {
        match str_p(p, "intensity").unwrap_or("standard") {
            "subtle" => Ok(Intensity::Subtle),
            "standard" => Ok(Intensity::Standard),
            "intense" => Ok(Intensity::Intense),
            other => Err(bad(CMD, format!("unknown `intensity` `{other}` (subtle, standard, intense)"))),
        }
    }
    fn label(self) -> &'static str {
        match self {
            Intensity::Subtle => "subtle",
            Intensity::Standard => "standard",
            Intensity::Intense => "intense",
        }
    }
    /// Synth intensity 0..1.
    fn synth(self) -> f64 {
        match self {
            Intensity::Subtle => 0.35,
            Intensity::Standard => 0.55,
            Intensity::Intense => 0.8,
        }
    }
    /// Target RMS (dBFS) per proposal kind: beds far under narration, hits closest.
    fn target_rms(self, kind: &str) -> f64 {
        let base = match kind {
            "bed" => -40.0,
            "heartbeat" => -34.0,
            "riser" => -28.0,
            "whoosh" => -26.0,
            "hit" => -20.0,
            _ => -30.0,
        };
        base + match self {
            Intensity::Subtle => -4.0,
            Intensity::Standard => 0.0,
            Intensity::Intense => 4.0,
        }
    }
    fn duck_db(self, bed: bool) -> f64 {
        match (self, bed) {
            (Intensity::Subtle, true) => 12.0,
            (Intensity::Subtle, false) => 8.0,
            (Intensity::Standard, true) => 10.0,
            (Intensity::Standard, false) => 6.0,
            (Intensity::Intense, true) => 8.0,
            (Intensity::Intense, false) => 4.0,
        }
    }
    fn whoosh_min_gap(self) -> f64 {
        match self {
            Intensity::Subtle => 12.0,
            Intensity::Standard => 6.0,
            Intensity::Intense => 3.0,
        }
    }
    fn riser_s(self) -> f64 {
        match self {
            Intensity::Subtle => 1.8,
            Intensity::Standard => 2.5,
            Intensity::Intense => 3.5,
        }
    }
}

#[derive(Clone, Copy)]
struct Opts {
    intensity: Intensity,
    beds: bool,
    transitions: bool,
    emphasis: bool,
    echo: bool,
}

/// One sound-design proposal. `automation` is (absolute seconds, dB offset from base).
#[derive(Clone, Debug)]
struct Proposal {
    id: String,
    kind: &'static str,
    sound: Option<SfxKind>,
    start: f64,
    end: f64,
    confidence: f64,
    evidence: String,
    reasons: Vec<String>,
    automation: Vec<(f64, f64)>,
    echo_clip: Option<ClipId>,
}

impl Proposal {
    fn json(&self, intensity: Intensity) -> Value {
        let target = intensity.target_rms(self.kind);
        json!({
            "id": self.id,
            "kind": self.kind,
            "sound": self.sound.map(|k| k.id()),
            "soundLabel": self.sound.map(|k| k.label()),
            "category": self.sound.map(|k| k.category().label()),
            "licence": self.sound.map(|k| k.licence()),
            "start": round2(self.start),
            "end": round2(self.end),
            "durationSeconds": round2(self.end - self.start),
            "targetRmsDbfs": round2(target),
            "levelRelativeToNarrationDb": round2(target - NARRATION_RMS_DBFS),
            "duckDb": intensity.duck_db(self.kind == "bed"),
            "confidence": round2(self.confidence.min(MAX_CONFIDENCE)),
            "evidence": self.evidence,
            "reasons": self.reasons,
            "automation": self.automation.iter().map(|(t, db)| json!({"at": round2(*t), "offsetDb": round2(*db)})).collect::<Vec<_>>(),
            "echoClip": self.echo_clip.map(|c| c.0),
        })
    }
}

// ----------------------------------------------------------------------------------- analysis

const SCARY: &[&str] = &[
    "جن", "جني", "الجن", "شيطان", "شياطين", "موت", "مات", "قتل", "قتيل", "جثة", "دم", "صرخة", "صريخ", "ظلام", "قبر", "مقبرة", "لعنة", "ملعون",
    "اختفى", "اختفاء", "روح", "أشباح", "شبح", "مرعب", "رعب", "خوف", "فزع", "هلع", "ساحر", "سحر", "مسكون", "مهجور", "وحش", "وحوش", "دفن",
    "مدفون", "نعش", "كفن", "ghost", "demon", "death", "kill", "blood", "scream", "dark", "grave", "curse", "haunted", "disappear", "corpse",
    "terror",
];
const NEGATION: &[&str] = &["أبدا", "أبدًا", "مستحيل", "لن", "ليس", "مفيش", "عمره", "never", "impossible"];
const NIGHT_CTX: &[&str] = &["ليل", "الليل", "منتصف", "القمر", "نجوم", "مقبرة", "قبر", "مهجور", "ظلام"];
const WIND_CTX: &[&str] = &["رياح", "ريح", "صحراء", "بحر", "جبل", "عاصفة", "مطر", "غابة", "خارج"];

fn keys(words: &[SeqWord]) -> Vec<String> {
    words.iter().map(|w| filler_match_key(&w.text)).collect()
}

fn in_list(list: &[&str], key: &str) -> bool {
    list.iter().any(|w| filler_match_key(w) == key)
}

/// Sentence ranges over word indices: split on long gaps and terminal punctuation.
fn sentences(words: &[SeqWord]) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0usize;
    for i in 0..words.len() {
        let terminal = words[i].text.trim_end().ends_with(['.', '؟', '!', '…']);
        let gap = words.get(i + 1).is_some_and(|n| secs(n.start) - secs(words[i].end) > 0.8);
        if terminal || gap || i + 1 == words.len() {
            out.push(start..i + 1);
            start = i + 1;
        }
    }
    out.into_iter().filter(|r| !r.is_empty()).collect()
}

/// Speech regions (merged word ranges) — ducking follows these.
fn speech_regions(words: &[SeqWord]) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = Vec::new();
    for w in words {
        let (a, b) = (secs(w.start), secs(w.end));
        match out.last_mut() {
            Some((_, e)) if a - *e < 0.4 => *e = (*e).max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// Scenes between cuts; short scenes merge into the previous one.
fn scenes(cuts: &[f64], duration: f64) -> Vec<(f64, f64)> {
    let mut bounds: Vec<f64> = vec![0.0];
    for c in cuts {
        if *c > 0.5 && *c < duration - 0.5 && bounds.last().is_none_or(|b| c - b > 0.5) {
            bounds.push(*c);
        }
    }
    bounds.push(duration);
    let mut out: Vec<(f64, f64)> = Vec::new();
    for w in bounds.windows(2) {
        match out.last_mut() {
            Some((_, e)) if w[1] - w[0] < 5.0 => *e = w[1],
            _ => out.push((w[0], w[1])),
        }
    }
    out
}

struct Moment {
    at: f64,
    label: String,
}

/// The deterministic proposal rules. Pure over measured inputs so tests pin behaviour.
fn analyse(
    words: &[SeqWord],
    cuts: &[f64],
    chapters: &[Moment],
    titles: &[Moment],
    duration: f64,
    opts: Opts,
) -> Vec<Proposal> {
    let inten = opts.intensity;
    let ks = keys(words);
    let sents = sentences(words);
    let mut props: Vec<Proposal> = Vec::new();
    #[allow(clippy::too_many_arguments)]
    let push = |props: &mut Vec<Proposal>,
                kind: &'static str,
                sound: Option<SfxKind>,
                start: f64,
                end: f64,
                confidence: f64,
                evidence: String,
                reasons: Vec<String>,
                automation: Vec<(f64, f64)>,
                echo_clip: Option<ClipId>| {
        props.push(Proposal {
            id: String::new(),
            kind,
            sound,
            start: start.max(0.0),
            end: end.min(duration.max(start + 0.1)),
            confidence: confidence.min(MAX_CONFIDENCE),
            evidence,
            reasons,
            automation,
            echo_clip,
        });
    };

    // Scary/emphasis sentences first: beds and risers key off their moments.
    struct Scary {
        start: f64,
        end: f64,
        hits: Vec<String>,
        negations: usize,
        clip: ClipId,
        text: String,
        pause_before: f64,
    }
    let mut scary: Vec<Scary> = Vec::new();
    for (si, r) in sents.iter().enumerate() {
        let mut hits = Vec::new();
        let mut negations = 0;
        for i in r.clone() {
            if words[i].confidence < UNCERTAIN {
                continue;
            }
            if in_list(SCARY, &ks[i]) {
                hits.push(words[i].text.clone());
            }
            if in_list(NEGATION, &ks[i]) {
                negations += 1;
            }
        }
        if hits.is_empty() && negations < 2 {
            continue;
        }
        let pause_before = if si == 0 {
            0.0
        } else {
            secs(words[r.start].start) - secs(words[sents[si - 1].end - 1].end)
        };
        scary.push(Scary {
            start: secs(words[r.start].start),
            end: secs(words[r.end - 1].end),
            hits,
            negations,
            clip: words[r.start].clip,
            text: words[r.clone()].iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" "),
            pause_before,
        });
    }

    // ---- beds: one per scene, crossfaded, rising into and stopping at scary moments.
    if opts.beds {
        for (idx, (a, b)) in scenes(cuts, duration).iter().enumerate() {
            if b - a < 3.0 {
                continue;
            }
            let scene_words: Vec<usize> = (0..words.len()).filter(|&i| secs(words[i].start) >= *a && secs(words[i].start) < *b).collect();
            let night = scene_words.iter().filter(|&&i| in_list(NIGHT_CTX, &ks[i])).count();
            let wind = scene_words.iter().filter(|&&i| in_list(WIND_CTX, &ks[i])).count();
            let (sound, why) = if night > 0 && night >= wind {
                (SfxKind::NightBed, "night/grave words in this scene")
            } else if wind > 0 {
                (SfxKind::WindBed, "exterior/weather words in this scene")
            } else if idx % 3 == 2 {
                (SfxKind::WindBed, "bed varies every third scene so the background changes with the scene")
            } else {
                (SfxKind::RoomToneBed, "interior default: quiet room tone under narration")
            };
            let start = if idx == 0 { *a } else { (a - 1.0).max(0.0) };
            let end = if *b >= duration - 0.01 { *b } else { (b + 1.0).min(duration) };
            let mut automation = vec![(start, -24.0), ((start + 2.0).min(end), 0.0)];
            let mut reasons = vec![why.to_string(), "crossfades with neighbouring scene beds".into(), "ducks under narration".into()];
            for s in scary.iter().filter(|s| s.start >= *a && s.start < *b) {
                // Rise into the moment, stop dead on it, then return — the user's
                // rising/falling/stopping background rule, as editable keyframes.
                automation.push(((s.start - 3.0).max(start), 0.0));
                automation.push(((s.start - 0.15).max(start), 4.0));
                automation.push((s.start, -30.0));
                automation.push(((s.start + 0.9).min(end), 0.0));
                reasons.push(format!("rises into, stops at, and returns after the scary line at {:.1}s", s.start));
            }
            automation.push(((end - 2.0).max(start), 0.0));
            automation.push((end, -24.0));
            automation.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));
            push(
                &mut props,
                "bed",
                Some(sound),
                start,
                end,
                0.72,
                format!("scene {:.1}–{:.1}s", a, b),
                reasons,
                automation,
                None,
            );
        }
    }

    // ---- transitions: whoosh centred on cuts and title graphics.
    if opts.transitions {
        let mut last = f64::NEG_INFINITY;
        let mut moments: Vec<(f64, String, f64)> = cuts.iter().map(|c| (*c, format!("video cut at {c:.1}s"), 0.8)).collect();
        moments.extend(titles.iter().map(|t| (t.at, format!("title graphic \"{}\"", t.label), 0.78)));
        moments.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));
        for (at, evidence, conf) in moments {
            if at < 0.6 || at > duration - 0.6 || at - last < inten.whoosh_min_gap() {
                continue;
            }
            if chapters.iter().any(|c| (c.at - at).abs() < 1.0) {
                continue; // chapters get riser+hit instead, never both
            }
            last = at;
            let dur = 0.9;
            push(
                &mut props,
                "whoosh",
                Some(SfxKind::Whoosh),
                at - dur / 2.0,
                at + dur / 2.0,
                conf,
                evidence,
                vec!["whoosh centred on the transition".into(), "ducks under narration".into()],
                Vec::new(),
                None,
            );
        }
    }

    // ---- chapters: riser into the chapter, hit on it.
    if opts.emphasis {
        for c in chapters {
            if c.at < 0.3 || c.at > duration - 0.3 {
                continue;
            }
            let rd = inten.riser_s();
            if c.at - rd >= 0.0 {
                push(
                    &mut props,
                    "riser",
                    Some(SfxKind::Riser),
                    c.at - rd,
                    c.at,
                    0.74,
                    format!("chapter marker \"{}\" at {:.1}s", c.label, c.at),
                    vec!["riser ends exactly on the chapter reveal".into()],
                    Vec::new(),
                    None,
                );
            }
            push(
                &mut props,
                "hit",
                Some(SfxKind::Hit),
                c.at,
                c.at + 1.6,
                0.76,
                format!("chapter marker \"{}\" at {:.1}s", c.label, c.at),
                vec!["impact lands on the chapter reveal".into()],
                Vec::new(),
                None,
            );
        }
    }

    // ---- emphasis: hit + echo (+ heartbeat / riser) on scary lines, density-capped.
    if opts.emphasis || opts.echo {
        let mut last_hit = f64::NEG_INFINITY;
        let mut last_echo = f64::NEG_INFINITY;
        for s in &scary {
            let conf = (0.68 + 0.07 * s.hits.len() as f64 + 0.03 * s.negations as f64).min(0.92);
            if opts.emphasis && s.start - last_hit >= 8.0 {
                last_hit = s.start;
                if s.pause_before >= 1.2 {
                    let rd = inten.riser_s();
                    if s.start - rd >= 0.0 {
                        push(
                            &mut props,
                            "riser",
                            Some(SfxKind::Riser),
                            s.start - rd,
                            s.start,
                            conf - 0.04,
                            s.text.clone(),
                            vec![format!("{:.1}s pause before the line: riser fills the suspense gap", s.pause_before)],
                            Vec::new(),
                            None,
                        );
                    }
                }
                push(
                    &mut props,
                    "hit",
                    Some(SfxKind::Hit),
                    s.start,
                    s.start + 1.6,
                    conf,
                    s.text.clone(),
                    vec![format!("scary/emphasis words: {}", s.hits.join("، ")), "ducks under narration".into()],
                    Vec::new(),
                    None,
                );
                if s.hits.len() >= 2 && inten != Intensity::Subtle {
                    push(
                        &mut props,
                        "heartbeat",
                        Some(SfxKind::Heartbeat),
                        s.start,
                        (s.end + 2.0).min(s.start + 12.0),
                        conf - 0.08,
                        s.text.clone(),
                        vec!["heartbeat under a dread line, well under the voice".into()],
                        Vec::new(),
                        None,
                    );
                }
            }
            if opts.echo && !s.hits.is_empty() && s.start - last_echo >= 15.0 {
                last_echo = s.start;
                push(
                    &mut props,
                    "echo",
                    None,
                    s.start,
                    s.end,
                    conf - 0.05,
                    s.text.clone(),
                    vec![
                        format!("echo send on the scary line ({})", s.hits.join("، ")),
                        "keyframed Delay mix on the narration clip; dry voice untouched".into(),
                    ],
                    Vec::new(),
                    Some(s.clip),
                );
            }
        }
    }

    props.sort_by(|a, b| {
        a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal).then(a.kind.cmp(b.kind))
    });
    for (i, p) in props.iter_mut().enumerate() {
        p.id = format!("sfx-{}", i + 1);
    }
    props
}

// -------------------------------------------------------------------------------------- apply

/// Volume keyframes (absolute seconds, dB) for one placed clip: base gain +
/// automation offset + ducking under speech regions, sampled at every critical time.
fn envelope_keyframes(
    start: f64,
    end: f64,
    base_db: f64,
    automation: &[(f64, f64)],
    speech: &[(f64, f64)],
    duck_db: f64,
) -> Vec<(f64, f64)> {
    let fade = 0.35;
    let offset_at = |t: f64| -> f64 {
        if automation.is_empty() {
            return 0.0;
        }
        if t <= automation[0].0 {
            return automation[0].1;
        }
        for w in automation.windows(2) {
            if t <= w[1].0 {
                let span = (w[1].0 - w[0].0).max(1e-6);
                return w[0].1 + (w[1].1 - w[0].1) * ((t - w[0].0) / span);
            }
        }
        automation[automation.len() - 1].1
    };
    let duck_at = |t: f64| -> f64 {
        let mut f = 0.0f64;
        for (a, b) in speech {
            if t >= *a && t <= *b {
                f = 1.0;
            } else if t > a - fade && t < *a {
                f = f.max((t - (a - fade)) / fade);
            } else if t > *b && t < b + fade {
                f = f.max(1.0 - (t - b) / fade);
            }
        }
        -duck_db * f
    };
    let mut times: Vec<f64> = vec![start, end];
    for (t, _) in automation {
        if *t > start && *t < end {
            times.push(*t);
        }
    }
    for (a, b) in speech {
        for t in [a - fade, *a, *b, b + fade] {
            if t > start && t < end {
                times.push(t);
            }
        }
    }
    times.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
    times.dedup_by(|b, a| (*b - *a).abs() < 0.02);
    times.iter().map(|t| (*t, base_db + offset_at(*t) + duck_at(*t))).collect()
}

fn gather(s: &Session) -> Result<(Vec<SeqWord>, Vec<f64>, Vec<Moment>, Vec<Moment>, f64)> {
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let duration = secs(seq.duration());
    if duration < 1.0 {
        return Err(bad(CMD, "the sequence is empty; add clips before proposing sound design"));
    }
    let mut cuts: Vec<f64> = Vec::new();
    let mut titles: Vec<Moment> = Vec::new();
    for track in &seq.video_tracks {
        for it in &track.items {
            if !it.enabled {
                continue;
            }
            cuts.push(secs(it.start));
            if matches!(s.project.item(it.item).map(|i| &i.kind), Some(ItemKind::Graphic { .. })) {
                titles.push(Moment { at: secs(it.start), label: it.name.clone() });
            }
        }
    }
    cuts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    cuts.dedup_by(|b, a| (*b - *a).abs() < 0.05);
    let chapters = seq
        .markers
        .iter()
        .filter(|m| m.kind == MarkerKind::Chapter)
        .map(|m| Moment { at: secs(m.start), label: m.name.clone() })
        .collect();
    Ok((crate::transcript::sequence_words(s), cuts, chapters, titles, duration))
}

fn opts_of(p: &Value) -> Result<Opts> {
    Ok(Opts {
        intensity: Intensity::parse(p)?,
        beds: bool_p(p, "beds").unwrap_or(true),
        transitions: bool_p(p, "transitions").unwrap_or(true),
        emphasis: bool_p(p, "emphasis").unwrap_or(true),
        echo: bool_p(p, "echo").unwrap_or(true),
    })
}

/// Greedy lane assignment: proposal index → lane, per group (beds / one-shots).
fn lanes(props: &[&Proposal]) -> Vec<usize> {
    let mut lane_ends: Vec<f64> = Vec::new();
    props
        .iter()
        .map(|p| {
            match lane_ends.iter().position(|e| *e <= p.start + 0.01) {
                Some(i) => {
                    lane_ends[i] = p.end;
                    i
                }
                None => {
                    lane_ends.push(p.end);
                    lane_ends.len() - 1
                }
            }
        })
        .collect()
}

fn apply(s: &mut Session, p: &Value, accepted: &[Proposal], speech: &[(f64, f64)], intensity: Intensity) -> Result<Value> {
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let sr = seq.settings.sample_rate.max(1);
    let seq_rate = seq.settings.frame_rate;

    // Echo pre-checks: clip exists, unlocked, no existing animated Delay mix to clobber.
    for prop in accepted.iter().filter(|x| x.kind == "echo") {
        let clip = prop.echo_clip.ok_or_else(|| bad(CMD, "echo proposal has no narration clip"))?;
        let (track, it) = seq.find_item(clip).ok_or_else(|| bad(CMD, format!("echo target clip {} no longer exists", clip.0)))?;
        if seq.audio_tracks.iter().any(|t| t.id == track && t.locked) {
            return Err(bad(CMD, format!("\"{}\" is on a locked track; unlock it to add echo", it.name)));
        }
        if let Some(par) = it.effect("delay").and_then(|e| e.param("mix"))
            && par.is_animated()
        {
            return Err(bad(CMD, format!("\"{}\" already has animated Delay mix; remove it before applying echo", it.name)));
        }
    }

    let placeable: Vec<&Proposal> = accepted.iter().filter(|x| x.sound.is_some()).collect();
    let beds: Vec<&Proposal> = placeable.iter().copied().filter(|x| x.kind == "bed").collect();
    let shots: Vec<&Proposal> = placeable.iter().copied().filter(|x| x.kind != "bed").collect();
    let bed_lanes = lanes(&beds);
    let shot_lanes = lanes(&shots);
    let bed_lane_count = bed_lanes.iter().max().map_or(0, |m| m + 1);
    let shot_lane_count = shot_lanes.iter().max().map_or(0, |m| m + 1);

    // Existing named SFX tracks that are free for their lane's intervals.
    let lane_intervals = |group: &[&Proposal], assign: &[usize], lane: usize| -> Vec<(f64, f64)> {
        group.iter().zip(assign).filter(|(_, l)| **l == lane).map(|(p, _)| (p.start, p.end)).collect()
    };
    let mut track_for: HashMap<(bool, usize), TrackId> = HashMap::new();
    let mut new_track_names: Vec<String> = Vec::new();
    for (is_bed, count, group, assign) in [(true, bed_lane_count, &beds, &bed_lanes), (false, shot_lane_count, &shots, &shot_lanes)] {
        for lane in 0..count {
            let base = if is_bed { "SFX Beds" } else { "SFX" };
            let name = if lane == 0 { base.to_string() } else { format!("{base} {}", lane + 1) };
            let intervals = lane_intervals(group, assign, lane);
            let existing = seq.audio_tracks.iter().find(|t| {
                t.name == name
                    && !t.locked
                    && !t.items.iter().any(|it| intervals.iter().any(|(a, b)| secs(it.start) < *b && *a < secs(it.end())))
            });
            match existing {
                Some(t) => {
                    track_for.insert((is_bed, lane), t.id);
                }
                None => new_track_names.push(name),
            }
        }
    }

    let n0 = s.history.undo.len();
    let result = (|| -> Result<Value> {
        // Add missing tracks in one command.
        if !new_track_names.is_empty() {
            let before: Vec<TrackId> = s.active_sequence().map(|q| q.audio_tracks.iter().map(|t| t.id).collect()).unwrap_or_default();
            s.execute("sequence.addTracks", json!({"video": 0, "audio": new_track_names.len(), "audioAfter": "last"}))?;
            let added: Vec<TrackId> = s
                .active_sequence()
                .map(|q| q.audio_tracks.iter().map(|t| t.id).filter(|id| !before.contains(id)).collect())
                .unwrap_or_default();
            if added.len() != new_track_names.len() {
                return Err(EngineError::Other("could not add SFX tracks".into()));
            }
            // Map added tracks onto the lanes that needed them, in order.
            let mut queue = added.into_iter();
            for (is_bed, count) in [(true, bed_lane_count), (false, shot_lane_count)] {
                for lane in 0..count {
                    if !track_for.contains_key(&(is_bed, lane)) {
                        let id = queue.next().ok_or_else(|| EngineError::Other("SFX track mapping failed".into()))?;
                        track_for.insert((is_bed, lane), id);
                    }
                }
            }
        }
        let rename: Vec<(TrackId, String)> = track_for
            .iter()
            .map(|((is_bed, lane), id)| {
                let base = if *is_bed { "SFX Beds" } else { "SFX" };
                (*id, if *lane == 0 { base.to_string() } else { format!("{base} {}", lane + 1) })
            })
            .collect();

        // Render + import assets (cached per kind/duration/seed within the batch).
        let dir = crate::voiceover::media_dir(s, p, "SFX")?;
        if !cfg!(target_arch = "wasm32") {
            std::fs::create_dir_all(&dir).map_err(|e| EngineError::Other(format!("{dir}: {e}")))?;
        }
        let mut cache: HashMap<(SfxKind, u64, u64), (ItemId, f64, String)> = HashMap::new();
        struct Placed {
            proposal: String,
            kind: &'static str,
            track: TrackId,
            item: ItemId,
            path: String,
            tiles: Vec<(f64, f64)>, // (start, duration)
            base_db: f64,
            automation: Vec<(f64, f64)>,
            duck_db: f64,
            name: String,
            audio_type: AudioType,
        }
        let mut placed: Vec<Placed> = Vec::new();
        for (group, assign, is_bed) in [(&beds, &bed_lanes, true), (&shots, &shot_lanes, false)] {
            for (prop, lane) in group.iter().zip(assign.iter()) {
                let kind = prop.sound.ok_or_else(|| bad(CMD, "placeable proposal without a sound"))?;
                let total = prop.end - prop.start;
                let asset_dur = if is_bed { total.min(MAX_BED_ASSET_S) } else { total };
                let seed = 0x5F3A_u64 ^ ((prop.start * 10.0) as u64).wrapping_mul(0x9E37) ^ (kind as u64);
                let key = (kind, (asset_dur * 1000.0) as u64, seed);
                let (item, rms, path) = match cache.get(&key) {
                    Some(v) => v.clone(),
                    None => {
                        let clip = render(kind, &SfxParams::new(asset_dur, intensity.synth(), seed), sr);
                        let bytes = filmcraft_media::wav::write_wav16(&clip.interleaved(), 2, sr);
                        let base = format!("SFX {}", kind.label().replace(" (synthesized)", ""));
                        let path = crate::voiceover::unique_wav_path(s, &dir, &base)?;
                        s.services.write_file(&path, &bytes).map_err(|e| EngineError::Other(format!("{path}: {e}")))?;
                        let item = crate::commands::import_bytes(s, &path, Arc::from(bytes), None)?;
                        cache.insert(key, (item, clip.rms_dbfs, path.clone()));
                        (item, clip.rms_dbfs, path)
                    }
                };
                let base_db = (intensity.target_rms(prop.kind) - rms).clamp(-48.0, 12.0);
                let mut tiles = Vec::new();
                let mut t = prop.start;
                while t < prop.end - 0.01 {
                    let d = asset_dur.min(prop.end - t);
                    tiles.push((t, d));
                    t += d;
                }
                placed.push(Placed {
                    proposal: prop.id.clone(),
                    kind: prop.kind,
                    track: *track_for.get(&(is_bed, *lane)).ok_or_else(|| EngineError::Other("SFX lane has no track".into()))?,
                    item,
                    path,
                    tiles,
                    base_db,
                    automation: prop.automation.clone(),
                    duck_db: intensity.duck_db(is_bed),
                    name: format!("SFX {} — synthesized", kind.label().replace(" (synthesized)", "")),
                    audio_type: if is_bed { AudioType::Ambience } else { AudioType::Sfx },
                });
            }
        }

        let echoes: Vec<(ClipId, f64, f64)> =
            accepted.iter().filter(|x| x.kind == "echo").filter_map(|x| x.echo_clip.map(|c| (c, x.start, x.end))).collect();
        let speech = speech.to_vec();
        let mut clip_ids: Vec<(String, ClipId)> = Vec::new();
        s.edit("SFX Intelligence", |pr, _| {
            let seq = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
            for (id, name) in &rename {
                if let Some(t) = seq.audio_tracks.iter_mut().find(|t| t.id == *id) {
                    t.name = name.clone();
                }
            }
            for pl in &placed {
                for (tile_start, tile_dur) in &pl.tiles {
                    let start_tick = Tick::from_seconds_f64(*tile_start);
                    let dur_tick = Tick::from_seconds_f64(*tile_dur);
                    let mut it = pr
                        .make_track_item(pl.item, TrackKind::Audio, start_tick, TimeRange::new(Tick::ZERO, dur_tick), seq_rate)
                        .ok_or_else(|| EngineError::Other("synthesized SFX asset is not importable".into()))?;
                    it.duration = dur_tick;
                    it.name = pl.name.clone();
                    it.essential = Some(EssentialSound::new(pl.audio_type));
                    es::apply(&mut it, None, Tick::ZERO);
                    // Volume automation: base + bed rise/fall/stop + ducking under speech.
                    let kfs = envelope_keyframes(*tile_start, tile_start + tile_dur, pl.base_db, &pl.automation, &speech, pl.duck_db);
                    let src_kfs: Vec<(Tick, f64)> = kfs
                        .iter()
                        .map(|(t, db)| (it.source_time_at(Tick::from_seconds_f64(*t).clamp(it.start, it.end())), *db))
                        .collect();
                    if let Some(par) = it.effect_mut("volume").and_then(|e| e.param_mut("level")) {
                        par.keyframes.clear();
                        par.value = ParamValue::Float(pl.base_db);
                        let mut last_tick: Option<Tick> = None;
                        for (mt, db) in src_kfs {
                            if last_tick == Some(mt) {
                                continue;
                            }
                            last_tick = Some(mt);
                            par.put_keyframe(mt, ParamValue::Float(db.clamp(-96.0, 24.0)));
                        }
                    }
                    let id = it.id;
                    let seq = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
                    let track = seq
                        .audio_tracks
                        .iter_mut()
                        .find(|t| t.id == pl.track)
                        .ok_or_else(|| EngineError::Other("SFX track disappeared".into()))?;
                    let pos = track.items.partition_point(|x| x.start <= start_tick);
                    track.items.insert(pos, it);
                    clip_ids.push((pl.proposal.clone(), id));
                }
            }
            // Echo sends: keyframed Delay mix on the narration clip (dry voice untouched).
            for (clip, line_start, line_end) in &echoes {
                let seq = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
                let (_, it) = seq.find_item_mut(*clip).ok_or_else(|| bad(CMD, "echo target clip disappeared"))?;
                if it.effect("delay").is_none() {
                    let def = find_effect("delay").ok_or_else(|| EngineError::Other("Delay effect missing".into()))?;
                    it.effects.push(def.instance());
                }
                let points = [
                    (line_start - 0.05, 0.0),
                    (line_start + 0.1, 26.0),
                    (*line_end, 26.0),
                    (line_end + 0.9, 0.0),
                ];
                let mut src_points: Vec<(Tick, f64)> = Vec::new();
                for (t, v) in points {
                    src_points.push((it.source_time_at(Tick::from_seconds_f64(t).clamp(it.start, it.end())), v));
                }
                let fx = it.effect_mut("delay").ok_or_else(|| EngineError::Other("Delay effect missing".into()))?;
                fx.enabled = true;
                if let Some(par) = fx.param_mut("delay") {
                    par.value = ParamValue::Float(0.32);
                    par.keyframes.clear();
                }
                if let Some(par) = fx.param_mut("feedback") {
                    par.value = ParamValue::Float(35.0);
                    par.keyframes.clear();
                }
                if let Some(par) = fx.param_mut("mix") {
                    par.value = ParamValue::Float(0.0);
                    par.keyframes.clear();
                    let mut last_tick: Option<Tick> = None;
                    for (mt, v) in src_points {
                        if last_tick == Some(mt) {
                            continue;
                        }
                        last_tick = Some(mt);
                        par.put_keyframe(mt, ParamValue::Float(v));
                    }
                }
            }
            let seq = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
            seq.check().map_err(EngineError::Other)?;
            Ok(())
        })?;

        let seq = s.project.sequence(seq_id).ok_or(EngineError::NoSequence)?;
        let track_name = |id: TrackId| seq.audio_tracks.iter().find(|t| t.id == id).map(|t| t.name.clone()).unwrap_or_default();
        Ok(json!({
            "applied": accepted.len(),
            "placed": placed.iter().map(|pl| json!({
                "proposal": pl.proposal,
                "kind": pl.kind,
                "clips": clip_ids.iter().filter(|(id, _)| id == &pl.proposal).map(|(_, c)| c.0).collect::<Vec<_>>(),
                "track": track_name(pl.track),
                "item": pl.item.0,
                "path": pl.path,
                "baseGainDb": round2(pl.base_db),
            })).collect::<Vec<_>>(),
            "echoApplied": echoes.len(),
        }))
    })();
    crate::clip_ops::collapse_history(s, n0, "SFX Intelligence");
    if result.is_err() {
        // Roll the whole batch back: undo until the pre-apply history depth.
        while s.history.undo.len() > n0 {
            if s.undo().is_none() {
                break;
            }
        }
        s.history.redo.clear();
    }
    result
}

fn propose(s: &mut Session, p: &Value) -> Result<Value> {
    let opts = opts_of(p)?;
    let dry_run = bool_p(p, "dryRun").unwrap_or(true);
    let confirm = p.get("confirm").and_then(Value::as_array).cloned();
    if !dry_run && confirm.is_none() {
        return Err(bad(CMD, "preview with `dryRun: true` first, then apply accepted proposals via `confirm` (assisted mode: nothing auto-applies)"));
    }
    let (words, cuts, chapters, titles, duration) = gather(s)?;
    let props = analyse(&words, &cuts, &chapters, &titles, duration, opts);
    let speech = speech_regions(&words);

    let mut applied = json!({"applied": 0, "placed": [], "echoApplied": 0});
    if let Some(confirm) = &confirm {
        let mut accepted: Vec<Proposal> = Vec::new();
        for entry in confirm {
            let id = entry.get("id").and_then(Value::as_str).ok_or_else(|| bad(CMD, "`confirm` entries need an `id`"))?;
            let Some(prop) = props.iter().find(|x| x.id == id) else {
                return Err(bad(CMD, format!("no proposal `{id}` in the current analysis; preview again with the same options and confirm from the current proposals")));
            };
            if !accepted.iter().any(|x| x.id == prop.id) {
                accepted.push(prop.clone());
            }
        }
        if !accepted.is_empty() {
            applied = apply(s, p, &accepted, &speech, opts.intensity)?;
            s.toast(format!("SFX Intelligence: {} proposal(s) applied (one undo step)", accepted.len()));
        }
    }

    let mut by_kind: HashMap<&str, usize> = HashMap::new();
    for prop in &props {
        *by_kind.entry(prop.kind).or_default() += 1;
    }
    Ok(json!({
        "dryRun": dry_run && confirm.is_none(),
        "mode": "assisted",
        "engine": "rule-based + procedural synthesis",
        "intensity": opts.intensity.label(),
        "durationSeconds": round2(duration),
        "transcriptWords": words.len(),
        "summary": {
            "proposals": props.len(),
            "byKind": by_kind,
            "scenes": scenes(&cuts, duration).len(),
            "cuts": cuts.len(),
            "chapters": chapters.len(),
        },
        "catalogue": catalogue().iter().map(|e| json!({
            "id": e.id, "label": e.label, "category": e.category,
            "licence": e.licence, "defaultDurationSeconds": e.default_duration_s,
        })).collect::<Vec<_>>(),
        "proposals": props.iter().map(|x| x.json(opts.intensity)).collect::<Vec<_>>(),
        "applied": applied["applied"],
        "placed": applied["placed"],
        "echoApplied": applied["echoApplied"],
        "note": "All sounds are procedurally synthesized originals (no third-party samples, no music ever). External libraries (Pixabay/Mixkit/Freesound) need API keys and per-file licence verification — a future decision, not included here. Levels are target RMS relative to narration; placed clips duck under speech and every keyframe stays editable.",
    }))
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "SFX Intelligence…",
        menu: &["Sequence"],
        shortcut: None,
        params: r#"{"dryRun":bool? (preview proposals and change nothing; default true),"intensity":"subtle|standard|intense"?,"beds":bool?,"transitions":bool?,"emphasis":bool?,"echo":bool?,"confirm":[{"id":str}]? (accepted proposals only; synthesized WAV assets placed on SFX tracks with ducking automation as ONE grouped undo and rolled back whole on failure)}"#,
        enabled: has_seq,
        run: propose,
        journal: true,
        named: crate::commands::NamedKeys::NONE,
    }]
}

#[cfg(test)]
#[path = "sfx/tests.rs"]
mod tests;
