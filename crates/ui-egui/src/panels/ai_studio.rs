//! AI Studio panel (spec §24 inspector, §25 project memory, §26 modes, §29
//! confidence, §32 production rules): one proposal inbox over the director,
//! Shorts, pacing, SFX, silence, filler and duplicate engines, plus the
//! read-only inspector and the per-project mode/threshold/preference editor.
//!
//! Everything here is an engine command (`ai.proposals.*`, `ai.inspector`,
//! `ai.preferences.*`, `ai.musicGuard.check`), so the panel, MCP and the
//! control channel share one path. Assisted is the default: accept switches
//! are never pre-ticked, deleting spoken words can never be auto-applied,
//! and music-guarded clips are flagged with their proposals excluded.
//!
//! Automation ids: `aiStudio.refresh`, `aiStudio.applyAccepted`,
//! `aiStudio.applyAuto`, `aiStudio.clearRejected`, `aiStudio.accept.<id>`,
//! `aiStudio.reject.<id>`, `aiStudio.mode`, `aiStudio.threshold.<operation>`,
//! `aiStudio.thresholdEnabled.<operation>`, `aiStudio.captionStyle`,
//! `aiStudio.sfxIntensity`, `aiStudio.silenceThresholdDb`,
//! `aiStudio.silenceMinSeconds`, `aiStudio.silenceKeepSeconds`,
//! `aiStudio.kineticPreset`, `aiStudio.director.<kind>`,
//! `aiStudio.savePreferences`, `aiStudio.resetPreferences`.

use std::collections::{BTreeMap, HashSet};

use craft::ui::buttons::Button;
use craft::ui::choice::Switch;
use craft::ui::contract::{Bind, Entry, Gap, Pad, Props as _, Scroll, Show as _, ShowContainer as _, Sizing};
use craft::ui::display::{Divider, Shade, Text};
use craft::ui::layout_components::Stack;
use craft::ui::pickers::Select;
use craft::ui::style::TypeRole;
use craft::ui::text::{NumberField, TextField};
use serde_json::{Value, json};

use crate::FilmcraftApp;

const OPERATIONS: &[(&str, &str)] = &[
    ("silenceCut", "Silence cuts"),
    ("director", "Director proposals"),
    ("shorts", "Shorts candidates"),
    ("pacingFix", "Pacing fixes"),
    ("sfx", "SFX proposals"),
    ("multiFormat", "Multi-format generation"),
    ("alternativeEdit", "Alternative edits"),
    ("duplicateSpeech", "Duplicate speech (never auto)"),
    ("fillerReview", "Filler words (never auto)"),
    ("speechDeletion", "Speech deletion (never auto)"),
];

#[derive(Clone, Debug)]
pub struct Draft {
    pub mode: String,
    pub thresholds: BTreeMap<String, Option<f64>>,
    pub caption_style: String,
    pub sfx_intensity: String,
    pub silence_threshold_db: f64,
    pub silence_min_seconds: f64,
    pub silence_keep_seconds: f64,
    pub kinetic_preset: String,
    pub director_toggles: BTreeMap<String, bool>,
}

impl Default for Draft {
    fn default() -> Self {
        Self {
            mode: "assisted".into(),
            thresholds: BTreeMap::new(),
            caption_style: String::new(),
            sfx_intensity: "standard".into(),
            silence_threshold_db: -45.0,
            silence_min_seconds: 0.7,
            silence_keep_seconds: 0.15,
            kinetic_preset: "arabic-highlight".into(),
            director_toggles: BTreeMap::new(),
        }
    }
}

/// Panel cache (session state, not saved): the last inbox/inspector results,
/// ticked accepts, the preference draft and a status line.
#[derive(Clone, Debug, Default)]
pub struct State {
    pub inbox: Option<Value>,
    pub inspector: Option<Value>,
    pub assets: Option<Value>,
    pub accepted: HashSet<String>,
    pub status: String,
    pub draft: Draft,
    pub draft_epoch: Option<u64>,
}

