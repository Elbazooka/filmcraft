//! Proposal backbone (spec §24 inspector, §25 project memory, §26 modes, §29
//! confidence, §32 production rules).
//!
//! This is an adapter layer, not a rewrite: the director, Shorts, pacing, SFX,
//! silence, filler and duplicate engines keep their own commands and dialogs.
//! The backbone runs their preview modes, normalises every result into one
//! proposal shape for a single inbox, applies accepted proposals through the
//! owning engine's confirm path (one grouped undo for the batch), and enforces
//! the standing rules in one place:
//!
//! * Assisted is the default: nothing applies without an explicit accept.
//! * Auto mode only auto-accepts at/above the user's per-operation threshold.
//! * Hard floor (§32): deleting spoken words (duplicates, fillers, any speech
//!   deletion) can never be auto-applied, whatever the stored threshold says.
//! * No music ever (§32): audio typed Music, on a Music track, or named like
//!   music is flagged and excluded from AI proposals. Detection is by
//!   type/track/name heuristics only — stated plainly, never presented as
//!   audio classification. SFX/ambience only.
//! * Confidence is capped at 0.97 (§29); nothing here claims 100%.
//!
//! Mode, thresholds and last-used dialog preferences live in the project file
//! (`settings.aiStudio`), viewable/editable/resettable via `ai.preferences.*`.
//! Rejected proposal ids are session-only state, not project data.

use std::collections::{BTreeMap, BTreeSet};

use filmcraft_project::{AiMode, AiStudioSettings, AudioType, ClipId, DIRECTOR_TYPES, OPERATION_KINDS, operation_is_speech_deletion};
use filmcraft_time::{TICKS_PER_SECOND, Tick};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, bool_p, f64_p, has_seq, str_p, u64_p};
use crate::{EngineError, Result, Session};

const MAX_CONFIDENCE: f64 = 0.97;
const SOURCES: &[&str] = &["director", "shorts", "pacing", "sfx", "silence", "duplicates", "fillers", "formats", "variants", "continuity"];

type Run = fn(&mut Session, &Value) -> Result<Value>;
type Enabled = fn(&Session) -> std::result::Result<(), String>;

fn spec(id: &'static str, label: &'static str, params: &'static str, enabled: Enabled, run: Run, journal: bool) -> CommandSpec {
    CommandSpec { id, label, menu: &[], shortcut: None, params, enabled, run, journal, named: crate::commands::NamedKeys::NONE }
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        spec(
            "ai.proposals.list",
            "AI Proposal Inbox",
            r#"{"sources":["director|shorts|pacing|sfx|silence|duplicates|fillers|formats|variants|continuity"]?,"shortsTargetSeconds":15..60=45,"sfxIntensity":"subtle|standard|intense"?,"directorTypes":[str]?}"#,
            has_seq,
            list_cmd,
            false,
        ),
        spec(
            "ai.proposals.apply",
            "Apply Accepted AI Proposals",
            r#"{"accept":[{"id":str,"edits":{}?,"keep":"first|second"?,"force":bool?,"title":str?,"cleanup":bool=false,"reframe":bool=true,"titleCard":bool=true,"captions":bool=true}],"sources":[str]?,"shortsTargetSeconds":15..60=45,"sfxIntensity":"subtle|standard|intense"?,"directorTypes":[str]?}"#,
            has_seq,
            apply_cmd,
            true,
        ),
        spec(
            "ai.proposals.applyAuto",
            "Apply Auto AI Proposals",
            r#"{"sources":[str]?,"shortsTargetSeconds":15..60=45,"sfxIntensity":"subtle|standard|intense"?,"directorTypes":[str]?}"#,
            has_seq,
            apply_auto_cmd,
            true,
        ),
        spec("ai.proposals.reject", "Reject AI Proposals", r#"{"ids":[str]}"#, has_seq, reject_cmd, false),
        spec("ai.proposals.clearRejected", "Clear Rejected AI Proposals", "{}", has_seq, clear_rejected_cmd, false),
        spec("ai.musicGuard.check", "No-Music Guard Check", "{}", has_seq, music_guard_cmd, false),
        spec("ai.inspector", "AI Editing Inspector", r#"{"clip":id?,"includeProposals":bool=true,"sources":[str]?}"#, has_seq, inspector_cmd, false),
        spec("ai.preferences.get", "AI Studio Preferences", "{}", always, preferences_get_cmd, false),
        spec(
            "ai.preferences.set",
            "Set AI Studio Preferences",
            r#"{"mode":"assisted|auto"?,"thresholds":{"silenceCut":0..0.97|null,"director":0..0.97|null,"shorts":0..0.97|null,"pacingFix":0..0.97|null,"sfx":0..0.97|null,"duplicateSpeech":0..0.97|null,"fillerReview":0..0.97|null,"speechDeletion":0..0.97|null}?,"preferences":{"interfaceLanguage":"system|en|ar","captionStyle":str,"sfxIntensity":"subtle|standard|intense","silenceThresholdDb":-90..-5,"silenceMinSeconds":0.05..60,"silenceKeepSeconds":0..10,"kineticPreset":str,"directorToggles":{kind:bool}}?}"#,
            always,
            preferences_set_cmd,
            true,
        ),
        spec("ai.preferences.reset", "Reset AI Studio Preferences", "{}", always, preferences_reset_cmd, true),
    ]
}

// -------------------------------------------------------------------------------------------- options

#[derive(Clone, Debug)]
struct Options {
    sources: Vec<String>,
    shorts_target_seconds: f64,
    sfx_intensity: String,
    director_types: Vec<String>,
    silence_threshold_db: f64,
    silence_min_seconds: f64,
    silence_keep_seconds: f64,
}

fn parse_options(s: &Session, p: &Value, cmd: &str) -> Result<Options> {
    let settings = s.project.settings.ai_studio.clone().normalized();
    let sources = match p.get("sources") {
        None | Some(Value::Null) => SOURCES.iter().map(|x| (*x).to_string()).collect(),
        Some(Value::Array(a)) => {
            let mut out: Vec<String> = Vec::new();
            for v in a {
                let raw = v.as_str().ok_or_else(|| bad(cmd, "`sources` must be an array of source names"))?;
                let name = match raw {
                    "duplicate" => "duplicates",
                    "filler" => "fillers",
                    other => other,
                };
                if !SOURCES.contains(&name) {
                    return Err(bad(cmd, format!("unknown proposal source `{raw}` (use {})", SOURCES.join(", "))));
                }
                if !out.iter().any(|x| x == name) {
                    out.push(name.to_string());
                }
            }
            out
        }
        Some(_) => return Err(bad(cmd, "`sources` must be an array of source names")),
    };
    let shorts_target_seconds = f64_p(p, "shortsTargetSeconds").unwrap_or(45.0);
    if !(15.0..=60.0).contains(&shorts_target_seconds) {
        return Err(bad(cmd, "`shortsTargetSeconds` must be between 15 and 60"));
    }
    let sfx_intensity = str_p(p, "sfxIntensity").unwrap_or(&settings.preferences.sfx_intensity).to_string();
    if !matches!(sfx_intensity.as_str(), "subtle" | "standard" | "intense") {
        return Err(bad(cmd, "`sfxIntensity` must be subtle, standard or intense"));
    }
    let director_types = match p.get("directorTypes") {
        None | Some(Value::Null) => settings.preferences.enabled_director_types(),
        Some(Value::Array(a)) => {
            let mut out = Vec::new();
            for v in a {
                let kind = v.as_str().ok_or_else(|| bad(cmd, "`directorTypes` must be an array of director kind names"))?;
                if !DIRECTOR_TYPES.contains(&kind) {
                    return Err(bad(cmd, format!("unknown director type `{kind}`")));
                }
                if !out.iter().any(|x: &String| x == kind) {
                    out.push(kind.to_string());
                }
            }
            out
        }
        Some(_) => return Err(bad(cmd, "`directorTypes` must be an array of director kind names")),
    };
    let silence_threshold_db = f64_p(p, "silenceThresholdDb").unwrap_or(settings.preferences.silence_threshold_db);
    let silence_min_seconds = f64_p(p, "silenceMinSeconds").unwrap_or(settings.preferences.silence_min_seconds);
    let silence_keep_seconds = f64_p(p, "silenceKeepSeconds").unwrap_or(settings.preferences.silence_keep_seconds);
    if !(-90.0..=-5.0).contains(&silence_threshold_db) {
        return Err(bad(cmd, "`silenceThresholdDb` must be between -90 and -5"));
    }
    if !(0.05..=60.0).contains(&silence_min_seconds) {
        return Err(bad(cmd, "`silenceMinSeconds` must be between 0.05 and 60"));
    }
    if !(0.0..=10.0).contains(&silence_keep_seconds) {
        return Err(bad(cmd, "`silenceKeepSeconds` must be between 0 and 10"));
    }
    Ok(Options { sources, shorts_target_seconds, sfx_intensity, director_types, silence_threshold_db, silence_min_seconds, silence_keep_seconds })
}

// -------------------------------------------------------------------------------------------- music guard

#[derive(Clone, Debug)]
pub(crate) struct MusicViolation {
    pub(crate) clip: ClipId,
    pub(crate) item: u64,
    pub(crate) track_id: u64,
    pub(crate) track_name: String,
    pub(crate) clip_name: String,
    start: Tick,
    end: Tick,
    severity: &'static str,
    pub(crate) basis: Vec<&'static str>,
    evidence: String,
}

impl MusicViolation {
    pub(crate) fn json(&self) -> Value {
        json!({
            "clip": self.clip.0,
            "item": self.item,
            "track": self.track_id,
            "trackName": self.track_name,
            "clipName": self.clip_name,
            "start": secs(self.start),
            "end": secs(self.end),
            "startTicks": self.start.0,
            "endTicks": self.end.0,
            "severity": self.severity,
            "basis": self.basis,
            "evidence": self.evidence,
            "message": "No-music rule (§32): this looks like music, so AI proposals touching it are excluded. SFX/ambience only. Detection is by Essential Sound type, track name and clip/item name heuristics — not audio classification.",
        })
    }
}

fn name_tokens(name: &str) -> Vec<String> {
    name.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).map(|t| t.to_lowercase()).collect()
}

