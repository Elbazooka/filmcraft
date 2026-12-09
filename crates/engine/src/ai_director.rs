//! LLM Director (§2 real) and vision scene analysis (§1/§22 real), built on the
//! provider layer in [`crate::ai_providers`]. The rule-based director
//! (`director.propose`) remains the offline fallback; this module adds meaning-based
//! proposals from a model the user configured with their own (usually free) key.
//!
//! Guardrails — the model proposes, local validation disposes:
//! - Structured output only, schema-validated locally; invalid JSON is rejected
//!   whole, never partially applied.
//! - Every proposal's evidence quote must match the transcript verbatim
//!   (normalised word sequence), numbers must appear as digits in the evidence,
//!   Shorts hooks must be verbatim, names/titles/quotes must appear in the
//!   evidence. Anything else is dropped with a stated reason.
//! - Quote cards always carry an EMPTY source line for the user to fill from a
//!   verified source; religious text is never invented or attributed by the model.
//! - Confidence is model-estimated, capped at 0.97, and labelled as such.
//! - Assisted mode only: preview (one send, estimate shown first via
//!   `estimateOnly`), accept per proposal, one grouped undo, rollback on failure.
//!   Confirm re-validates evidence against the current transcript before applying.
//! - No music is ever proposed (§32). SFX suggestions land as markers pointing at
//!   `sfx.propose`, Shorts candidates as markers pointing at the Shorts generator —
//!   suggestions, not silent generation.

use filmcraft_edit::transcript::{SeqWord, filler_match_key};
use filmcraft_time::{TICKS_PER_SECOND, Tick};
use serde_json::{Value, json};

use crate::ai_providers::{ChatRequest, ImagePart, chat, estimate};
use crate::commands::{CommandSpec, bad, bool_p, has_seq};
use crate::director::{ClipSpan, Proposal, clip_spans, quote, sentences};
use crate::graphic_templates::fold_undo;
use crate::{Result, Session};

const DIRECTOR_CMD: &str = "director.aiPropose";
const VISION_CMD: &str = "scene.aiAnalyze";
const MAX_CONFIDENCE: f64 = 0.97;

fn secs(t: Tick) -> f64 {
    t.0 as f64 / TICKS_PER_SECOND as f64
}

/// Normalised word keys of a text, for verbatim checks that survive punctuation
/// and Arabic orthography differences but not word changes.
fn word_keys(text: &str) -> Vec<String> {
    text.split_whitespace().map(filler_match_key).filter(|k| !k.is_empty()).collect()
}

/// Is `needle` a verbatim (normalised) contiguous word sequence inside `haystack`?
fn verbatim_in(needle: &str, haystack_keys: &[String]) -> bool {
    let needle_keys = word_keys(needle);
    if needle_keys.is_empty() || needle_keys.len() > haystack_keys.len() {
        return false;
    }
    haystack_keys.windows(needle_keys.len()).any(|w| w == needle_keys.as_slice())
}

fn arabic_indic(n: &str) -> String {
    n.chars()
        .map(|c| match c {
            '0'..='9' => char::from_u32(0x660 + c as u32 - '0' as u32).unwrap_or(c),
            '.' => '٫',
            other => other,
        })
        .collect()
}

/// A number is only shown when its digits literally appear in the evidence
/// (Western or Arabic-Indic). Spelled-out numbers are the rule director's job.
fn number_in_evidence(value: f64, evidence: &str) -> bool {
    let plain = if value.fract() == 0.0 { format!("{}", value as i64) } else { format!("{value}") };
    let grouped = {
        let (int, frac) = plain.split_once('.').map_or((plain.as_str(), None), |(i, f)| (i, Some(f)));
        let mut out = String::new();
        for (i, c) in int.chars().enumerate() {
            if i > 0 && (int.len() - i) % 3 == 0 {
                out.push(',');
            }
            out.push(c);
        }
        match frac {
            Some(f) => format!("{out}.{f}"),
            None => out,
        }
    };
    [plain.clone(), grouped.clone(), arabic_indic(&plain), arabic_indic(&grouped)].iter().any(|form| evidence.contains(form.as_str()))
}

struct SentenceInfo {
    index: usize,
    start: Tick,
    end: Tick,
    text: String,
    uncertain_share: f64,
}