fn load_draft(app: &mut FilmcraftApp) {
    let epoch = app.session.document_epoch;
    if app.ui.ai_studio.draft_epoch == Some(epoch) {
        return;
    }
    let settings = app.session.project.settings.ai_studio.clone().normalized();
    let mut thresholds = BTreeMap::new();
    for (operation, _) in OPERATIONS {
        thresholds.insert((*operation).to_string(), settings.thresholds.get(operation));
    }
    let mut director_toggles = BTreeMap::new();
    for kind in filmcraft_project::DIRECTOR_TYPES {
        director_toggles.insert((*kind).to_string(), settings.preferences.director_enabled(kind));
    }
    app.ui.ai_studio.draft = Draft {
        mode: settings.mode.name().to_string(),
        thresholds,
        caption_style: settings.preferences.caption_style.clone(),
        sfx_intensity: settings.preferences.sfx_intensity.clone(),
        silence_threshold_db: settings.preferences.silence_threshold_db,
        silence_min_seconds: settings.preferences.silence_min_seconds,
        silence_keep_seconds: settings.preferences.silence_keep_seconds,
        kinetic_preset: settings.preferences.kinetic_preset.clone(),
        director_toggles,
    };
    app.ui.ai_studio.draft_epoch = Some(epoch);
    app.ui.ai_studio.inbox = None;
    app.ui.ai_studio.inspector = None;
    app.ui.ai_studio.assets = None;
    app.ui.ai_studio.accepted.clear();
}

fn refresh(app: &mut FilmcraftApp) {
    match app.session.execute("ai.proposals.list", json!({})) {
        Ok(inbox) => {
            let pending: HashSet<String> =
                inbox["proposals"].as_array().map(|a| a.iter().filter_map(|p| p["id"].as_str().map(str::to_string)).collect()).unwrap_or_default();
            app.ui.ai_studio.accepted.retain(|id| pending.contains(id));
            app.ui.ai_studio.status = format!(
                "{} pending proposal(s), {} excluded by the no-music guard.",
                inbox["count"].as_u64().unwrap_or(0),
                inbox["excludedCount"].as_u64().unwrap_or(0)
            );
            app.ui.ai_studio.inbox = Some(inbox);
        }
        Err(e) => app.ui.ai_studio.status = e.to_string(),
    }
    match app.session.execute("ai.inspector", json!({"includeProposals": false})) {
        Ok(inspector) => app.ui.ai_studio.inspector = Some(inspector),
        Err(e) => app.ui.ai_studio.status = e.to_string(),
    }
    match app.session.execute("assets.list", json!({})) {
        Ok(assets) => app.ui.ai_studio.assets = Some(assets),
        Err(e) => app.ui.ai_studio.status = e.to_string(),
    }
}

fn line(ui: &mut egui::Ui, text: String) {
    Text::new(text).show(ui);
}
fn muted(ui: &mut egui::Ui, text: String) {
    Text::new(text).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
}
fn heading(ui: &mut egui::Ui, text: &'static str) {
    Text::new(crate::i18n::t(text)).role(TypeRole::Heading).show(ui);
}