pub(crate) fn looks_like_music_name(name: &str) -> bool {
    const TOKENS: &[&str] = &["music", "soundtrack", "score", "bgm", "song", "songs", "موسيقى", "أغنية", "اغنية", "أغاني", "اغاني", "لحن", "ألحان", "الحان"];
    name_tokens(name).iter().any(|t| TOKENS.contains(&t.as_str()))
}

/// Every audio clip in the active sequence that the no-music guard flags.
/// Heuristics only: Essential Sound type, track name, clip name, item name.
pub(crate) fn music_violations(s: &Session) -> Vec<MusicViolation> {
    match s.state.active_sequence {
        Some(id) => music_violations_in(s, id),
        None => Vec::new(),
    }
}

/// Every audio clip in sequence `seq` that the no-music guard flags (export
/// preflight checks sequences that are not the active one, spec §27/§32).
pub(crate) fn music_violations_in(s: &Session, seq: filmcraft_project::ItemId) -> Vec<MusicViolation> {
    let Some(q) = s.project.sequence(seq) else { return Vec::new() };
    let mut out = Vec::new();
    for track in &q.audio_tracks {
        for clip in &track.items {
            let mut basis: Vec<&'static str> = Vec::new();
            let mut evidence: Vec<String> = Vec::new();
            if clip.essential.as_ref().is_some_and(|e| e.kind == AudioType::Music) {
                basis.push("essentialType");
                evidence.push("Essential Sound type is Music".into());
            }
            if looks_like_music_name(&track.name) {
                basis.push("trackName");
                evidence.push(format!("track name «{}»", track.name));
            }
            if looks_like_music_name(&clip.name) {
                basis.push("clipName");
                evidence.push(format!("clip name «{}»", clip.name));
            }
            if let Some(item) = s.project.item(clip.item)
                && item.name != clip.name
                && looks_like_music_name(&item.name)
            {
                basis.push("itemName");
                evidence.push(format!("source item name «{}»", item.name));
            }
            if basis.is_empty() {
                continue;
            }
            let audible = clip.enabled && track.enabled && !track.muted && !clip.essential.as_ref().is_some_and(|e| e.mute);
            out.push(MusicViolation {
                clip: clip.id,
                item: clip.item.0,
                track_id: track.id.0,
                track_name: track.name.clone(),
                clip_name: clip.name.clone(),
                start: clip.start,
                end: clip.end(),
                severity: if audible { "high" } else { "medium" },
                basis,
                evidence: evidence.join("; "),
            });
        }
    }
    out
}

fn music_guard_cmd(s: &mut Session, _p: &Value) -> Result<Value> {
    let violations = music_violations(s);
    Ok(json!({
        "count": violations.len(),
        "violations": violations.iter().map(MusicViolation::json).collect::<Vec<_>>(),
        "note": "No music ever (§32): SFX/ambience only. Detection is by Essential Sound type, track name and clip/item name heuristics — not audio classification, so an untyped, innocuously named music clip will not be caught here.",
    }))
}

// -------------------------------------------------------------------------------------------- proposals

#[derive(Clone, Debug)]
struct Proposal {
    id: String,
    source: &'static str,
    kind: String,
    operation: &'static str,
    start: Tick,
    end: Tick,
    evidence: String,
    confidence: f64,
    reasons: Vec<String>,
    payload_command: &'static str,
    /// Confirm entry (or command params for silence) handed to the owning engine.
    confirm: Value,
    risk: &'static str,
    touches_clips: Vec<u64>,
    editable: Value,
    detail: Value,
    /// Ripple family: accepted proposals from more than one ripple family cannot
    /// be applied in one batch (each ripple shifts the others' word indices /
    /// times), so the backbone refuses/deferrs instead of guessing.
    ripple_group: Option<&'static str>,
    /// Fix acts sequence-wide, wider than the flagged range.
    sequence_wide: bool,
    /// Ranges checked against the music guard (defaults to the proposal range).
    guard_ranges: Vec<(Tick, Tick)>,
}

impl Proposal {
    fn json(&self, settings: &AiStudioSettings) -> Value {
        let decision = settings.auto_decision(self.operation, self.confidence, self.risk);
        json!({
            "id": self.id,
            "sourceEngine": self.source,
            "kind": self.kind,
            "operation": self.operation,
            "start": secs(self.start),
            "end": secs(self.end),
            "startTicks": self.start.0,
            "endTicks": self.end.0,
            "evidence": self.evidence,
            "confidence": round3(self.confidence.min(MAX_CONFIDENCE)),
            "reasons": self.reasons,
            "payloadCommand": self.payload_command,
            "payload": self.confirm,
            "risk": self.risk,
            "state": "pending",
            "touchesClips": self.touches_clips,
            "editable": self.editable,
            "sequenceWide": self.sequence_wide,
            "auto": {"eligible": decision.eligible, "threshold": decision.threshold, "reason": decision.reason},
            "detail": self.detail,
        })
    }

    fn auto_eligible(&self, settings: &AiStudioSettings) -> bool {
        // Defence in depth: the settings decision already refuses speech
        // deletions; never let one through here either.
        !operation_is_speech_deletion(self.operation) && settings.auto_decision(self.operation, self.confidence, self.risk).eligible
    }
}

struct Aggregate {
    proposals: Vec<Proposal>,
    excluded: Vec<Value>,
    warnings: Vec<Value>,
    violations: Vec<MusicViolation>,
    rejected_count: usize,
    settings: AiStudioSettings,
    options: Options,
}

fn secs(t: Tick) -> f64 {
    round3(t.0 as f64 / TICKS_PER_SECOND as f64)
}
fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}
fn cap_confidence(v: f64) -> f64 {
    if v.is_finite() { v.clamp(0.0, MAX_CONFIDENCE) } else { 0.0 }
}
fn str_list(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}
fn tick_of(v: &Value, key: &str) -> Tick {
    Tick(v.get(key).and_then(Value::as_i64).unwrap_or(0))
}

/// Clip ids referenced anywhere in a payload under clip-shaped keys.
fn payload_clips(v: &Value, out: &mut BTreeSet<u64>) {
    match v {
        Value::Object(map) => {
            for (k, val) in map {
                match k.as_str() {
                    "clip" | "echoClip" => {
                        if let Some(id) = val.as_u64() {
                            out.insert(id);
                        }
                    }
                    "clips" => {
                        if let Some(a) = val.as_array() {
                            out.extend(a.iter().filter_map(Value::as_u64));
                        }
                    }
                    _ => payload_clips(val, out),
                }
            }
        }
        Value::Array(a) => {
            for val in a {
                payload_clips(val, out);
            }
        }
        _ => {}
    }
}

fn touches(v: &Value) -> Vec<u64> {
    let mut set = BTreeSet::new();
    payload_clips(v, &mut set);
    set.into_iter().collect()
}