fn sentence_infos(words: &[SeqWord]) -> Vec<SentenceInfo> {
    sentences(words)
        .iter()
        .enumerate()
        .map(|(index, range)| {
            let slice = &words[range.clone()];
            let uncertain = slice.iter().filter(|w| w.confidence < 0.60).count();
            SentenceInfo {
                index,
                start: slice.first().map(|w| w.start).unwrap_or(Tick::ZERO),
                end: slice.last().map(|w| w.end).unwrap_or(Tick::ZERO),
                text: quote(slice),
                uncertain_share: if slice.is_empty() { 0.0 } else { uncertain as f64 / slice.len() as f64 },
            }
        })
        .collect()
}

fn director_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "proposals": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "kind": {"type": "string", "enum": ["infographicCounter","infographicRing","infographicBars","map","punchIn","lowerThird","chapterTitle","quoteCard","cameraDrift","brollMarker","sfxSuggestion","shortsCandidate"]},
                        "sentence": {"type": "integer"},
                        "endSentence": {"type": "integer"},
                        "evidence": {"type": "string"},
                        "reason": {"type": "string"},
                        "confidence": {"type": "number"},
                        "value": {"type": "number"},
                        "suffix": {"type": "string"},
                        "items": {"type": "array", "items": {"type": "object", "properties": {"label": {"type": "string"}, "value": {"type": "number"}}, "required": ["label","value"]}},
                        "place": {"type": "string"},
                        "name": {"type": "string"},
                        "role": {"type": "string"},
                        "title": {"type": "string"},
                        "quote": {"type": "string"},
                        "sfxKind": {"type": "string", "enum": ["whoosh","riser","hit","heartbeat","bedNight","bedWind","bedRoom"]},
                        "hook": {"type": "string"}
                    },
                    "required": ["kind", "sentence", "evidence", "reason", "confidence"]
                }
            }
        },
        "required": ["proposals"]
    })
}

fn director_prompt(infos: &[SentenceInfo], clips: &[ClipSpan], max: usize) -> (String, String) {
    let system = "You are an experienced Arabic video editor's director assistant for Egyptian/Arabic educational and documentary videos. \
You propose visual treatments for moments in a transcript. Hard rules: evidence must copy the exact spoken words; numbers must be exactly as spoken; \
never invent quotes, sources, religious text or facts; never suggest music (sound effects and ambience only); a Shorts hook must be the exact spoken words; \
prefer fewer, stronger proposals over many weak ones. Reply with JSON only, matching the schema."
        .to_string();
    let mut user = format!("Propose at most {max} treatments. Sentences (index, start-end seconds, text):\n");
    for info in infos {
        user.push_str(&format!("[{}] {:.1}-{:.1}s: {}\n", info.index, secs(info.start), secs(info.end), info.text));
    }
    let stills = clips.iter().filter(|c| c.still).count();
    let presenter = clips.iter().filter(|c| !c.still).count();
    user.push_str(&format!(
        "\nTimeline: {presenter} presenter/footage clip(s), {stills} still image(s). Kinds: infographicCounter (one spoken number, value+suffix), \
infographicRing (spoken percentage, value), infographicBars (2+ labelled numbers, items), map (place named, place), punchIn (emphasis moment), \
lowerThird (named person introduced, name+role), chapterTitle (new section, title from the sentence's own words), quoteCard (quoted speech, quote verbatim), \
cameraDrift (still held under narration), brollMarker (long presenter stretch needing B-roll), sfxSuggestion (sfxKind), \
shortsCandidate (self-contained segment, sentence..endSentence, hook verbatim from its first sentence). \
evidence = the exact sentence words that justify the proposal. confidence 0..1 is your honest estimate."
    ));
    (system, user)
}