/// Shows the AI Studio inbox, inspector and project-memory editor.
pub fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui, rect: egui::Rect) {
    load_draft(app);
    let inbox = app.ui.ai_studio.inbox.clone();
    let inspector = app.ui.ai_studio.inspector.clone();
    let assets = app.ui.ai_studio.assets.clone();
    let mut child = super::padded_body(ui, rect);
    Stack::new().fill().scroll(Scroll::vertical()).show(&mut child, |ui, _| {
        Stack::new().fill_width().gap(Gap::Section).pad(Pad::None).show(ui, |ui, _| {
            heading(ui, "AI Studio");
            muted(
                ui,
                tl!("One inbox over the director, Shorts, pacing, SFX, silence, filler, duplicate, multi-format and alternative-edit engines. Assisted mode applies nothing without your accept; deleting spoken words is never auto-applied; no music ever (SFX/ambience only).")
                    .into(),
            );
            if Button::new(tl!("Refresh proposals and inspector"))
                .sizing(Sizing::FillWidth)
                .automation_key("aiStudio.refresh")
                .show(ui)
                .clicked()
            {
                refresh(app);
            }
            if !app.ui.ai_studio.status.is_empty() {
                muted(ui, app.ui.ai_studio.status.clone());
            }

            // ---- music guard warnings first
            if let Some(inbox) = &inbox {
                let violations = inbox["musicGuard"]["violations"].as_array().cloned().unwrap_or_default();
                if !violations.is_empty() {
                    heading(ui, "No-music guard");
                    for v in &violations {
                        line(
                            ui,
                            format!(
                                "⚠ «{}» on «{}» ({:.1}–{:.1}s, {}): {}",
                                v["clipName"].as_str().unwrap_or_default(),
                                v["trackName"].as_str().unwrap_or_default(),
                                v["start"].as_f64().unwrap_or(0.0),
                                v["end"].as_f64().unwrap_or(0.0),
                                v["severity"].as_str().unwrap_or_default(),
                                v["evidence"].as_str().unwrap_or_default(),
                            ),
                        );
                    }
                    muted(
                        ui,
                        tl!("Proposals touching these clips are excluded. Detection is by type, track and name heuristics — not audio classification.").into(),
                    );
                }
                for warning in inbox["warnings"].as_array().cloned().unwrap_or_default() {
                    muted(
                        ui,
                        format!("{}: {}", warning["source"].as_str().unwrap_or_default(), warning["warning"].as_str().unwrap_or_default()),
                    );
                }
            }

            // ---- proposal inbox
            heading(ui, "Proposal inbox");
            match &inbox {
                None => muted(ui, tl!("Refresh to analyse the active sequence. Nothing is analysed until you ask.").into()),
                Some(inbox) => {
                    let proposals = inbox["proposals"].as_array().cloned().unwrap_or_default();
                    if proposals.is_empty() {
                        muted(ui, tl!("No pending proposals.").into());
                    }
                    for prop in &proposals {
                        let id = prop["id"].as_str().unwrap_or_default().to_string();
                        let mut accepted = app.ui.ai_studio.accepted.contains(&id);
                        let label = format!(
                            "[{} · {}] {:.1}–{:.1}s · {}% · {} risk",
                            prop["sourceEngine"].as_str().unwrap_or_default(),
                            prop["kind"].as_str().unwrap_or_default(),
                            prop["start"].as_f64().unwrap_or(0.0),
                            prop["end"].as_f64().unwrap_or(0.0),
                            (prop["confidence"].as_f64().unwrap_or(0.0) * 100.0).round(),
                            prop["risk"].as_str().unwrap_or_default(),
                        );
                        Switch::new(Bind::bound(&mut accepted))
                            .label(label)
                            .automation_key(format!("aiStudio.accept.{id}"))
                            .show(ui);
                        if accepted {
                            app.ui.ai_studio.accepted.insert(id.clone());
                        } else {
                            app.ui.ai_studio.accepted.remove(&id);
                        }
                        muted(ui, prop["evidence"].as_str().unwrap_or_default().to_string());
                        for reason in prop["reasons"].as_array().cloned().unwrap_or_default() {
                            muted(ui, format!("• {}", reason.as_str().unwrap_or_default()));
                        }
                        muted(
                            ui,
                            format!(
                                "{}: {}",
                                if prop["auto"]["eligible"] == json!(true) { "auto-eligible" } else { "manual accept only" },
                                prop["auto"]["reason"].as_str().unwrap_or_default()
                            ),
                        );
                        if Button::new(tl!("Reject")).automation_key(format!("aiStudio.reject.{id}")).show(ui).clicked() {
                            match app.session.execute("ai.proposals.reject", json!({"ids": [id.clone()]})) {
                                Ok(_) => {
                                    app.ui.ai_studio.accepted.remove(&id);
                                    refresh(app);
                                }
                                Err(e) => app.ui.ai_studio.status = e.to_string(),
                            }
                        }
                        Divider::horizontal().show(ui);
                    }
                    let excluded = inbox["excludedByMusicGuard"].as_array().cloned().unwrap_or_default();
                    if !excluded.is_empty() {
                        muted(ui, format!("{} proposal(s) excluded by the no-music guard:", excluded.len()));
                        for prop in &excluded {
                            muted(
                                ui,
                                format!(
                                    "[{} · {}] {:.1}s — {}",
                                    prop["sourceEngine"].as_str().unwrap_or_default(),
                                    prop["kind"].as_str().unwrap_or_default(),
                                    prop["start"].as_f64().unwrap_or(0.0),
                                    prop["excludedReason"].as_str().unwrap_or_default(),
                                ),
                            );
                        }
                    }
                    if inbox["rejectedCount"].as_u64().unwrap_or(0) > 0
                        && Button::new(tl!("Clear rejected proposals"))
                            .automation_key("aiStudio.clearRejected")
                            .show(ui)
                            .clicked()
                    {
                        match app.session.execute("ai.proposals.clearRejected", json!({})) {
                            Ok(_) => refresh(app),
                            Err(e) => app.ui.ai_studio.status = e.to_string(),
                        }
                    }
                    if Button::new(tl!("Apply accepted"))
                        .sizing(Sizing::FillWidth)
                        .automation_key("aiStudio.applyAccepted")
                        .show(ui)
                        .clicked()
                    {
                        let accept: Vec<Value> = app.ui.ai_studio.accepted.iter().map(|id| json!({"id": id})).collect();
                        if accept.is_empty() {
                            app.ui.ai_studio.status = tl!("Tick Accept on the proposals to apply first.").into();
                        } else {
                            match app.session.execute("ai.proposals.apply", json!({"accept": accept})) {
                                Ok(r) => {
                                    app.ui.ai_studio.accepted.clear();
                                    let applied = r["applied"].as_u64().unwrap_or(0);
                                    refresh(app);
                                    app.ui.ai_studio.status = format!("Applied {applied} proposal(s) (one undo step).");
                                }
                                Err(e) => app.ui.ai_studio.status = e.to_string(),
                            }
                        }
                    }
                    if Button::new(tl!("Apply auto-eligible"))
                        .sizing(Sizing::FillWidth)
                        .automation_key("aiStudio.applyAuto")
                        .show(ui)
                        .clicked()
                    {
                        match app.session.execute("ai.proposals.applyAuto", json!({})) {
                            Ok(r) => {
                                let status = if r["applied"].as_u64().unwrap_or(0) > 0 {
                                    format!("Auto-applied {} proposal(s) (one undo step).", r["applied"].as_u64().unwrap_or(0))
                                } else {
                                    r["reason"].as_str().unwrap_or("Nothing was auto-eligible.").to_string()
                                };
                                refresh(app);
                                app.ui.ai_studio.status = status;
                            }
                            Err(e) => app.ui.ai_studio.status = e.to_string(),
                        }
                    }
                }
            }

            // ---- inspector
            heading(ui, "Inspector");
            match &inspector {
                None => muted(ui, tl!("Refresh to inspect the selected clip or sequence.").into()),
                Some(inspector) => {
                    let target = &inspector["target"];
                    line(
                        ui,
                        format!(
                            "{}: {} ({:.1}–{:.1}s)",
                            target["type"].as_str().unwrap_or_default(),
                            target["name"].as_str().unwrap_or_default(),
                            target["start"].as_f64().unwrap_or(0.0),
                            target["end"].as_f64().unwrap_or(0.0),
                        ),
                    );
                    let transcript = &inspector["transcript"];
                    if transcript["available"] == json!(true) {
                        line(
                            ui,
                            format!(
                                "Transcript: {} words · mean confidence {}% · {} uncertain",
                                transcript["words"].as_u64().unwrap_or(0),
                                (transcript["meanConfidence"].as_f64().unwrap_or(0.0) * 100.0).round(),
                                transcript["uncertainWords"].as_u64().unwrap_or(0),
                            ),
                        );
                    } else {
                        muted(ui, format!("Transcript: {}", transcript["reason"].as_str().unwrap_or_default()));
                    }
                    let pacing = &inspector["pacing"];
                    if pacing["available"] == json!(true) {
                        line(
                            ui,
                            format!(
                                "Pacing flags: {} ({} touching this target)",
                                pacing["flags"].as_u64().unwrap_or(0),
                                pacing["touching"].as_u64().unwrap_or(0),
                            ),
                        );
                    }
                    let audio = &inspector["audio"];
                    if audio["available"] == json!(true) {
                        let a = &audio["analysis"];
                        line(
                            ui,
                            format!(
                                "Audio: {:.1} LUFS · peak {:.1} dBTP · noise floor {:.1} dBFS",
                                a["integratedLufs"].as_f64().unwrap_or(f64::NAN),
                                a["truePeakDbtp"].as_f64().unwrap_or(f64::NAN),
                                a["noiseFloorDbfs"].as_f64().unwrap_or(f64::NAN),
                            ),
                        );
                    } else {
                        muted(ui, format!("Audio: {}", audio["reason"].as_str().unwrap_or_default()));
                    }
                    let violations = &inspector["violations"];
                    line(
                        ui,
                        format!(
                            "Rule violations: {} music-guard · {} uncertain caption word(s)",
                            violations["musicGuardCount"].as_u64().unwrap_or(0),
                            violations["uncertainCaptionWords"].as_u64().unwrap_or(0),
                        ),
                    );
                    muted(ui, tl!("Read-only aggregation of the existing engines; confidence is an uncalibrated proxy, never 100%.").into());
                }
            }

            // ---- asset manager (§20, read-only)
            heading(ui, "Media assets");
            match &assets {
                None => muted(ui, tl!("Refresh to inventory project media: usage, unused, missing, duplicates and provenance.").into()),
                Some(assets) => {
                    let summary = &assets["summary"];
                    line(
                        ui,
                        format!(
                            "{} asset(s) · {} unused · {} missing · {} offline · {} duplicate group(s) · {} music-flagged",
                            summary["total"].as_u64().unwrap_or(0),
                            summary["unused"].as_u64().unwrap_or(0),
                            summary["missing"].as_u64().unwrap_or(0),
                            summary["offline"].as_u64().unwrap_or(0),
                            summary["duplicateGroups"].as_u64().unwrap_or(0),
                            summary["musicFlagged"].as_u64().unwrap_or(0),
                        ),
                    );
                    for a in assets["assets"].as_array().map(|x| x.iter()).into_iter().flatten() {
                        let flags = format!(
                            "{}{}{}{}",
                            if a["unused"] == json!(true) { " · unused" } else { "" },
                            if a["status"] == json!("missing") || a["status"] == json!("unreadable") { " · ⚠ missing" } else { "" },
                            if a["duplicateOf"].is_number() { " · duplicate" } else { "" },
                            if a["musicGuard"] == json!(true) { " · ⚠ music guard" } else { "" },
                        );
                        if !flags.is_empty() {
                            muted(
                                ui,
                                format!(
                                    "[{}] {} — {} clip(s){} · {}",
                                    a["type"].as_str().unwrap_or_default(),
                                    a["name"].as_str().unwrap_or_default(),
                                    a["clipCount"].as_u64().unwrap_or(0),
                                    flags,
                                    a["provenance"].as_str().unwrap_or_default(),
                                ),
                            );
                        }
                    }
                    muted(
                        ui,
                        tl!("Provenance is stated, never invented: user-provided media has no recorded licence. Missing media relinks via Link Media. Full inventory: File ▸ Media Asset Manager… or the assets.list command.")
                            .into(),
                    );
                }
            }

            // ---- mode, thresholds, project memory
            heading(ui, "Mode and project memory");
            muted(
                ui,
                tl!("Stored in this project file. Last-used dialog values are learned from your explicit applies and offered as defaults.").into(),
            );
            let modes = vec![
                Entry::new("assisted".to_string(), tl!("Assisted (explicit accept only)").to_string()),
                Entry::new("auto".to_string(), tl!("Auto (thresholds below)").to_string()),
            ];
            Select::new(tl!("Mode"), Bind::bound(&mut app.ui.ai_studio.draft.mode), &modes)
                .sizing(Sizing::FillWidth)
                .automation_key("aiStudio.mode")
                .show(ui);
            for (operation, label) in OPERATIONS {
                let hard_floor = matches!(*operation, "duplicateSpeech" | "fillerReview" | "speechDeletion");
                let mut enabled = app.ui.ai_studio.draft.thresholds.get(*operation).copied().flatten().is_some();
                Switch::new(Bind::bound(&mut enabled))
                    .label(tlf!("Auto-accept {label}", label = label))
                    .enabled(!hard_floor)
                    .automation_key(format!("aiStudio.thresholdEnabled.{operation}"))
                    .show(ui);
                if hard_floor {
                    muted(ui, tl!("Hard floor: deleting spoken words always needs your explicit accept, whatever is stored here.").into());
                    continue;
                }
                let current = app.ui.ai_studio.draft.thresholds.get(*operation).copied().flatten();
                if enabled && current.is_none() {
                    app.ui.ai_studio.draft.thresholds.insert((*operation).to_string(), Some(0.9));
                }
                if !enabled && current.is_some() {
                    app.ui.ai_studio.draft.thresholds.insert((*operation).to_string(), None);
                }
                if enabled {
                    let mut value = Some(app.ui.ai_studio.draft.thresholds.get(*operation).copied().flatten().unwrap_or(0.9));
                    NumberField::new(tlf!("{label} threshold (0–0.97)", label = label), Bind::bound(&mut value))
                        .range(0.0..=0.97)
                        .fixed_decimals(2)
                        .automation_key(format!("aiStudio.threshold.{operation}"))
                        .show(ui);
                    if let Some(v) = value {
                        app.ui.ai_studio.draft.thresholds.insert((*operation).to_string(), Some(v.clamp(0.0, 0.97)));
                    }
                }
            }
            TextField::new(tl!("Caption style"), Bind::bound(&mut app.ui.ai_studio.draft.caption_style))
                .placeholder(tl!("Empty = project default"))
                .sizing(Sizing::FillWidth)
                .automation_key("aiStudio.captionStyle")
                .show(ui);
            let intensities = vec![
                Entry::new("subtle".to_string(), tl!("Subtle").to_string()),
                Entry::new("standard".to_string(), tl!("Standard").to_string()),
                Entry::new("intense".to_string(), tl!("Intense").to_string()),
            ];
            Select::new(tl!("SFX intensity"), Bind::bound(&mut app.ui.ai_studio.draft.sfx_intensity), &intensities)
                .sizing(Sizing::FillWidth)
                .automation_key("aiStudio.sfxIntensity")
                .show(ui);
            let mut threshold_db = Some(app.ui.ai_studio.draft.silence_threshold_db);
            NumberField::new(tl!("Silence below (dB)"), Bind::bound(&mut threshold_db))
                .range(-90.0..=-5.0)
                .fixed_decimals(0)
                .automation_key("aiStudio.silenceThresholdDb")
                .show(ui);
            app.ui.ai_studio.draft.silence_threshold_db = threshold_db.unwrap_or(-45.0);
            let mut min_seconds = Some(app.ui.ai_studio.draft.silence_min_seconds);
            NumberField::new(tl!("Minimum silence (s)"), Bind::bound(&mut min_seconds))
                .range(0.05..=60.0)
                .fixed_decimals(2)
                .automation_key("aiStudio.silenceMinSeconds")
                .show(ui);
            app.ui.ai_studio.draft.silence_min_seconds = min_seconds.unwrap_or(0.7);
            let mut keep_seconds = Some(app.ui.ai_studio.draft.silence_keep_seconds);
            NumberField::new(tl!("Keep around speech (s)"), Bind::bound(&mut keep_seconds))
                .range(0.0..=10.0)
                .fixed_decimals(2)
                .automation_key("aiStudio.silenceKeepSeconds")
                .show(ui);
            app.ui.ai_studio.draft.silence_keep_seconds = keep_seconds.unwrap_or(0.15);
            let presets = vec![
                Entry::new("arabic-highlight".to_string(), tl!("Arabic Highlight").to_string()),
                Entry::new("arabic-reveal".to_string(), tl!("Arabic Reveal").to_string()),
                Entry::new("arabic-pop".to_string(), tl!("Arabic Pop").to_string()),
                Entry::new("shorts-highlight".to_string(), tl!("Shorts Highlight (9:16 safe zone)").to_string()),
                Entry::new("custom".to_string(), tl!("Custom").to_string()),
            ];
            Select::new(tl!("Kinetic caption preset"), Bind::bound(&mut app.ui.ai_studio.draft.kinetic_preset), &presets)
                .sizing(Sizing::FillWidth)
                .automation_key("aiStudio.kineticPreset")
                .show(ui);
            heading(ui, "Director proposal types");
            for kind in filmcraft_project::DIRECTOR_TYPES {
                let mut enabled = app.ui.ai_studio.draft.director_toggles.get(*kind).copied().unwrap_or(true);
                Switch::new(Bind::bound(&mut enabled))
                    .label((*kind).to_string())
                    .automation_key(format!("aiStudio.director.{kind}"))
                    .show(ui);
                app.ui.ai_studio.draft.director_toggles.insert((*kind).to_string(), enabled);
            }
            if Button::new(tl!("Save mode and preferences"))
                .sizing(Sizing::FillWidth)
                .automation_key("aiStudio.savePreferences")
                .show(ui)
                .clicked()
            {
                let draft = app.ui.ai_studio.draft.clone();
                let thresholds: Value = draft
                    .thresholds
                    .iter()
                    .map(|(k, v)| (k.clone(), v.map_or(Value::Null, |x| json!(x))))
                    .collect::<serde_json::Map<String, Value>>()
                    .into();
                let toggles: Value = draft
                    .director_toggles
                    .iter()
                    .map(|(k, v)| (k.clone(), json!(v)))
                    .collect::<serde_json::Map<String, Value>>()
                    .into();
                let params = json!({
                    "mode": draft.mode,
                    "thresholds": thresholds,
                    "preferences": {
                        "captionStyle": draft.caption_style,
                        "sfxIntensity": draft.sfx_intensity,
                        "silenceThresholdDb": draft.silence_threshold_db,
                        "silenceMinSeconds": draft.silence_min_seconds,
                        "silenceKeepSeconds": draft.silence_keep_seconds,
                        "kineticPreset": draft.kinetic_preset,
                        "directorToggles": toggles,
                    },
                });
                match app.session.execute("ai.preferences.set", params) {
                    Ok(_) => {
                        refresh(app);
                        app.ui.ai_studio.status = tl!("Mode and preferences saved in the project.").into();
                    }
                    Err(e) => app.ui.ai_studio.status = e.to_string(),
                }
            }
            if Button::new(tl!("Reset mode and preferences"))
                .sizing(Sizing::FillWidth)
                .automation_key("aiStudio.resetPreferences")
                .show(ui)
                .clicked()
            {
                match app.session.execute("ai.preferences.reset", json!({})) {
                    Ok(_) => {
                        app.ui.ai_studio.draft_epoch = None;
                        load_draft(app);
                        refresh(app);
                        app.ui.ai_studio.status = tl!("Reset to Assisted defaults.").into();
                    }
                    Err(e) => app.ui.ai_studio.status = e.to_string(),
                }
            }
        });
    });
}