fn aggregate(s: &mut Session, p: &Value, cmd: &str) -> Result<Aggregate> {
    if s.active_sequence().is_none() {
        return Err(EngineError::NoSequence);
    }
    let options = parse_options(s, p, cmd)?;
    let settings = s.project.settings.ai_studio.clone().normalized();
    let violations = music_violations(s);
    let mut proposals: Vec<Proposal> = Vec::new();
    let mut warnings: Vec<Value> = Vec::new();

    for source in &options.sources {
        match source.as_str() {
            "director" => {
                if options.director_types.is_empty() {
                    warnings.push(json!({"source": "director", "warning": "all director proposal types are switched off in project preferences"}));
                    continue;
                }
                match s.execute("director.propose", json!({"dryRun": true, "types": options.director_types})) {
                    Ok(r) => {
                        for prop in r["proposals"].as_array().cloned().unwrap_or_default() {
                            let kind = prop["kind"].as_str().unwrap_or_default().to_string();
                            let risk = if matches!(kind.as_str(), "punchIn" | "cameraDrift") { "medium" } else { "low" };
                            proposals.push(Proposal {
                                id: format!("director:{}", prop["id"].as_str().unwrap_or_default()),
                                source: "director",
                                kind,
                                operation: "director",
                                start: tick_of(&prop, "startTicks"),
                                end: tick_of(&prop, "endTicks"),
                                evidence: prop["evidence"].as_str().unwrap_or_default().to_string(),
                                confidence: cap_confidence(prop["confidence"].as_f64().unwrap_or(0.0)),
                                reasons: str_list(&prop["reasons"]),
                                payload_command: "director.propose",
                                confirm: json!({"id": prop["id"]}),
                                risk,
                                touches_clips: touches(&prop["payload"]),
                                editable: prop["editable"].clone(),
                                detail: prop.clone(),
                                ripple_group: None,
                                sequence_wide: false,
                                guard_ranges: Vec::new(),
                            });
                        }
                    }
                    Err(e) => warnings.push(json!({"source": "director", "warning": e.to_string()})),
                }
            }
            "shorts" => match s.execute("shorts.propose", json!({"dryRun": true, "targetSeconds": options.shorts_target_seconds})) {
                Ok(r) => {
                    for cand in r["candidates"].as_array().cloned().unwrap_or_default() {
                        let opening = cand["evidence"]["opening"].as_str().unwrap_or_default();
                        let closing = cand["evidence"]["closing"].as_str().unwrap_or_default();
                        proposals.push(Proposal {
                            id: format!("shorts:{}", cand["id"].as_str().unwrap_or_default()),
                            source: "shorts",
                            kind: "shortCandidate".into(),
                            operation: "shorts",
                            start: tick_of(&cand, "startTicks"),
                            end: tick_of(&cand, "endTicks"),
                            evidence: format!("opens «{opening}» … closes «{closing}»"),
                            confidence: cap_confidence(cand["confidence"].as_f64().unwrap_or(0.0)),
                            reasons: str_list(&cand["reasons"]),
                            payload_command: "shorts.propose",
                            // Cleanup (which removes filler words inside the new
                            // Short) is never enabled by the backbone; a human
                            // may explicitly switch it on in the accept entry.
                            confirm: json!({"id": cand["id"], "cleanup": false, "reframe": true, "titleCard": true, "captions": true}),
                            risk: "medium",
                            touches_clips: Vec::new(),
                            editable: json!(["title", "cleanup", "reframe", "titleCard", "captions"]),
                            detail: cand.clone(),
                            ripple_group: None,
                            sequence_wide: false,
                            guard_ranges: Vec::new(),
                        });
                    }
                }
                Err(e) => warnings.push(json!({"source": "shorts", "warning": e.to_string()})),
            },
            "pacing" => match s.execute("pacing.analyze", json!({"dryRun": true})) {
                Ok(r) => {
                    for flag in r["flags"].as_array().cloned().unwrap_or_default() {
                        let fix_command = flag["suggestedFix"]["command"].as_str().unwrap_or_default();
                        let (operation, ripple_group) = match fix_command {
                            "transcript.removeFillers" => ("fillerReview", Some("pacing")),
                            "transcript.findDuplicates" => ("duplicateSpeech", Some("pacing")),
                            "clip.removeSilence" | "transcript.removePauses" => ("silenceCut", Some("pacing")),
                            _ => ("pacingFix", None),
                        };
                        let severity = flag["severity"].as_str().unwrap_or("medium");
                        let risk = if operation_is_speech_deletion(operation) {
                            "high"
                        } else {
                            match severity {
                                "low" => "low",
                                "high" => "high",
                                _ => "medium",
                            }
                        };
                        let scope = flag["suggestedFix"]["scope"].as_str().unwrap_or_default();
                        let sequence_wide = scope.contains("sequence-wide") || scope.contains("wherever they occur");
                        let mut reasons = str_list(&flag["reasons"]);
                        reasons.push(format!("suggested fix: {} ({})", flag["suggestedFix"]["description"].as_str().unwrap_or_default(), scope));
                        proposals.push(Proposal {
                            id: format!("pacing:{}", flag["id"].as_str().unwrap_or_default()),
                            source: "pacing",
                            kind: flag["kind"].as_str().unwrap_or_default().to_string(),
                            operation,
                            start: tick_of(&flag, "startTicks"),
                            end: tick_of(&flag, "endTicks"),
                            evidence: flag["evidence"].as_str().unwrap_or_default().to_string(),
                            confidence: cap_confidence(flag["confidence"].as_f64().unwrap_or(0.0)),
                            reasons,
                            payload_command: "pacing.analyze",
                            confirm: json!({"id": flag["id"]}),
                            risk,
                            touches_clips: touches(&flag["suggestedFix"]["payload"]),
                            editable: json!([]),
                            detail: flag.clone(),
                            ripple_group,
                            sequence_wide,
                            guard_ranges: Vec::new(),
                        });
                    }
                }
                Err(e) => warnings.push(json!({"source": "pacing", "warning": e.to_string()})),
            },
            "sfx" => match s.execute("sfx.propose", json!({"dryRun": true, "intensity": options.sfx_intensity})) {
                Ok(r) => {
                    for prop in r["proposals"].as_array().cloned().unwrap_or_default() {
                        let kind = prop["kind"].as_str().unwrap_or_default().to_string();
                        let risk = if matches!(kind.as_str(), "bed" | "echo") { "medium" } else { "low" };
                        let start = Tick::from_seconds_f64(prop["start"].as_f64().unwrap_or(0.0));
                        let end = Tick::from_seconds_f64(prop["end"].as_f64().unwrap_or(0.0));
                        proposals.push(Proposal {
                            id: format!("sfx:{}", prop["id"].as_str().unwrap_or_default()),
                            source: "sfx",
                            kind,
                            operation: "sfx",
                            start,
                            end,
                            evidence: prop["evidence"].as_str().unwrap_or_default().to_string(),
                            confidence: cap_confidence(prop["confidence"].as_f64().unwrap_or(0.0)),
                            reasons: str_list(&prop["reasons"]),
                            payload_command: "sfx.propose",
                            confirm: json!({"id": prop["id"]}),
                            risk,
                            touches_clips: touches(&prop),
                            editable: json!([]),
                            detail: prop.clone(),
                            ripple_group: None,
                            sequence_wide: false,
                            guard_ranges: Vec::new(),
                        });
                    }
                }
                Err(e) => warnings.push(json!({"source": "sfx", "warning": e.to_string()})),
            },
            "silence" => {
                if s.state.selection.is_empty() {
                    warnings.push(json!({"source": "silence", "warning": "skipped: select a clip with linked audio to preview silence cuts"}));
                    continue;
                }
                let params = json!({
                    "thresholdDb": options.silence_threshold_db,
                    "minSilenceSeconds": options.silence_min_seconds,
                    "keepSeconds": options.silence_keep_seconds,
                    "dryRun": true,
                    "wait": true,
                });
                match s.execute("clip.removeSilence", params) {
                    Ok(r) => {
                        let mut guard_ranges: Vec<(Tick, Tick)> = Vec::new();
                        let mut confidences: Vec<f64> = Vec::new();
                        let mut clip_ids: Vec<u64> = Vec::new();
                        let mut names: Vec<String> = Vec::new();
                        for clip in r["clips"].as_array().cloned().unwrap_or_default() {
                            if let Some(id) = clip["clip"].as_u64() {
                                clip_ids.push(id);
                            }
                            if let Some(name) = clip["name"].as_str() {
                                names.push(name.to_string());
                            }
                            for range in clip["ranges"].as_array().cloned().unwrap_or_default() {
                                guard_ranges.push((tick_of(&range, "start"), tick_of(&range, "end")));
                                confidences.push(range["confidence"].as_f64().unwrap_or(0.0));
                            }
                        }
                        if !guard_ranges.is_empty() {
                            let start = guard_ranges.iter().map(|r| r.0).min().unwrap_or(Tick::ZERO);
                            let end = guard_ranges.iter().map(|r| r.1).max().unwrap_or(Tick::ZERO);
                            let removed_seconds = r["removedSeconds"].as_f64().unwrap_or(0.0);
                            proposals.push(Proposal {
                                id: format!("silence:batch-{}-{}", clip_ids.iter().map(u64::to_string).collect::<Vec<_>>().join("-"), start.0),
                                source: "silence",
                                kind: "silenceBatch".into(),
                                operation: "silenceCut",
                                start,
                                end,
                                evidence: format!(
                                    "{} silence range(s) totalling {removed_seconds:.1}s in {} (threshold {:.0} dB, min {:.2}s, keep {:.2}s around speech)",
                                    guard_ranges.len(),
                                    names.join(", "),
                                    options.silence_threshold_db,
                                    options.silence_min_seconds,
                                    options.silence_keep_seconds
                                ),
                                confidence: cap_confidence(confidences.iter().copied().fold(1.0, f64::min)),
                                reasons: vec![
                                    "audio-measured silence; padding is kept around speech so letters are not cut".into(),
                                    "batch proposal: accepting applies every listed range in the selected clip(s)".into(),
                                ],
                                payload_command: "clip.removeSilence",
                                confirm: json!({
                                    "clips": clip_ids,
                                    "thresholdDb": options.silence_threshold_db,
                                    "minSilenceSeconds": options.silence_min_seconds,
                                    "keepSeconds": options.silence_keep_seconds,
                                    "dryRun": false,
                                    "wait": true,
                                }),
                                risk: "medium",
                                touches_clips: clip_ids,
                                editable: json!([]),
                                detail: r.clone(),
                                ripple_group: Some("silence"),
                                sequence_wide: false,
                                guard_ranges,
                            });
                        }
                    }
                    Err(e) => warnings.push(json!({"source": "silence", "warning": e.to_string()})),
                }
            }
            "duplicates" => match s.execute("transcript.findDuplicates", json!({"dryRun": true})) {
                Ok(r) => {
                    for cand in r["candidates"].as_array().cloned().unwrap_or_default() {
                        let first = &cand["first"];
                        let second = &cand["second"];
                        let verified = cand["verification"]["audio"]["verified"] == json!(true);
                        let mut reasons = str_list(&cand["reasons"]);
                        reasons.push(format!("audio verification: {}", cand["verification"]["audio"]["reason"].as_str().unwrap_or_default()));
                        if cand["possiblyIntentional"] == json!(true) {
                            reasons.push("possibly intentional repetition — review before accepting".into());
                        }
                        proposals.push(Proposal {
                            id: format!(
                                "duplicates:{}-{}-{}-{}",
                                first["from"].as_u64().unwrap_or(0),
                                first["to"].as_u64().unwrap_or(0),
                                second["from"].as_u64().unwrap_or(0),
                                second["to"].as_u64().unwrap_or(0)
                            ),
                            source: "duplicates",
                            kind: cand["kind"].as_str().unwrap_or("repeatedPhrase").to_string(),
                            operation: "duplicateSpeech",
                            start: tick_of(first, "start"),
                            end: tick_of(second, "end"),
                            evidence: format!(
                                "«{}» … repeated as «{}»{}",
                                first["text"].as_str().unwrap_or_default(),
                                second["text"].as_str().unwrap_or_default(),
                                if verified { "" } else { " (audio not verified)" }
                            ),
                            confidence: cap_confidence(cand["confidence"].as_f64().unwrap_or(0.0)),
                            reasons,
                            payload_command: "transcript.findDuplicates",
                            confirm: json!({
                                "firstFrom": first["from"], "firstTo": first["to"],
                                "secondFrom": second["from"], "secondTo": second["to"],
                                "keep": "second",
                            }),
                            risk: "high",
                            touches_clips: Vec::new(),
                            editable: json!(["keep", "force"]),
                            detail: cand.clone(),
                            ripple_group: Some("duplicates"),
                            sequence_wide: false,
                            guard_ranges: vec![(tick_of(first, "start"), tick_of(first, "end")), (tick_of(second, "start"), tick_of(second, "end"))],
                        });
                    }
                }
                Err(e) => warnings.push(json!({"source": "duplicates", "warning": e.to_string()})),
            },
            "fillers" => match s.execute("transcript.removeFillers", json!({"dryRun": true})) {
                Ok(r) => {
                    let words = crate::transcript::sequence_words(s);
                    let hits = r["hits"].as_array().cloned().unwrap_or_default();
                    let range_of = |hit: &Value| -> Option<(Tick, Tick, u64)> {
                        let from = hit["from"].as_u64()? as usize;
                        let to = hit["to"].as_u64()? as usize;
                        let first = words.get(from)?;
                        let last = words.get(to)?;
                        Some((first.start, last.end, first.clip.0))
                    };
                    // Auto-tier hesitations are one batch proposal: the owning
                    // command removes the whole auto tier at once, so the inbox
                    // must not pretend they are individually acceptable.
                    let auto_hits: Vec<&Value> = hits.iter().filter(|h| h["tier"] == json!("auto")).collect();
                    if !auto_hits.is_empty() {
                        let ranges: Vec<(Tick, Tick)> = auto_hits.iter().filter_map(|h| range_of(h).map(|(a, b, _)| (a, b))).collect();
                        let start = ranges.iter().map(|x| x.0).min().unwrap_or(Tick::ZERO);
                        let end = ranges.iter().map(|x| x.1).max().unwrap_or(Tick::ZERO);
                        let texts: Vec<String> =
                            auto_hits.iter().filter_map(|h| h["text"].as_str().map(str::to_string)).collect::<BTreeSet<_>>().into_iter().collect();
                        proposals.push(Proposal {
                            id: format!("fillers:auto-{}-{}", auto_hits.len(), start.0),
                            source: "fillers",
                            kind: "fillerAutoBatch".into(),
                            operation: "fillerReview",
                            start,
                            end,
                            evidence: format!("{} hesitation sound(s): {}", auto_hits.len(), texts.join("، ")),
                            confidence: cap_confidence(auto_hits.iter().filter_map(|h| h["confidence"].as_f64()).fold(1.0, f64::min)),
                            reasons: vec![
                                "non-lexical hesitations only; batch proposal — accepting removes the whole auto tier".into(),
                                "hard floor (§32): never auto-applied, explicit accept only".into(),
                            ],
                            payload_command: "transcript.removeFillers",
                            confirm: json!({"autoBatch": true}),
                            risk: "high",
                            touches_clips: auto_hits.iter().filter_map(|h| range_of(h).map(|x| x.2)).collect::<BTreeSet<_>>().into_iter().collect(),
                            editable: json!([]),
                            detail: json!({"hits": auto_hits}),
                            ripple_group: Some("fillers"),
                            sequence_wide: false,
                            guard_ranges: ranges,
                        });
                    }
                    for hit in hits.iter().filter(|h| h["tier"] == json!("review")) {
                        let Some((start, end, clip)) = range_of(hit) else { continue };
                        proposals.push(Proposal {
                            id: format!("fillers:review-{}-{}", hit["from"].as_u64().unwrap_or(0), hit["to"].as_u64().unwrap_or(0)),
                            source: "fillers",
                            kind: "fillerReview".into(),
                            operation: "fillerReview",
                            start,
                            end,
                            evidence: format!("«{}»", hit["text"].as_str().unwrap_or_default()),
                            confidence: cap_confidence(hit["confidence"].as_f64().unwrap_or(0.0)),
                            reasons: vec![
                                "discourse marker that can carry meaning (يعني / بص / آه = yes) — review-only".into(),
                                "hard floor (§32): never auto-applied, explicit accept only".into(),
                            ],
                            payload_command: "transcript.removeFillers",
                            confirm: json!({"from": hit["from"], "to": hit["to"]}),
                            risk: "high",
                            touches_clips: vec![clip],
                            editable: json!([]),
                            detail: hit.clone(),
                            ripple_group: Some("fillers"),
                            sequence_wide: false,
                            guard_ranges: vec![(start, end)],
                        });
                    }
                }
                Err(e) => warnings.push(json!({"source": "fillers", "warning": e.to_string()})),
            },
            "formats" => match s.execute("formats.propose", json!({"dryRun": true})) {
                Ok(r) => {
                    for f in r["formats"].as_array().cloned().unwrap_or_default() {
                        proposals.push(Proposal {
                            id: format!("formats:{}", f["format"].as_str().unwrap_or_default()),
                            source: "formats",
                            kind: "multiFormat".into(),
                            operation: "multiFormat",
                            start: tick_of(&f, "startTicks"),
                            end: tick_of(&f, "endTicks"),
                            evidence: format!(
                                "{} — {}×{} independent sequence ({} presenter clip(s) face-tracked, {} caption track(s) in the safe zone)",
                                f["label"].as_str().unwrap_or_default(),
                                f["width"].as_u64().unwrap_or(0),
                                f["height"].as_u64().unwrap_or(0),
                                f["presenterClips"].as_u64().unwrap_or(0),
                                f["captionTracks"].as_u64().unwrap_or(0),
                            ),
                            confidence: cap_confidence(f["confidence"].as_f64().unwrap_or(0.0)),
                            reasons: str_list(&f["reasons"]),
                            payload_command: "formats.propose",
                            confirm: json!({"format": f["format"]}),
                            risk: "medium",
                            touches_clips: Vec::new(),
                            editable: json!([]),
                            detail: f.clone(),
                            ripple_group: None,
                            // Copies the whole sequence: excluded while the
                            // no-music guard flags any source clip (§32).
                            sequence_wide: true,
                            guard_ranges: Vec::new(),
                        });
                    }
                }
                Err(e) => warnings.push(json!({"source": "formats", "warning": e.to_string()})),
            },
            "variants" => match s.execute("variants.propose", json!({"dryRun": true})) {
                Ok(r) => {
                    for v in r["variants"].as_array().cloned().unwrap_or_default() {
                        if v["available"] != json!(true) {
                            continue; // unavailable variants are not proposals
                        }
                        proposals.push(Proposal {
                            id: format!("variants:{}", v["id"].as_str().unwrap_or_default()),
                            source: "variants",
                            kind: v["id"].as_str().unwrap_or_default().to_string(),
                            operation: "alternativeEdit",
                            start: tick_of(&v, "startTicks"),
                            end: tick_of(&v, "endTicks"),
                            evidence: v["evidence"].as_str().unwrap_or_default().to_string(),
                            confidence: cap_confidence(v["confidence"].as_f64().unwrap_or(0.0)),
                            reasons: str_list(&v["reasons"]),
                            payload_command: "variants.propose",
                            confirm: json!({"id": v["id"]}),
                            risk: match v["risk"].as_str() {
                                Some("high") => "high",
                                Some("low") => "low",
                                _ => "medium",
                            },
                            touches_clips: Vec::new(),
                            editable: json!([]),
                            detail: v.clone(),
                            ripple_group: None,
                            sequence_wide: true,
                            guard_ranges: Vec::new(),
                        });
                    }
                }
                Err(e) => warnings.push(json!({"source": "variants", "warning": e.to_string()})),
            },
            "continuity" => match s.execute("continuity.check", json!({"dryRun": true})) {
                Ok(r) => {
                    for flag in r["flags"].as_array().cloned().unwrap_or_default() {
                        let severity = flag["severity"].as_str().unwrap_or("medium");
                        let mut reasons = str_list(&flag["reasons"]);
                        reasons.push(format!(
                            "suggested fix: {} ({})",
                            flag["suggestedFix"]["description"].as_str().unwrap_or_default(),
                            flag["suggestedFix"]["scope"].as_str().unwrap_or_default()
                        ));
                        proposals.push(Proposal {
                            id: format!("continuity:{}", flag["id"].as_str().unwrap_or_default()),
                            source: "continuity",
                            kind: flag["kind"].as_str().unwrap_or_default().to_string(),
                            // No stored threshold for this operation: never
                            // auto-accepted, explicit accept only (§26).
                            operation: "continuity",
                            start: tick_of(&flag, "startTicks"),
                            end: tick_of(&flag, "endTicks"),
                            evidence: flag["evidence"].as_str().unwrap_or_default().to_string(),
                            confidence: cap_confidence(flag["confidence"].as_f64().unwrap_or(0.0)),
                            reasons,
                            payload_command: "continuity.check",
                            confirm: json!({"id": flag["id"]}),
                            risk: match severity {
                                "low" => "low",
                                "high" => "high",
                                _ => "medium",
                            },
                            touches_clips: touches(&flag["suggestedFix"]["payload"]),
                            editable: json!([]),
                            detail: flag.clone(),
                            ripple_group: None,
                            sequence_wide: false,
                            guard_ranges: Vec::new(),
                        });
                    }
                }
                Err(e) => warnings.push(json!({"source": "continuity", "warning": e.to_string()})),
            },
            _ => {}
        }
    }

    proposals.sort_by(|a, b| (a.start.0, a.source, a.id.as_str()).cmp(&(b.start.0, b.source, b.id.as_str())));

    // Rejected (session-only) and music-guard exclusions.
    let mut pending = Vec::new();
    let mut excluded = Vec::new();
    let mut rejected_count = 0usize;
    for prop in proposals {
        if s.ai_rejected_proposals.contains(&prop.id) {
            rejected_count += 1;
            continue;
        }
        let ranges = if prop.guard_ranges.is_empty() { vec![(prop.start, prop.end)] } else { prop.guard_ranges.clone() };
        let hit = violations
            .iter()
            .find(|v| prop.touches_clips.contains(&v.clip.0) || (prop.sequence_wide) || ranges.iter().any(|(a, b)| *a < v.end && v.start < *b));
        if let Some(v) = hit {
            let mut entry = prop.json(&settings);
            entry["state"] = json!("excludedByMusicGuard");
            entry["excludedReason"] =
                json!(format!("overlaps music-guarded clip «{}» on track «{}» ({}); no-music rule (§32)", v.clip_name, v.track_name, v.evidence));
            excluded.push(entry);
        } else {
            pending.push(prop);
        }
    }

    Ok(Aggregate { proposals: pending, excluded, warnings, violations, rejected_count, settings, options })
}