/// Validate one model proposal into a backbone-shaped [`Proposal`], or drop it
/// with the reason. This is the local gate the model cannot talk its way past.
fn validate_proposal(raw: &Value, infos: &[SentenceInfo], clips: &[ClipSpan], transcript_keys: &[String]) -> std::result::Result<Proposal, String> {
    let kind_str = raw["kind"].as_str().ok_or("missing kind")?;
    let sentence_idx = raw["sentence"].as_u64().ok_or("missing sentence index")? as usize;
    let info = infos.get(sentence_idx).ok_or_else(|| format!("sentence {sentence_idx} does not exist"))?;
    let evidence = raw["evidence"].as_str().unwrap_or_default().trim().to_string();
    if evidence.is_empty() || !verbatim_in(&evidence, transcript_keys) {
        return Err("evidence does not match the transcript verbatim".into());
    }
    if info.uncertain_share > 0.5 {
        return Err("most evidence words are below 0.60 recogniser confidence".into());
    }
    let reason = raw["reason"].as_str().unwrap_or_default().trim().to_string();
    let confidence = raw["confidence"].as_f64().unwrap_or(0.5).clamp(0.05, MAX_CONFIDENCE);
    let mut reasons = vec![if reason.is_empty() { "model proposal".to_string() } else { reason }];
    reasons.push("confidence is model-estimated, not measured".into());
    let at = info.start;
    let base = |kind: &'static str, command: &'static str, payload: Value, editable: Vec<&'static str>| Proposal {
        id: String::new(),
        kind,
        start: info.start,
        end: info.end,
        evidence: evidence.clone(),
        confidence,
        reasons: reasons.clone(),
        command,
        payload,
        editable,
    };
    let proposal = match kind_str {
        "infographicCounter" => {
            let value = raw["value"].as_f64().ok_or("counter needs a numeric value")?;
            if !number_in_evidence(value, &evidence) {
                return Err(format!("number {value} does not appear as digits in the evidence"));
            }
            base(
                "infographicCounter",
                "graphics.infographic",
                json!({"kind": "counter", "from": 0, "to": value, "suffix": raw["suffix"].as_str().unwrap_or_default(), "rtl": true, "digits": "arabic", "seconds": 5, "source": evidence, "time": at.0}),
                vec!["title", "label", "to", "suffix", "seconds", "source"],
            )
        }
        "infographicRing" => {
            let value = raw["value"].as_f64().ok_or("ring needs a numeric percent value")?;
            if !(0.0..=100.0).contains(&value) || !number_in_evidence(value, &evidence) {
                return Err(format!("percent {value} is out of range or not in the evidence as digits"));
            }
            base(
                "infographicRing",
                "graphics.infographic",
                json!({"kind": "ring", "percent": value, "rtl": true, "digits": "arabic", "seconds": 5, "source": evidence, "time": at.0}),
                vec!["title", "percent", "seconds", "source"],
            )
        }
        "infographicBars" => {
            let items = raw["items"].as_array().filter(|a| a.len() >= 2).ok_or("bars need at least two items")?;
            let mut clean = Vec::new();
            for item in items {
                let label = item["label"].as_str().unwrap_or_default().trim();
                let value = item["value"].as_f64().ok_or("bar item needs a numeric value")?;
                if label.is_empty() || !verbatim_in(label, transcript_keys) {
                    return Err(format!("bar label «{label}» is not in the transcript"));
                }
                if !number_in_evidence(value, &evidence) {
                    return Err(format!("bar value {value} does not appear as digits in the evidence"));
                }
                clean.push(json!({"label": label, "value": value}));
            }
            base(
                "infographicBars",
                "graphics.infographic",
                json!({"kind": "bars", "items": clean, "rtl": true, "digits": "arabic", "seconds": 6, "source": evidence, "time": at.0}),
                vec!["title", "items", "seconds", "source"],
            )
        }
        "map" => {
            let place_name = raw["place"].as_str().unwrap_or_default().trim();
            let place = crate::maps::GAZETTEER
                .iter()
                .find(|pl| pl.name_ar == place_name || pl.name.eq_ignore_ascii_case(place_name))
                .ok_or_else(|| format!("place «{place_name}» is not in the gazetteer; refusing to guess coordinates"))?;
            if !verbatim_in(place.name_ar, transcript_keys) && !verbatim_in(place_name, transcript_keys) {
                return Err(format!("place «{place_name}» is not spoken in the transcript"));
            }
            base(
                "map",
                "graphics.map",
                json!({"region": if place.country == "EGY" { "egypt" } else { "arab" }, "title": place.name_ar, "highlight": place.country, "pins": [place.name_ar], "rtl": true, "seconds": 6, "time": at.0}),
                vec!["title", "region", "highlight", "pins", "seconds"],
            )
        }
        "punchIn" => {
            let clip = clips.iter().find(|c| !c.still && at >= c.start && at < c.end).ok_or("no presenter/footage clip under this moment to punch in on")?;
            base(
                "punchIn",
                "clip.punchIn",
                json!({"clips": [clip.clip.0], "confirm": [{"clip": clip.clip.0, "time": secs(at)}]}),
                vec!["zoomPercent", "anchor"],
            )
        }
        "lowerThird" => {
            let name = raw["name"].as_str().unwrap_or_default().trim();
            if name.is_empty() || !verbatim_in(name, transcript_keys) {
                return Err(format!("name «{name}» is not spoken in the transcript; verify spelling from the audio"));
            }
            let mut p = base(
                "lowerThird",
                "graphics.template.apply",
                json!({"template": "builtin:ar-lower-third", "values": {"name": name, "role": raw["role"].as_str().unwrap_or_default()}, "time": at.0}),
                vec!["values"],
            );
            p.reasons.push("check the name spelling before accepting".into());
            p
        }
        "chapterTitle" => {
            let title = raw["title"].as_str().unwrap_or_default().trim();
            if title.is_empty() || !verbatim_in(title, transcript_keys) {
                return Err("chapter title must come from the sentence's own words".into());
            }
            base(
                "chapterTitle",
                "graphics.template.apply",
                json!({"template": "builtin:ar-chapter-title", "values": {"chapter": "", "title": title, "note": ""}, "time": at.0}),
                vec!["values"],
            )
        }
        "quoteCard" => {
            let text = raw["quote"].as_str().unwrap_or_default().trim();
            if text.is_empty() || !verbatim_in(text, transcript_keys) {
                return Err("quote is not verbatim in the transcript; refusing to put words on a card".into());
            }
            let mut p = base(
                "quoteCard",
                "graphics.template.apply",
                // Source is ALWAYS empty: the user fills it from a verified source.
                json!({"template": "builtin:ar-quote-dark", "values": {"quote": text, "source": ""}, "time": at.0}),
                vec!["values"],
            );
            p.reasons.push("the source line is left empty: fill it from a verified source before publishing".into());
            p
        }
        "cameraDrift" => {
            let clip =
                clips.iter().find(|c| c.still && !c.motion && at >= c.start && at < c.end).ok_or("no still image without camera motion under this moment")?;
            let mut p = base("cameraDrift", "clip.cameraDrift", json!({"clips": [clip.clip.0], "preset": "auto"}), vec!["preset", "zoomPercent", "panPercent"]);
            p.start = clip.start;
            p.end = clip.end;
            p
        }
        "brollMarker" => base(
            "brollMarker",
            "markers.add",
            json!({"time": at.0, "name": "B-Roll؟", "comment": format!("AI director suggestion: B-roll here. Evidence: {evidence}")}),
            vec!["name", "comment"],
        ),
        "sfxSuggestion" => {
            let sfx_kind = raw["sfxKind"].as_str().unwrap_or_default();
            if !["whoosh", "riser", "hit", "heartbeat", "bedNight", "bedWind", "bedRoom"].contains(&sfx_kind) {
                return Err(format!("unknown SFX kind «{sfx_kind}» (SFX/ambience only, never music)"));
            }
            base(
                "sfxSuggestion",
                "markers.add",
                json!({"time": at.0, "name": format!("SFX: {sfx_kind}"), "comment": format!("AI director SFX suggestion ({sfx_kind}, no music). Apply via sfx.propose so levels duck under narration. Evidence: {evidence}")}),
                vec!["name", "comment"],
            )
        }
        "shortsCandidate" => {
            let hook = raw["hook"].as_str().unwrap_or_default().trim();
            if hook.is_empty() || !verbatim_in(hook, &word_keys(&info.text)) {
                return Err("Shorts hook is not verbatim from its first sentence; misleading hooks are refused".into());
            }
            let end_idx = raw["endSentence"].as_u64().map(|n| n as usize).unwrap_or(sentence_idx);
            let end_info = infos.get(end_idx).filter(|e| e.index >= sentence_idx).ok_or("endSentence is before the start or does not exist")?;
            let mut p = base(
                "shortsCandidate",
                "markers.add",
                json!({"time": at.0, "name": "Shorts؟", "comment": format!("AI director Shorts candidate {:.1}-{:.1}s, hook verbatim: «{hook}». Generate it with the Shorts generator so reframing/captions are applied properly.", secs(at), secs(end_info.end))}),
                vec!["name", "comment"],
            );
            p.end = end_info.end;
            p
        }
        other => return Err(format!("unknown proposal kind «{other}»")),
    };
    Ok(proposal)
}