fn list_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    let agg = aggregate(s, p, "ai.proposals.list")?;
    let mut by_source: BTreeMap<&str, usize> = BTreeMap::new();
    let mut by_operation: BTreeMap<&str, usize> = BTreeMap::new();
    for prop in &agg.proposals {
        *by_source.entry(prop.source).or_default() += 1;
        *by_operation.entry(prop.operation).or_default() += 1;
    }
    Ok(json!({
        "mode": agg.settings.mode.name(),
        "proposals": agg.proposals.iter().map(|x| x.json(&agg.settings)).collect::<Vec<_>>(),
        "count": agg.proposals.len(),
        "bySource": by_source,
        "byOperation": by_operation,
        "excludedByMusicGuard": agg.excluded,
        "excludedCount": agg.excluded.len(),
        "rejectedCount": agg.rejected_count,
        "musicGuard": {
            "count": agg.violations.len(),
            "violations": agg.violations.iter().map(MusicViolation::json).collect::<Vec<_>>(),
        },
        "warnings": agg.warnings,
        "settings": settings_json(&agg.settings),
        "note": "One inbox over the existing engines (adapter layer; their own commands/dialogs are unchanged). Assisted mode applies nothing without an explicit accept; deleting spoken words is never auto-applied (§32 hard floor); confidence is capped at 0.97 (§29). Music detection is type/track/name heuristics, not audio classification.",
    }))
}