/// Parse + validate a model reply. Invalid JSON rejects the whole reply.
pub(crate) fn parse_director_reply(
    text: &str,
    infos: &[SentenceInfo],
    clips: &[ClipSpan],
    transcript_keys: &[String],
    max: usize,
) -> std::result::Result<(Vec<Proposal>, Vec<Value>), String> {
    let cleaned = text.trim().trim_start_matches("```json").trim_start_matches("```").trim_end_matches("```").trim();
    let v: Value = serde_json::from_str(cleaned).map_err(|e| format!("model reply is not valid JSON ({e}); nothing was applied"))?;
    let raw_list = v["proposals"].as_array().ok_or("model reply has no proposals array; nothing was applied")?;
    let mut proposals = Vec::new();
    let mut dropped = Vec::new();
    for raw in raw_list.iter().take(max.saturating_mul(2)) {
        match validate_proposal(raw, infos, clips, transcript_keys) {
            Ok(p) => proposals.push(p),
            Err(why) => dropped.push(json!({"kind": raw["kind"].as_str().unwrap_or("?"), "dropped": why})),
        }
    }
    proposals.sort_by(|a, b| a.start.cmp(&b.start).then(a.kind.cmp(b.kind)));
    proposals.truncate(max);
    for (i, p) in proposals.iter_mut().enumerate() {
        p.id = format!("ai-{}-{}-{}", p.kind, p.start.0, i);
        p.confidence = p.confidence.min(MAX_CONFIDENCE);
    }
    Ok((proposals, dropped))
}