// -------------------------------------------------------------------------------------------- apply

fn apply_selected(s: &mut Session, agg: &Aggregate, accept: &[Value], cmd: &str) -> Result<Value> {
    if accept.is_empty() {
        return Ok(json!({"applied": 0, "appliedIds": [], "results": []}));
    }
    let mut chosen: Vec<(Proposal, Value)> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for entry in accept {
        let id = entry.get("id").and_then(Value::as_str).ok_or_else(|| bad(cmd, "each `accept` entry needs an `id`"))?;
        if !seen.insert(id.to_string()) {
            return Err(bad(cmd, format!("proposal `{id}` is accepted twice")));
        }
        if s.ai_rejected_proposals.contains(id) {
            return Err(bad(cmd, format!("proposal `{id}` was rejected in this session; clear rejected proposals to reconsider it")));
        }
        match agg.proposals.iter().find(|x| x.id == id) {
            Some(prop) => chosen.push((prop.clone(), entry.clone())),
            None => {
                if agg.excluded.iter().any(|x| x["id"] == json!(id)) {
                    return Err(bad(cmd, format!("proposal `{id}` is excluded by the no-music guard (§32) and cannot be applied")));
                }
                return Err(bad(cmd, format!("proposal `{id}` is not a current pending proposal; refresh the inbox")));
            }
        }
    }
    // One ripple family per batch: each ripple shifts the others' word indices
    // and times, so applying two families against one preview would guess.
    let ripple_groups: BTreeSet<&str> = chosen.iter().filter_map(|(x, _)| x.ripple_group).collect();
    if ripple_groups.len() > 1 {
        return Err(bad(
            cmd,
            format!(
                "accepted proposals span several ripple families ({}); apply one family at a time and refresh between batches, because each ripple shifts the others' timings",
                ripple_groups.into_iter().collect::<Vec<_>>().join(", ")
            ),
        ));
    }

    let options = agg.options.clone();
    let applied_ids: Vec<String> = chosen.iter().map(|(x, _)| x.id.clone()).collect();
    let results = s.edit_group("Apply AI Proposals", |s| {
        let mut results: Vec<Value> = Vec::new();
        let by_source = |source: &str| chosen.iter().filter(|(x, _)| x.source == source).collect::<Vec<_>>();

        // Formats and variants copy the active source sequence, so they run
        // before Shorts generation changes the active sequence.
        let formats = by_source("formats");
        if !formats.is_empty() {
            let confirm: Vec<Value> = formats.iter().map(|(prop, _)| prop.confirm.clone()).collect();
            let r = s.execute("formats.propose", json!({"confirm": confirm}))?;
            results.push(json!({"source": "formats", "result": r}));
        }
        let variants = by_source("variants");
        if !variants.is_empty() {
            let confirm: Vec<Value> = variants.iter().map(|(prop, _)| prop.confirm.clone()).collect();
            let r = s.execute("variants.propose", json!({"confirm": confirm}))?;
            results.push(json!({"source": "variants", "result": r}));
        }
        let shorts = by_source("shorts");
        if !shorts.is_empty() {
            let confirm: Vec<Value> = shorts
                .iter()
                .map(|(prop, entry)| {
                    let mut c = prop.confirm.clone();
                    for key in ["title", "cleanup", "reframe", "titleCard", "captions"] {
                        if let Some(v) = entry.get(key) {
                            c[key] = v.clone();
                        }
                    }
                    c
                })
                .collect();
            let r = s.execute("shorts.propose", json!({"targetSeconds": options.shorts_target_seconds, "confirm": confirm}))?;
            results.push(json!({"source": "shorts", "result": r}));
        }
        let director = by_source("director");
        if !director.is_empty() {
            let confirm: Vec<Value> = director
                .iter()
                .map(|(prop, entry)| {
                    let mut c = prop.confirm.clone();
                    if let Some(edits) = entry.get("edits") {
                        c["edits"] = edits.clone();
                    }
                    c
                })
                .collect();
            let r = s.execute("director.propose", json!({"types": options.director_types, "confirm": confirm}))?;
            results.push(json!({"source": "director", "result": r}));
        }
        let sfx = by_source("sfx");
        if !sfx.is_empty() {
            let confirm: Vec<Value> = sfx.iter().map(|(prop, _)| prop.confirm.clone()).collect();
            let r = s.execute("sfx.propose", json!({"intensity": options.sfx_intensity, "confirm": confirm}))?;
            results.push(json!({"source": "sfx", "result": r}));
        }
        let pacing = by_source("pacing");
        if !pacing.is_empty() {
            let confirm: Vec<Value> = pacing.iter().map(|(prop, _)| prop.confirm.clone()).collect();
            let r = s.execute("pacing.analyze", json!({"confirm": confirm}))?;
            results.push(json!({"source": "pacing", "result": r}));
        }
        let continuity = by_source("continuity");
        if !continuity.is_empty() {
            let confirm: Vec<Value> = continuity.iter().map(|(prop, _)| prop.confirm.clone()).collect();
            let r = s.execute("continuity.check", json!({"confirm": confirm}))?;
            results.push(json!({"source": "continuity", "result": r}));
        }
        let duplicates = by_source("duplicates");
        if !duplicates.is_empty() {
            let confirm: Vec<Value> = duplicates
                .iter()
                .map(|(prop, entry)| {
                    let mut c = prop.confirm.clone();
                    if let Some(keep) = entry.get("keep") {
                        c["keep"] = keep.clone();
                    }
                    if let Some(force) = entry.get("force") {
                        c["force"] = force.clone();
                    }
                    c
                })
                .collect();
            let r = s.execute("transcript.findDuplicates", json!({"confirm": confirm}))?;
            results.push(json!({"source": "duplicates", "result": r}));
        }
        let fillers = by_source("fillers");
        if !fillers.is_empty() {
            let auto_batch = fillers.iter().any(|(prop, _)| prop.confirm["autoBatch"] == json!(true));
            let review: Vec<Value> =
                fillers.iter().filter(|(prop, _)| prop.confirm["autoBatch"] != json!(true)).map(|(prop, _)| prop.confirm.clone()).collect();
            // Review-only accepts must not drag the auto tier with them:
            // an empty auto list leaves only the confirmed review hits.
            let params =
                if auto_batch { json!({"confirm": review, "includeReview": false}) } else { json!({"fillers": [], "confirm": review, "includeReview": false}) };
            let r = s.execute("transcript.removeFillers", params)?;
            results.push(json!({"source": "fillers", "result": r}));
        }
        let silence = by_source("silence");
        if !silence.is_empty() {
            for (prop, _) in silence {
                let r = s.execute("clip.removeSilence", prop.confirm.clone())?;
                results.push(json!({"source": "silence", "result": r}));
            }
        }
        // Learn last-used values from this explicit apply (§25), folded into
        // the same undo step.
        let mut next = s.project.settings.ai_studio.clone().normalized();
        let mut changed = false;
        if next.preferences.sfx_intensity != options.sfx_intensity {
            next.preferences.sfx_intensity = options.sfx_intensity.clone();
            changed = true;
        }
        if next.preferences.silence_threshold_db != options.silence_threshold_db
            || next.preferences.silence_min_seconds != options.silence_min_seconds
            || next.preferences.silence_keep_seconds != options.silence_keep_seconds
        {
            next.preferences.silence_threshold_db = options.silence_threshold_db;
            next.preferences.silence_min_seconds = options.silence_min_seconds;
            next.preferences.silence_keep_seconds = options.silence_keep_seconds;
            changed = true;
        }
        for kind in DIRECTOR_TYPES {
            let enabled = options.director_types.iter().any(|x| x == kind);
            if next.preferences.director_enabled(kind) != enabled {
                next.preferences.director_toggles.insert((*kind).to_string(), enabled);
                changed = true;
            }
        }
        if changed {
            let next = next.normalized();
            s.edit("AI Studio Preferences", move |pr, _| {
                pr.settings.ai_studio = next;
                Ok(())
            })?;
        }
        Ok(results)
    })?;
    Ok(json!({"applied": applied_ids.len(), "appliedIds": applied_ids, "results": results}))
}