fn proposal_json(p: &Proposal, provider: &str, model: &str) -> Value {
    let mut v = p.json();
    v["sourceEngine"] = json!("aiDirector");
    v["confidenceLabel"] = json!("model-estimated");
    v["provider"] = json!(provider);
    v["model"] = json!(model);
    v["risk"] = json!(if p.command == "markers.add" { "low" } else { "medium" });
    v
}

/// Kind → the only command an accepted AI proposal of that kind may run.
fn command_for_kind(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "infographicCounter" | "infographicRing" | "infographicBars" => "graphics.infographic",
        "map" => "graphics.map",
        "punchIn" => "clip.punchIn",
        "lowerThird" | "chapterTitle" | "quoteCard" => "graphics.template.apply",
        "cameraDrift" => "clip.cameraDrift",
        "brollMarker" | "sfxSuggestion" | "shortsCandidate" => "markers.add",
        _ => return None,
    })
}

fn director_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    let max = p.get("maxProposals").and_then(Value::as_u64).map(|n| (n as usize).clamp(1, 60)).unwrap_or(24);
    let words = crate::transcript::sequence_words(s);
    if words.is_empty() {
        return Err(bad(DIRECTOR_CMD, "the sequence has no transcript; transcribe first so proposals can cite the spoken words"));
    }
    let infos = sentence_infos(&words);
    let clips = clip_spans(s);
    let transcript_keys = word_keys(&quote(&words));

    // Confirm path: proposals come back from the preview; re-validate evidence
    // against the CURRENT transcript before anything is applied.
    if let Some(confirm) = p.get("confirm").and_then(Value::as_array) {
        if confirm.is_empty() {
            return Err(bad(DIRECTOR_CMD, "confirm is empty; tick Accept on proposals first"));
        }
        let mut batch: Vec<(String, &'static str, Value)> = Vec::new();
        for entry in confirm {
            let id = entry["id"].as_str().unwrap_or_default().to_string();
            let kind = entry["kind"].as_str().unwrap_or_default();
            let command = command_for_kind(kind).ok_or_else(|| bad(DIRECTOR_CMD, format!("proposal `{id}` has unknown kind `{kind}`; preview again")))?;
            if entry["command"].as_str() != Some(command) {
                return Err(bad(DIRECTOR_CMD, format!("proposal `{id}` command does not match its kind; preview again")));
            }
            let evidence = entry["evidence"].as_str().unwrap_or_default();
            if !verbatim_in(evidence, &transcript_keys) {
                return Err(bad(DIRECTOR_CMD, format!("proposal `{id}` evidence no longer matches the transcript; preview again")));
            }
            let mut payload = entry["payload"].clone();
            if !payload.is_object() {
                return Err(bad(DIRECTOR_CMD, format!("proposal `{id}` has no payload; preview again")));
            }
            if kind == "quoteCard" {
                // The source line is the user's to fill from a verified source —
                // unless they edited it themselves in the confirm entry.
                if entry.get("edits").and_then(|e| e.get("values")).is_none() {
                    payload["values"]["source"] = json!("");
                }
            }
            if let Some(edits) = entry.get("edits").and_then(Value::as_object) {
                let editable: Vec<&str> = entry["editable"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                for (k, v) in edits {
                    if !editable.contains(&k.as_str()) {
                        return Err(bad(DIRECTOR_CMD, format!("proposal `{id}` does not allow editing `{k}`")));
                    }
                    payload[k] = v.clone();
                }
            }
            if !batch.iter().any(|(existing, _, _)| existing == &id) {
                batch.push((id, command, payload));
            }
        }
        let before = s.history.undo.len();
        let mut applied = Vec::new();
        for (id, command, payload) in &batch {
            match s.execute(command, payload.clone()) {
                Ok(result) => applied.push(json!({"id": id, "command": command, "result": result})),
                Err(e) => {
                    fold_undo(s, before, "AI Director: Apply Proposals");
                    if s.history.undo.len() > before {
                        let _ = s.execute("edit.undo", json!({}));
                    }
                    return Err(bad(DIRECTOR_CMD, format!("proposal `{id}` failed and the batch was rolled back: {e}")));
                }
            }
        }
        fold_undo(s, before, "AI Director: Apply Proposals");
        s.toast(format!("AI Director: {} proposal(s) applied (one undo step)", applied.len()));
        return Ok(json!({"applied": applied.len(), "appliedProposals": applied, "mode": "assisted", "engine": "llm"}));
    }

    let (system, user) = director_prompt(&infos, &clips, max);
    if bool_p(p, "estimateOnly").unwrap_or(false) {
        return Ok(json!({
            "estimateOnly": true,
            "sent": false,
            "estimate": estimate("director", system.len() + user.len(), 0),
            "sentences": infos.len(),
            "note": "Nothing was sent. Confirm to send the transcript sentences to the first usable provider; evidence is validated locally before any proposal is shown.",
        }));
    }
    if !bool_p(p, "dryRun").unwrap_or(false) {
        return Err(bad(
            DIRECTOR_CMD,
            "preview with `estimateOnly: true`, then `dryRun: true` to send, then apply accepted proposals via `confirm` (assisted mode: nothing auto-applies)",
        ));
    }
    let outcome = chat("director", &ChatRequest { system, user, images: Vec::new(), json_schema: Some(director_schema()), max_output_tokens: 4096 })
        .map_err(|e| bad(DIRECTOR_CMD, format!("{e}. Fallback: director.propose (rule-based, offline) still works.")))?;
    let (proposals, dropped) = parse_director_reply(&outcome.text, &infos, &clips, &transcript_keys, max).map_err(|e| bad(DIRECTOR_CMD, e))?;
    Ok(json!({
        "dryRun": true,
        "mode": "assisted",
        "engine": "llm",
        "provider": outcome.provider_id,
        "providerName": outcome.provider_name,
        "model": outcome.model,
        "attempts": outcome.attempts.iter().map(|a| a.json()).collect::<Vec<_>>(),
        "usage": {"inputTokens": outcome.input_tokens, "outputTokens": outcome.output_tokens},
        "proposals": proposals.iter().map(|pr| proposal_json(pr, &outcome.provider_id, &outcome.model)).collect::<Vec<_>>(),
        "dropped": dropped,
        "note": "Model proposals, locally validated: evidence verbatim, numbers as spoken, quote source left empty, confidence model-estimated (capped 0.97). Nothing applies without your accept.",
    }))
}

// ------------------------------------------------------------------ vision §1/§22

fn vision_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "scenes": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "index": {"type": "integer"},
                        "description": {"type": "string"},
                        "shotType": {"type": "string"},
                        "people": {"type": "integer"},
                        "continuityFlags": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "kind": {"type": "string", "enum": ["clothingChange","environmentChange","lightingChange","appearanceChange","other"]},
                                    "detail": {"type": "string"},
                                    "severity": {"type": "string", "enum": ["low","medium","high"]}
                                },
                                "required": ["kind", "detail", "severity"]
                            }
                        }
                    },
                    "required": ["index", "description", "shotType"]
                }
            }
        },
        "required": ["scenes"]
    })
}