fn apply_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    let accept = p.get("accept").and_then(Value::as_array).cloned().ok_or_else(|| bad("ai.proposals.apply", "`accept` must be an array of {id} entries"))?;
    let agg = aggregate(s, p, "ai.proposals.apply")?;
    apply_selected(s, &agg, &accept, "ai.proposals.apply")
}

fn apply_auto_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    let agg = aggregate(s, p, "ai.proposals.applyAuto")?;
    if agg.settings.mode == AiMode::Assisted {
        return Ok(json!({
            "applied": 0,
            "appliedIds": [],
            "mode": "assisted",
            "reason": "assisted mode (§26): nothing applies without an explicit accept",
            "pending": agg.proposals.len(),
        }));
    }
    let eligible: Vec<&Proposal> = agg.proposals.iter().filter(|x| x.auto_eligible(&agg.settings)).collect();
    // Additive proposals all apply; of the ripple families only the strongest
    // applies now, the rest stay pending for the next refresh.
    let mut ripple_best: Option<&str> = None;
    let mut ripple_best_conf = -1.0f64;
    for prop in &eligible {
        if let Some(group) = prop.ripple_group
            && prop.confidence > ripple_best_conf
        {
            ripple_best = Some(group);
            ripple_best_conf = prop.confidence;
        }
    }
    let mut accept: Vec<Value> = Vec::new();
    let mut deferred: Vec<Value> = Vec::new();
    for prop in &eligible {
        if prop.ripple_group.is_none() || prop.ripple_group == ripple_best {
            accept.push(json!({"id": prop.id}));
        } else {
            deferred.push(json!({"id": prop.id, "reason": "another ripple family applied first; refresh and apply auto again"}));
        }
    }
    let mut result = apply_selected(s, &agg, &accept, "ai.proposals.applyAuto")?;
    if let Some(obj) = result.as_object_mut() {
        obj.insert("mode".into(), json!("auto"));
        obj.insert("eligible".into(), json!(eligible.len()));
        obj.insert("deferred".into(), json!(deferred));
        obj.insert(
            "note".into(),
            json!("Auto-accepted only at/above your per-operation thresholds. Deleting spoken words is never auto-applied (§32 hard floor), and music-guarded proposals are excluded."),
        );
    }
    Ok(result)
}

fn reject_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    let ids = p.get("ids").and_then(Value::as_array).ok_or_else(|| bad("ai.proposals.reject", "`ids` must be an array of proposal ids"))?;
    let mut added = 0usize;
    for id in ids {
        let id = id.as_str().ok_or_else(|| bad("ai.proposals.reject", "`ids` must be an array of proposal ids"))?;
        if s.ai_rejected_proposals.insert(id.to_string()) {
            added += 1;
        }
    }
    Ok(
        json!({"rejected": added, "rejectedTotal": s.ai_rejected_proposals.len(), "note": "Rejected ids are session-only state, not stored in the project file."}),
    )
}

fn clear_rejected_cmd(s: &mut Session, _p: &Value) -> Result<Value> {
    let cleared = s.ai_rejected_proposals.len();
    s.ai_rejected_proposals.clear();
    Ok(json!({"cleared": cleared}))
}

// -------------------------------------------------------------------------------------------- preferences

fn settings_json(settings: &AiStudioSettings) -> Value {
    let mut value = serde_json::to_value(settings).unwrap_or_else(|_| json!({}));
    if let Some(obj) = value.as_object_mut() {
        obj.insert("operationKinds".into(), json!(OPERATION_KINDS));
        obj.insert("directorTypes".into(), json!(DIRECTOR_TYPES));
        obj.insert("hardFloorOperations".into(), json!(["duplicateSpeech", "fillerReview", "speechDeletion"]));
        obj.insert(
            "storage".into(),
            json!("Stored in the project file under settings.aiStudio (§25). Assisted is the default; speech-deletion thresholds are shown for transparency but never honoured (§32 hard floor)."),
        );
    }
    value
}

fn preferences_get_cmd(s: &mut Session, _p: &Value) -> Result<Value> {
    Ok(settings_json(&s.project.settings.ai_studio.clone().normalized()))
}

fn preferences_set_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "ai.preferences.set";
    let mut next = s.project.settings.ai_studio.clone().normalized();
    if let Some(mode) = p.get("mode").filter(|v| !v.is_null()) {
        let mode = mode.as_str().ok_or_else(|| bad(cmd, "`mode` must be \"assisted\" or \"auto\""))?;
        next.mode = AiMode::from_name(mode).ok_or_else(|| bad(cmd, "`mode` must be \"assisted\" or \"auto\""))?;
    }
    if let Some(thresholds) = p.get("thresholds").filter(|v| !v.is_null()) {
        let thresholds = thresholds.as_object().ok_or_else(|| bad(cmd, "`thresholds` must be an object keyed by operation"))?;
        for (operation, value) in thresholds {
            if !OPERATION_KINDS.contains(&operation.as_str()) {
                return Err(bad(cmd, format!("unknown operation `{operation}` (use {})", OPERATION_KINDS.join(", "))));
            }
            let value = match value {
                Value::Null => None,
                Value::Number(n) => Some(n.as_f64().ok_or_else(|| bad(cmd, format!("threshold for {operation} must be a number or null")))?),
                _ => return Err(bad(cmd, format!("threshold for {operation} must be a number or null"))),
            };
            if value.is_some_and(|v| !v.is_finite() || !(0.0..=MAX_CONFIDENCE).contains(&v)) {
                return Err(bad(cmd, format!("threshold for {operation} must be between 0 and 0.97, or null for never")));
            }
            next.thresholds.set(operation, value);
        }
    }
    if let Some(prefs) = p.get("preferences").filter(|v| !v.is_null()) {
        let prefs = prefs.as_object().ok_or_else(|| bad(cmd, "`preferences` must be an object"))?;
        for (key, value) in prefs {
            match key.as_str() {
                "interfaceLanguage" => {
                    let v = value.as_str().ok_or_else(|| bad(cmd, "`interfaceLanguage` must be system, en or ar"))?;
                    if !matches!(v, "system" | "en" | "ar") {
                        return Err(bad(cmd, "`interfaceLanguage` must be system, en or ar"));
                    }
                    next.preferences.interface_language = v.to_string();
                }
                "captionStyle" => {
                    next.preferences.caption_style = value.as_str().ok_or_else(|| bad(cmd, "`captionStyle` must be text"))?.to_string();
                }
                "sfxIntensity" => {
                    let v = value.as_str().ok_or_else(|| bad(cmd, "`sfxIntensity` must be subtle, standard or intense"))?;
                    if !matches!(v, "subtle" | "standard" | "intense") {
                        return Err(bad(cmd, "`sfxIntensity` must be subtle, standard or intense"));
                    }
                    next.preferences.sfx_intensity = v.to_string();
                }
                "silenceThresholdDb" => {
                    let v = value.as_f64().ok_or_else(|| bad(cmd, "`silenceThresholdDb` must be a number"))?;
                    if !(-90.0..=-5.0).contains(&v) {
                        return Err(bad(cmd, "`silenceThresholdDb` must be between -90 and -5"));
                    }
                    next.preferences.silence_threshold_db = v;
                }
                "silenceMinSeconds" => {
                    let v = value.as_f64().ok_or_else(|| bad(cmd, "`silenceMinSeconds` must be a number"))?;
                    if !(0.05..=60.0).contains(&v) {
                        return Err(bad(cmd, "`silenceMinSeconds` must be between 0.05 and 60"));
                    }
                    next.preferences.silence_min_seconds = v;
                }
                "silenceKeepSeconds" => {
                    let v = value.as_f64().ok_or_else(|| bad(cmd, "`silenceKeepSeconds` must be a number"))?;
                    if !(0.0..=10.0).contains(&v) {
                        return Err(bad(cmd, "`silenceKeepSeconds` must be between 0 and 10"));
                    }
                    next.preferences.silence_keep_seconds = v;
                }
                "kineticPreset" => {
                    let v = value.as_str().ok_or_else(|| bad(cmd, "`kineticPreset` must be text"))?;
                    if !matches!(v, "arabic-highlight" | "arabic-reveal" | "arabic-pop" | "shorts-highlight" | "custom") {
                        return Err(bad(cmd, "`kineticPreset` must be arabic-highlight, arabic-reveal, arabic-pop, shorts-highlight or custom"));
                    }
                    next.preferences.kinetic_preset = v.to_string();
                }
                "directorToggles" => {
                    let toggles = value.as_object().ok_or_else(|| bad(cmd, "`directorToggles` must be an object keyed by director kind"))?;
                    for (kind, enabled) in toggles {
                        if !DIRECTOR_TYPES.contains(&kind.as_str()) {
                            return Err(bad(cmd, format!("unknown director type `{kind}`")));
                        }
                        let enabled = enabled.as_bool().ok_or_else(|| bad(cmd, format!("director toggle `{kind}` must be true or false")))?;
                        next.preferences.director_toggles.insert(kind.clone(), enabled);
                    }
                }
                other => return Err(bad(cmd, format!("unknown preference `{other}`"))),
            }
        }
    }
    let next = next.normalized();
    if next != s.project.settings.ai_studio.clone().normalized() {
        let stored = next.clone();
        s.edit("AI Studio Preferences", move |pr, _| {
            pr.settings.ai_studio = stored;
            Ok(())
        })?;
    }
    Ok(settings_json(&next))
}

fn preferences_reset_cmd(s: &mut Session, _p: &Value) -> Result<Value> {
    if !s.project.settings.ai_studio.is_default() {
        s.edit("Reset AI Studio Preferences", |pr, _| {
            pr.settings.ai_studio = AiStudioSettings::default();
            Ok(())
        })?;
    }
    Ok(settings_json(&AiStudioSettings::default()))
}

// -------------------------------------------------------------------------------------------- inspector