/// Validate a vision reply against the frames actually sent. Indices outside the
/// sent set are dropped; everything returned is labelled model-generated.
pub(crate) fn parse_vision_reply(text: &str, sent: &[(usize, f64, String)]) -> std::result::Result<(Vec<Value>, Vec<Value>), String> {
    let cleaned = text.trim().trim_start_matches("```json").trim_start_matches("```").trim_end_matches("```").trim();
    let v: Value = serde_json::from_str(cleaned).map_err(|e| format!("model reply is not valid JSON ({e}); nothing was recorded"))?;
    let raw_list = v["scenes"].as_array().ok_or("model reply has no scenes array; nothing was recorded")?;
    let mut scenes = Vec::new();
    let mut dropped = Vec::new();
    for raw in raw_list {
        let Some(index) = raw["index"].as_u64().map(|n| n as usize) else {
            dropped.push(json!({"dropped": "scene entry without an index"}));
            continue;
        };
        let Some((_, at, clip_name)) = sent.iter().find(|(i, _, _)| *i == index) else {
            dropped.push(json!({"index": index, "dropped": "index was not among the frames sent"}));
            continue;
        };
        let flags: Vec<Value> = raw["continuityFlags"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|f| f["detail"].as_str().is_some_and(|d| !d.trim().is_empty()))
                    .map(|f| {
                        json!({
                            "kind": f["kind"].as_str().unwrap_or("other"),
                            "detail": f["detail"].as_str().unwrap_or_default(),
                            "severity": f["severity"].as_str().unwrap_or("low"),
                            "source": "model-generated",
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        scenes.push(json!({
            "index": index,
            "at": (at * 1000.0).round() / 1000.0,
            "clipName": clip_name,
            "description": raw["description"].as_str().unwrap_or_default(),
            "shotType": raw["shotType"].as_str().unwrap_or_default(),
            "people": raw["people"].as_u64(),
            "continuityFlags": flags,
            "source": "model-generated",
        }));
    }
    scenes.sort_by_key(|s| s["index"].as_u64().unwrap_or(0));
    Ok((scenes, dropped))
}

fn vision_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    let max_frames = p.get("maxFrames").and_then(Value::as_u64).map(|n| (n as usize).clamp(1, 24)).unwrap_or(12);
    let (video, _audio) = crate::scene_studio::collect_clips(s);
    if video.is_empty() {
        return Err(bad(VISION_CMD, "the sequence has no enabled video clips to analyse"));
    }
    // Picture track = the video track with the most coverage.
    let mut coverage: std::collections::BTreeMap<usize, f64> = std::collections::BTreeMap::new();
    for clip in &video {
        *coverage.entry(clip.track_index).or_default() += secs(clip.end - clip.start);
    }
    let picture_track = coverage.iter().max_by(|a, b| a.1.total_cmp(b.1)).map(|(t, _)| *t).unwrap_or(0);
    let mut clips: Vec<_> = video.iter().filter(|c| c.track_index == picture_track && !c.offline).collect();
    clips.sort_by_key(|c| c.start);
    if clips.is_empty() {
        return Err(bad(VISION_CMD, "no decodable picture-track clips (offline media cannot be sent)"));
    }
    // Evenly stride so long sequences are covered within the frame bound.
    let stride = (clips.len() as f64 / max_frames as f64).ceil().max(1.0) as usize;
    let chosen: Vec<_> = clips.iter().step_by(stride).take(max_frames).collect();

    if bool_p(p, "estimateOnly").unwrap_or(false) {
        return Ok(json!({
            "estimateOnly": true,
            "sent": false,
            "frames": chosen.len(),
            "estimate": estimate("vision", 1200, chosen.len()),
            "note": "Nothing was sent. Confirm to send one 512px frame per chosen clip to the first usable vision provider. Model descriptions are labelled model-generated and never overwrite measured scene data.",
        }));
    }
    if !bool_p(p, "dryRun").unwrap_or(false) {
        return Err(bad(VISION_CMD, "preview with `estimateOnly: true` first (frame count + quota estimate), then `dryRun: true` to send"));
    }
    let mut images: Vec<ImagePart> = Vec::new();
    let mut sent: Vec<(usize, f64, String)> = Vec::new();
    for (index, clip) in chosen.iter().enumerate() {
        let mid = clip.start + Tick((clip.end.0 - clip.start.0) / 2);
        let Some((fw, fh, rgba)) = crate::scene_studio::sample_frame(s, clip, mid, 512) else {
            continue;
        };
        let Ok(png) = filmcraft_export::encode_png(rgba, fw, fh) else {
            continue;
        };
        images.push(ImagePart { mime: "image/png".into(), base64: filmcraft_project::gtemplate::base64_encode(&png) });
        sent.push((index, secs(mid), clip.name.clone()));
    }
    if images.is_empty() {
        return Err(bad(VISION_CMD, "could not decode any frame to send"));
    }
    let system = "You analyse sampled frames from an Arabic educational/documentary video for scene description and continuity. \
Describe only what is visible. Do not identify people. Flag visible clothing, environment, lighting or appearance changes between consecutive frames. \
Reply with JSON only, matching the schema."
        .to_string();
    let mut user = format!("{} frame(s) follow in order.\n", sent.len());
    for (index, at, name) in &sent {
        user.push_str(&format!("Frame {index}: at {at:.1}s, clip «{name}».\n"));
    }
    user.push_str("For each frame: index, a one-sentence description, shotType (closeUp|medium|wide|still|graphic|screen|other), people count, and continuityFlags versus the previous frame.");
    let outcome = chat("vision", &ChatRequest { system, user, images, json_schema: Some(vision_schema()), max_output_tokens: 4096 })
        .map_err(|e| bad(VISION_CMD, format!("{e}. Fallback: scene.analyze + continuity.check (measured, offline) still work.")))?;
    let (scenes, dropped) = parse_vision_reply(&outcome.text, &sent).map_err(|e| bad(VISION_CMD, e))?;
    // Measured data stays separate and untouched; the model layer is additive.
    let measured = s.execute("scene.analyze", json!({})).unwrap_or_else(|e| json!({"available": false, "reason": e.to_string()}));
    Ok(json!({
        "dryRun": true,
        "engine": "vision-model",
        "provider": outcome.provider_id,
        "providerName": outcome.provider_name,
        "model": outcome.model,
        "attempts": outcome.attempts.iter().map(|a| a.json()).collect::<Vec<_>>(),
        "usage": {"inputTokens": outcome.input_tokens, "outputTokens": outcome.output_tokens},
        "framesSent": sent.len(),
        "modelScenes": scenes,
        "dropped": dropped,
        "measuredSummary": measured.get("summary").cloned().unwrap_or(Value::Null),
        "note": "Descriptions and continuity flags are model-generated (labelled per item); measured scene data above is unchanged. Verify flags against the footage before acting.",
    }))
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: DIRECTOR_CMD,
            label: "AI Director Proposals…",
            menu: &["Sequence"],
            shortcut: None,
            params: r#"{"estimateOnly":bool? (provider chain + quota estimate, sends nothing),"dryRun":bool? (send transcript sentences to the configured LLM and return validated proposals; changes nothing),"maxProposals":1..60=24,"confirm":[proposal objects from the preview, optionally with "edits"]? (accepted only; evidence re-validated verbatim; ONE grouped undo, rolled back whole on failure)}"#,
            enabled: has_seq,
            run: director_cmd,
            journal: true,
            named: crate::commands::NamedKeys::NONE,
        },
        CommandSpec {
            id: VISION_CMD,
            label: "AI Scene Analysis…",
            menu: &["Sequence"],
            shortcut: None,
            params: r#"{"estimateOnly":bool? (frame count + quota estimate, sends nothing),"dryRun":bool? (send sampled frames to the configured vision model; read-only report),"maxFrames":1..24=12}"#,
            enabled: has_seq,
            run: vision_cmd,
            journal: false,
            named: crate::commands::NamedKeys::NONE,
        },
    ]
}

#[cfg(test)]
mod tests;