fn inspector_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "ai.inspector";
    let q = s.active_sequence().cloned().ok_or(EngineError::NoSequence)?;
    let target_clip: Option<ClipId> = match u64_p(p, "clip") {
        Some(id) => {
            if q.find_item(ClipId(id)).is_none() {
                return Err(bad(cmd, format!("no clip {id} in the active sequence")));
            }
            Some(ClipId(id))
        }
        None => s.state.selection.first().copied().filter(|id| q.find_item(*id).is_some()),
    };
    let (target, range, linked): (Value, (Tick, Tick), BTreeSet<u64>) = match target_clip {
        Some(id) => {
            let (track_id, clip) = q.find_item(id).ok_or_else(|| bad(cmd, format!("no clip {} in the active sequence", id.0)))?;
            let track = q.track(track_id);
            let linked: BTreeSet<u64> = q
                .all_tracks()
                .flat_map(|t| t.items.iter())
                .filter(|it| it.id == id || (clip.link.is_some() && it.link == clip.link))
                .map(|it| it.id.0)
                .collect();
            (
                json!({
                    "type": "clip",
                    "clip": id.0,
                    "name": clip.name,
                    "track": track.map(|t| t.name.clone()),
                    "trackKind": track.map(|t| format!("{:?}", t.kind).to_lowercase()),
                    "start": secs(clip.start),
                    "end": secs(clip.end()),
                    "startTicks": clip.start.0,
                    "endTicks": clip.end().0,
                    "durationSeconds": secs(clip.duration),
                    "enabled": clip.enabled,
                    "essentialType": clip.essential.as_ref().map(|e| e.kind.id()),
                }),
                (clip.start, clip.end()),
                linked,
            )
        }
        None => (
            json!({
                "type": "sequence",
                "name": s.state.active_sequence.and_then(|id| s.project.item(id)).map(|i| i.name.clone()),
                "start": 0.0,
                "end": secs(q.duration()),
                "startTicks": 0,
                "endTicks": q.duration().0,
                "durationSeconds": secs(q.duration()),
            }),
            (Tick::ZERO, q.duration()),
            BTreeSet::new(),
        ),
    };
    let overlaps = |a: Tick, b: Tick| a < range.1 && range.0 < b;

    // Transcript confidence summary (existing sequence transcript only).
    let words = crate::transcript::sequence_words(s);
    let scoped: Vec<_> = words.iter().filter(|w| target_clip.is_none() || linked.contains(&w.clip.0) || overlaps(w.start, w.end)).collect();
    let uncertain: Vec<_> = scoped.iter().filter(|w| w.is_uncertain()).collect();
    let transcript = if scoped.is_empty() {
        json!({"available": false, "words": 0, "reason": "no transcript words touch this target (transcribe first)"})
    } else {
        let mean = scoped.iter().map(|w| w.confidence as f64).sum::<f64>() / scoped.len() as f64;
        let min = scoped.iter().map(|w| w.confidence as f64).fold(1.0, f64::min);
        json!({
            "available": true,
            "words": scoped.len(),
            "meanConfidence": round3(mean.min(MAX_CONFIDENCE)),
            "minConfidence": round3(min),
            "uncertainWords": uncertain.len(),
            "uncertainExamples": uncertain.iter().take(10).map(|w| json!({
                "text": w.text, "start": secs(w.start), "end": secs(w.end), "confidence": round3(w.confidence as f64),
            })).collect::<Vec<_>>(),
            "note": "Recogniser confidence is an uncalibrated proxy, not measured accuracy (§29). Uncertain words are flagged for review, never auto-corrected.",
        })
    };

    // Pending proposals + pacing flags from one aggregation pass.
    let include_proposals = bool_p(p, "includeProposals").unwrap_or(true);
    let (pending, pacing, excluded_count) = if include_proposals {
        match aggregate(s, p, cmd) {
            Ok(agg) => {
                let touching: Vec<Value> = agg
                    .proposals
                    .iter()
                    .filter(|x| target_clip.is_none() || x.touches_clips.iter().any(|c| linked.contains(c)) || overlaps(x.start, x.end) || x.sequence_wide)
                    .map(|x| x.json(&agg.settings))
                    .collect();
                let pacing_total = agg.proposals.iter().filter(|x| x.source == "pacing").count()
                    + agg.excluded.iter().filter(|x| x["sourceEngine"] == json!("pacing")).count();
                let pacing_touching =
                    agg.proposals.iter().filter(|x| x.source == "pacing" && (target_clip.is_none() || overlaps(x.start, x.end) || x.sequence_wide)).count();
                (
                    json!({"available": true, "count": touching.len(), "proposals": touching}),
                    json!({"available": true, "flags": pacing_total, "touching": pacing_touching}),
                    agg.excluded.len(),
                )
            }
            Err(e) => (
                json!({"available": false, "count": 0, "proposals": [], "reason": e.to_string()}),
                json!({"available": false, "flags": 0, "touching": 0, "reason": e.to_string()}),
                0,
            ),
        }
    } else {
        // Pacing flags are still counted (one cheap dry run); only the full
        // proposal aggregation is skipped.
        let pacing = match aggregate(s, &json!({"sources": ["pacing"]}), cmd) {
            Ok(agg) => {
                let total = agg.proposals.len() + agg.excluded.len();
                let touching = agg.proposals.iter().filter(|x| target_clip.is_none() || overlaps(x.start, x.end) || x.sequence_wide).count();
                json!({"available": true, "flags": total, "touching": touching})
            }
            Err(e) => json!({"available": false, "flags": 0, "touching": 0, "reason": e.to_string()}),
        };
        (json!({"available": false, "count": 0, "proposals": [], "reason": "includeProposals is false"}), pacing, 0)
    };

    // Audio analysis summary: selected/linked audio clip measured by the
    // existing engine; a sequence target only summarises clip types (no
    // invented whole-sequence measurement).
    let audio = match target_clip {
        Some(id) => {
            let audio_clip = q
                .audio_tracks
                .iter()
                .flat_map(|t| t.items.iter())
                .find(|it| linked.contains(&it.id.0))
                .map(|it| it.id)
                .or_else(|| q.audio_tracks.iter().flat_map(|t| t.items.iter()).find(|it| it.id == id).map(|it| it.id));
            match audio_clip {
                Some(audio_id) => match s.execute("audio.analyze", json!({"clips": [audio_id.0]})) {
                    Ok(r) => json!({
                        "available": true,
                        "clip": audio_id.0,
                        "analysis": r["clips"][0],
                        "summary": r["summary"],
                        "note": r["note"],
                    }),
                    Err(e) => json!({"available": false, "clip": audio_id.0, "reason": e.to_string()}),
                },
                None => json!({"available": false, "reason": "the selected clip has no linked audio clip to analyse"}),
            }
        }
        None => {
            let mut by_type: BTreeMap<&str, usize> = BTreeMap::new();
            for track in &q.audio_tracks {
                for clip in &track.items {
                    let kind = clip.essential.as_ref().map(|e| e.kind.id()).unwrap_or("untyped");
                    *by_type.entry(kind).or_default() += 1;
                }
            }
            json!({
                "available": false,
                "reason": "sequence target: per-clip audio analysis is not run automatically; select a clip to measure it",
                "audioClipsByType": by_type,
            })
        }
    };

    // Rule violations: music guard + uncertain caption words.
    let violations = music_violations(s);
    let music: Vec<Value> =
        violations.iter().filter(|v| target_clip.is_none() || linked.contains(&v.clip.0) || overlaps(v.start, v.end)).map(MusicViolation::json).collect();
    let mut uncertain_captions: Vec<Value> = Vec::new();
    let mut uncertain_caption_words = 0usize;
    for track in &q.caption_tracks {
        for caption in &track.captions {
            if target_clip.is_some() && !overlaps(caption.start, caption.end()) {
                continue;
            }
            let bad_words = caption.words.iter().filter(|w| w.is_uncertain()).count();
            if bad_words > 0 {
                uncertain_caption_words += bad_words;
                if uncertain_captions.len() < 10 {
                    uncertain_captions.push(json!({
                        "caption": caption.id.0,
                        "track": track.name,
                        "start": secs(caption.start),
                        "end": secs(caption.end()),
                        "text": caption.plain_lines().join(" "),
                        "uncertainWords": bad_words,
                    }));
                }
            }
        }
    }

    Ok(json!({
        "target": target,
        "mode": s.project.settings.ai_studio.mode.name(),
        "transcript": transcript,
        "pacing": pacing,
        "pendingProposals": pending,
        "audio": audio,
        "violations": {
            "musicGuard": music,
            "musicGuardCount": music.len(),
            "uncertainCaptionWords": uncertain_caption_words,
            "uncertainCaptions": uncertain_captions,
            "excludedByMusicGuard": excluded_count,
        },
        "note": "Read-only aggregation of the existing engines (§24); no new analysis is invented here and nothing is changed.",
    }))
}

#[cfg(test)]
#[path = "proposal_backbone/tests.rs"]
mod tests;
