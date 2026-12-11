//! Hosted forms for menu commands.

use craft::ui::contract::{Bind, Props as _, Show as _};
use craft::ui::display::{Divider, Shade, Text};
use craft::ui::patterns::form_dialogs::{DialogFields, FieldValue, HostedParamDialog, Param, ParamDialog, ParamKind, ParamResult};
use craft::ui::runtime::env::UnitKind;
use craft::ui::value_drag::SliderScale;
use filmcraft_project::{FindOp, find::COLUMNS};
use serde_json::{Value, json};

use super::command_forms::{self, Accepted, FormOwner};
use crate::{FilmcraftApp, dock::PanelKind};

/// Dialog title, automation prefix and OK button text of a command's dialog.
pub(crate) fn meta(command: &str) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match command {
        "edit.find" => (tl!("Find"), "find", tl!("Find")),
        "file.newSearchBin" => (tl!("Create Search Bin"), "searchBin", tl!("OK")),
        "project.settings" => (tl!("Project Settings"), "projectSettings", tl!("OK")),
        "file.mediaProperties" => (tl!("Properties"), "properties", tl!("Close")),
        "clip.editOffline" => (tl!("Edit Offline File"), "editOffline", tl!("OK")),
        "clip.sourceSettings" => (tl!("Source Settings"), "sourceSettings", tl!("OK")),
        "clip.updateMetadata" => (tl!("Update Metadata"), "updateMetadata", tl!("OK")),
        "clip.automateToSequence" => (tl!("Automate To Sequence"), "automate", tl!("OK")),
        "clip.sceneEditDetection" => (tl!("Scene Edit Detection"), "sceneDetect", tl!("Analyze")),
        "clip.removeSilence" => (tl!("Remove Silence"), "removeSilence", tl!("Remove Silence")),
        "clip.smartReframe" => (tl!("Smart Reframe"), "smartReframe", tl!("Smart Reframe")),
        "clip.cameraDrift" => (tl!("Camera Drift"), "cameraDrift", tl!("Apply Drift")),
        "clip.punchIn" => (tl!("Punch-In on Emphasis"), "punchIn", tl!("Apply Accepted")),
        "clip.parallax" => (tl!("Parallax Layers"), "parallax", tl!("Apply Parallax")),
        "graphics.trackLink" => (tl!("Link Callout to Track"), "trackLink", tl!("Link Callout")),
        "sequence.normalizeMixTrack" => (tl!("Normalize Mix Track"), "normalizeMix", tl!("OK")),
        "sequence.simplify" => (tl!("Simplify Sequence"), "simplify", tl!("Simplify")),
        "sequence.transcribe" => (tl!("Transcribe Sequence"), "transcribe", tl!("Transcribe")),
        "transcript.removeFillers" => (tl!("Remove Filler Words"), "removeFillers", tl!("Remove Fillers")),
        "transcript.findDuplicates" => (tl!("Find Repeated Speech"), "findDuplicates", tl!("Remove Accepted")),
        "captions.kinetic" => (tl!("Kinetic Captions"), "kineticCaptions", tl!("Apply Kinetic Style")),
        "graphics.infographic" => (tl!("Infographic"), "infographic", tl!("Add Infographic")),
        "graphics.map" => (tl!("Map"), "map", tl!("Add Map")),
        "director.propose" => (tl!("Director Proposals"), "director", tl!("Apply Accepted")),
        "shorts.propose" => (tl!("Shorts Generator"), "shorts", tl!("Generate Accepted")),
        "pacing.analyze" => (tl!("Pacing & Retention"), "pacing", tl!("Apply Accepted Fixes")),
        "audio.voiceChain" => (tl!("Voice Chain (Audio Intelligence)"), "voiceChain", tl!("Apply Voice Chain")),
        "audio.duckUnderNarration" => (tl!("Duck Under Narration"), "duck", tl!("Apply Ducking")),
        "audio.matchConsistency" => (tl!("Match Loudness Consistency"), "matchLoudness", tl!("Apply Matching")),
        "sfx.propose" => (tl!("SFX Intelligence"), "sfx", tl!("Apply Accepted")),
        "formats.propose" => (tl!("Multi-Format Repurposing"), "formats", tl!("Generate Accepted")),
        "variants.propose" => (tl!("Alternative Edits"), "variants", tl!("Generate Accepted")),
        "assets.list" => (tl!("Media Asset Manager"), "assets", tl!("Search")),
        "export.preflight" => (tl!("Pre-export check"), "preflight", tl!("Run pre-export check")),
        "scene.analyze" => (tl!("Scene Analysis Report"), "sceneAnalysis", tl!("Run Scene Analysis")),
        "thumbnail.propose" => (tl!("Thumbnail Generator"), "thumbnail", tl!("Export Accepted Thumbnails")),
        "continuity.check" => (tl!("Continuity Check"), "continuity", tl!("Apply Accepted Fixes")),
        "file.saveAsTemplate" => (tl!("Save as Template"), "saveTemplate", tl!("Save")),
        "markers.addFlashCue" => (tl!("Flash Cue Marker"), "flashCue", tl!("OK")),
        "help.systemCompatibilityReport" => (tl!("System Compatibility Report"), "systemReport", tl!("Close")),
        "file.newColorMatte" => (tl!("New Color Matte"), "colorMatte", tl!("OK")),
        "project.matteColor" => (tl!("Color Matte Color"), "matteColor", tl!("OK")),
        _ => return None,
    })
}

fn dialog_command(id: &str) -> Option<&'static str> {
    Some(match id {
        "file.projectSettings.general" | "file.projectSettings.scratchDisks" | "project.ingestSettings" => "project.settings",
        "edit.find" => "edit.find",
        "file.newSearchBin" => "file.newSearchBin",
        "file.mediaProperties" => "file.mediaProperties",
        "clip.editOffline" => "clip.editOffline",
        "clip.sourceSettings" => "clip.sourceSettings",
        "clip.updateMetadata" => "clip.updateMetadata",
        "clip.automateToSequence" => "clip.automateToSequence",
        "clip.sceneEditDetection" => "clip.sceneEditDetection",
        "clip.removeSilence" => "clip.removeSilence",
        "clip.smartReframe" => "clip.smartReframe",
        "clip.cameraDrift" => "clip.cameraDrift",
        "clip.punchIn" => "clip.punchIn",
        "clip.parallax" => "clip.parallax",
        "graphics.trackLink" => "graphics.trackLink",
        "sequence.normalizeMixTrack" => "sequence.normalizeMixTrack",
        "sequence.simplify" => "sequence.simplify",
        "sequence.transcribe" => "sequence.transcribe",
        "transcript.removeFillers" => "transcript.removeFillers",
        "transcript.findDuplicates" => "transcript.findDuplicates",
        "captions.kinetic" => "captions.kinetic",
        "graphics.infographic" => "graphics.infographic",
        "graphics.map" => "graphics.map",
        "director.propose" => "director.propose",
        "shorts.propose" => "shorts.propose",
        "pacing.analyze" => "pacing.analyze",
        "audio.voiceChain" => "audio.voiceChain",
        "audio.duckUnderNarration" => "audio.duckUnderNarration",
        "audio.matchConsistency" => "audio.matchConsistency",
        "sfx.propose" => "sfx.propose",
        "formats.propose" => "formats.propose",
        "variants.propose" => "variants.propose",
        "assets.list" => "assets.list",
        "export.preflight" => "export.preflight",
        "scene.analyze" => "scene.analyze",
        "thumbnail.propose" => "thumbnail.propose",
        "continuity.check" => "continuity.check",
        "file.saveAsTemplate" => "file.saveAsTemplate",
        "markers.addFlashCue" => "markers.addFlashCue",
        "file.newColorMatte" => "file.newColorMatte",
        "project.matteColor" => "project.matteColor",
        _ => return None,
    })
}

/// Open a menu dialog for an invocation without parameters.
pub fn route(app: &mut FilmcraftApp, ctx: &egui::Context, id: &str, params: &Value, dialogs: bool) -> Option<Result<Value, String>> {
    let bin = if id == "file.newColorMatte" { super::project::bin_only(params) } else { None };
    if !dialogs || !(params.as_object().is_none_or(|m| m.is_empty()) || bin.is_some()) {
        return None;
    }
    let cmd = dialog_command(id)?;
    if let Err(e) = super::menu_commands::enabled(app, id) {
        app.ui.status = e.clone();
        return Some(Err(e));
    }
    match cmd {
        "project.settings" => return Some(super::project_settings::open(app, ctx, id)),
        // Camera raw footage has settings to change (the form below); other footage only says why it has none.
        "clip.sourceSettings" if !app.session.execute(cmd, json!({})).is_ok_and(|info| info["raw"] == true) => {
            super::info_dialogs::open_source_settings(app, ctx);
            return Some(Ok(json!({"dialog": "sourceSettings"})));
        }
        "file.mediaProperties" => {
            return Some(app.session.execute(cmd, json!({})).map_err(|e| e.to_string()).map(|v| {
                super::info_dialogs::open_properties(app, ctx, &v);
                json!({"dialog": "properties"})
            }));
        }
        _ => {}
    }
    let (values, info) = match defaults(app, cmd, bin) {
        Ok(v) => v,
        Err(e) => return Some(Err(e)),
    };
    let (title, key, ok) = meta(cmd)?;
    let mut fields = DialogFields::new();
    if let Some(map) = values.as_object() {
        for (k, v) in map {
            if k == "rows" || k == "bin" || k == "item" || k == "items" {
                continue;
            }
            if k == "color" || k == "accent" {
                let c = v.as_str().and_then(filmcraft_color::parse_hex).unwrap_or([0.0, 0.0, 0.0, 1.0]);
                fields.set(k, FieldValue::Color([c[0], c[1], c[2]]));
            } else if let Ok(value) = serde_json::from_value::<FieldValue>(v.clone()) {
                fields.set(k, value);
            }
        }
    }
    if cmd == "edit.find" {
        for n in 0..2 {
            for k in ["column", "operator", "text"] {
                fields.set(format!("row.{n}.{k}"), values["rows"][n][k].as_str().unwrap_or_default());
            }
        }
        fields.set("match", if values["matchAll"] == false { "any" } else { "all" });
        fields.remove("matchAll");
    }
    let build_info = info.clone();
    let form = HostedParamDialog::command(ctx, key, fields, move |fields| {
        let rows = params_for(cmd, &build_info, fields);
        let dialog =
            ParamDialog::command(key, title, rows).ok_label(ok.into()).values(Bind::bound(fields)).shaped(command_forms::width(command_forms::MENU_DIALOG));
        if cmd == "edit.find" { dialog.cancel_label(tl!("Done").into()) } else { dialog }
    });
    Some(command_forms::open(app, ctx, form, Box::new(MenuForm { command: cmd, carried: values })))
}

fn defaults(app: &mut FilmcraftApp, cmd: &str, bin: Option<Option<u64>>) -> Result<(Value, Value), String> {
    let shown_bin = bin.unwrap_or_else(|| super::project::shown_bin(app));
    let s = &mut app.session;
    Ok(match cmd {
        "edit.find" => {
            let timeline = app.ui.focused == PanelKind::Timeline && s.active_sequence().is_some();
            let mut rows = match &s.state.find {
                Some(f) if f.scope == "project" => {
                    f.query.rows.iter().map(|r| json!({"column": r.column, "operator": r.op.name(), "text": r.text})).collect::<Vec<_>>()
                }
                _ => vec![],
            };
            while rows.len() < 2 {
                rows.push(json!({"column": "Name", "operator": "contains", "text": ""}));
            }
            (
                json!({"scope": if timeline { "timeline" } else { "project" }, "rows": rows, "matchAll": true, "caseSensitive": false, "in": "all"}),
                custom_columns(s),
            )
        }
        "file.newSearchBin" => (json!({"name": "", "column": "All", "operator": "contains", "text": app.ui.project_panel.main.search}), custom_columns(s)),
        "clip.editOffline" => {
            let mut p = json!({});
            if let Some(it) = s.state.project_selection.first().copied().and_then(|i| s.project.item(i)) {
                p["item"] = json!(it.id.0);
                p["mediaName"] = json!(it.name);
                for (k, key) in filmcraft_engine::project_tools::OFFLINE_FIELDS {
                    p[k] = json!(it.metadata.get(key).cloned().unwrap_or_default());
                }
            }
            (p, Value::Null)
        }
        "clip.sourceSettings" => {
            let info = s.execute("clip.sourceSettings", json!({})).map_err(|e| e.to_string())?;
            (source_settings_params(&info), info)
        }
        "clip.updateMetadata" => (json!({}), json!({"count": s.state.project_selection.len().max(s.state.selection.len())})),
        "clip.automateToSequence" => (
            json!({"ordering":"sort", "placement":"sequentially", "method":"insert", "overlapFrames":30, "stillFrames":150, "videoTransition":true, "audioTransition":true, "ignoreAudio":false, "ignoreVideo":false}),
            json!({"sequence":s.state.active_sequence.and_then(|q| s.project.item(q)).map(|i| i.name.clone()).unwrap_or_default()}),
        ),
        "clip.sceneEditDetection" => (json!({"applyCuts":true,"createSubclips":false,"generateMarkers":false,"sensitivity":50.0}), Value::Null),
        "clip.removeSilence" => {
            // Last-used values from project memory (§25) are the defaults.
            let prefs = &s.project.settings.ai_studio.preferences;
            (
                json!({"thresholdMode":"fixed","thresholdDb":prefs.silence_threshold_db,"minSilenceSeconds":prefs.silence_min_seconds,"keepSeconds":prefs.silence_keep_seconds,"removeLeading":true,"removeTrailing":true,"ripple":true,"preview":true}),
                Value::Null,
            )
        }
        "clip.smartReframe" => (json!({"aspect":"9:16","subject":"auto","trackId":0,"motion":"calm","downloadModel":true,"preview":true}), Value::Null),
        "clip.cameraDrift" => (json!({"preset":"auto","zoomPercent":8.0,"panPercent":60.0,"preview":true}), Value::Null),
        "clip.punchIn" => {
            // Proposals are computed up front so each gets its own Accept checkbox
            // (never pre-checked: accept/reject per proposal, spec §26).
            let info = s.execute("clip.punchIn", json!({"dryRun": true})).unwrap_or_else(|_| json!({"proposals": []}));
            let mut values = json!({"preview": true, "zoomPercent": 12.0, "anchor": "center"});
            for i in 0..info["proposals"].as_array().map_or(0, |c| c.len().min(20)) {
                values[format!("accept.{i}")] = json!(false);
            }
            (values, info)
        }
        "clip.parallax" => (json!({"direction":"panRight","strength":50.0,"zoomPercent":4.0,"preview":true}), Value::Null),
        "graphics.trackLink" => (
            // Example label only, marked in the dialog note: replace with the real text.
            json!({"label":"اكتب التسمية هنا","offsetX":160.0,"offsetY":-120.0,"smoothing":50.0,"preview":true}),
            Value::Null,
        ),
        "captions.kinetic" => {
            // Coverage is computed up front so the dialog can say honestly how many
            // blocks will actually animate before anything is applied (§26 preview).
            let info = s.execute("captions.kinetic", json!({"dryRun": true})).unwrap_or_else(|_| json!({}));
            let mode = info["currentMode"].as_str().unwrap_or("highlight");
            let mode = if mode == "off" { "highlight" } else { mode };
            (
                json!({"preset":s.project.settings.ai_studio.preferences.kinetic_preset,"mode":mode,"accent":"#ffd166","size":54.0,"safeZone":"none","pill":true,"flagUncertain":true,"preview":true}),
                info,
            )
        }
        "graphics.infographic" => {
            // Example data only, marked as such in the dialog note: the graphic shows
            // exactly the numbers entered here, nothing is invented.
            let mut values = json!({
                "kind": "counter", "title": "", "label": "", "source": "",
                "rtl": true, "digits": "arabic", "seconds": 6.0, "animateSeconds": 1.6,
                "from": 0.0, "to": 100.0, "prefix": "", "suffix": "", "decimals": 0,
                "percent": 75.0, "orientation": "auto", "preview": true,
            });
            for (i, (label, value)) in [("مثال أ", 90.0), ("مثال ب", 65.0), ("مثال ج", 40.0), ("", 0.0), ("", 0.0), ("", 0.0)].iter().enumerate()
            {
                values[format!("barLabel.{i}")] = json!(label);
                values[format!("barValue.{i}")] = json!(value);
            }
            for (i, (year, label)) in
                [("السنة", "اكتب الحدث هنا"), ("السنة", "اكتب الحدث هنا"), ("السنة", "اكتب الحدث هنا"), ("", ""), ("", "")].iter().enumerate()
            {
                values[format!("tlYear.{i}")] = json!(year);
                values[format!("tlLabel.{i}")] = json!(label);
            }
            (values, Value::Null)
        }
        "graphics.map" => (
            // Example framing only (Egypt highlighted, Cairo→Alexandria route):
            // places resolve through the Natural Earth gazetteer, replace freely.
            json!({
                "region": "egypt", "title": "مصر", "highlight": "EGY",
                "pin1": "Cairo", "pin2": "Alexandria",
                "routeFrom": "Cairo", "routeTo": "Alexandria",
                "style": "dark", "zoomTo": "highlight", "labels": true,
                "rtl": true, "modernBordersNote": true,
                "seconds": 8.0, "animateSeconds": 2.2, "preview": true,
            }),
            Value::Null,
        ),
        "director.propose" => {
            // Proposals are computed up front so each gets its own Accept checkbox
            // (never pre-checked: assisted mode, spec §26).
            let types = s.project.settings.ai_studio.preferences.enabled_director_types();
            let info = s.execute("director.propose", json!({"dryRun": true, "types": types})).unwrap_or_else(|_| json!({"proposals": []}));
            let mut values = json!({"preview": true});
            for i in 0..info["proposals"].as_array().map_or(0, |c| c.len().min(20)) {
                values[format!("accept.{i}")] = json!(false);
            }
            (values, info)
        }
        "shorts.propose" => {
            // Candidates are computed up front so each gets its own Accept checkbox
            // (never pre-checked: assisted mode, spec §26).
            let info = s.execute("shorts.propose", json!({"dryRun": true, "targetSeconds": 45})).unwrap_or_else(|_| json!({"candidates": []}));
            let mut values = json!({"preview": true, "cleanup": false});
            for i in 0..info["candidates"].as_array().map_or(0, |c| c.len().min(20)) {
                values[format!("accept.{i}")] = json!(false);
            }
            (values, info)
        }
        "pacing.analyze" => {
            let info = s.execute("pacing.analyze", json!({"dryRun": true})).unwrap_or_else(|_| json!({"flags": []}));
            let mut values = json!({"preview": true});
            for i in 0..info["flags"].as_array().map_or(0, |c| c.len().min(20)) {
                values[format!("accept.{i}")] = json!(false);
            }
            (values, info)
        }
        "audio.voiceChain" => {
            // Measured proposal computed up front so the dialog shows the analysis and
            // every setting with its reason before anything is applied (spec §10/§26).
            let info = s.execute("audio.voiceChain", json!({"dryRun": true})).unwrap_or_else(|_| json!({"clips": []}));
            (json!({"preset": "narration", "targetLufs": -14.0, "preview": true}), info)
        }
        "audio.duckUnderNarration" => {
            // Preview first (spec §26): the dry run measures narration activity
            // and reports the keyframes it would write, changing nothing.
            let info = s.execute("audio.duckUnderNarration", json!({"dryRun": true})).unwrap_or_else(|_| json!({"clips": []}));
            (json!({"amountDb": -12.0, "fadeSeconds": 0.6, "sensitivity": 6.0, "against": "dialogue", "preview": true}), info)
        }
        "audio.matchConsistency" => {
            let info = s.execute("audio.matchConsistency", json!({"dryRun": true})).unwrap_or_else(|_| json!({"clips": []}));
            (json!({"targetLufs": -14.0, "ceilingDbtp": -1.0, "preview": true}), info)
        }
        "sfx.propose" => {
            // Proposals are computed up front so each gets its own Accept checkbox
            // (never pre-checked: assisted mode, spec §26). Accept keys encode
            // kind@start-ms so intensity/toggle changes at submit still match the
            // ticked sound at that moment.
            let intensity = s.project.settings.ai_studio.preferences.sfx_intensity.clone();
            let info = s.execute("sfx.propose", json!({"dryRun": true, "intensity": intensity})).unwrap_or_else(|_| json!({"proposals": []}));
            let mut values = json!({"preview": true, "intensity": intensity, "beds": true, "transitions": true, "emphasis": true, "echo": true});
            for p in info["proposals"].as_array().map(|a| a.iter().take(20)).into_iter().flatten() {
                let key = format!("accept.{}@{}", p["kind"].as_str().unwrap_or_default(), (p["start"].as_f64().unwrap_or(0.0) * 1000.0).round() as i64);
                values[key] = json!(false);
            }
            (values, info)
        }
        "formats.propose" => {
            // Formats are an explicit output-size choice (not an AI accept), so
            // 9:16 starts ticked as the common case; untick freely. Preview
            // still gates generation (spec §26).
            let info = s.execute("formats.propose", json!({"dryRun": true})).unwrap_or_else(|_| json!({"formats": []}));
            let mut values = json!({"preview": true});
            for f in info["formats"].as_array().map(|a| a.iter()).into_iter().flatten() {
                let id = f["format"].as_str().unwrap_or_default();
                values[format!("accept.{id}")] = json!(id == "9:16");
            }
            (values, info)
        }
        "variants.propose" => {
            // Variants computed up front; Accept never pre-checked (§26).
            let info = s.execute("variants.propose", json!({"dryRun": true})).unwrap_or_else(|_| json!({"variants": []}));
            let mut values = json!({"preview": true});
            for v in info["variants"].as_array().map(|a| a.iter()).into_iter().flatten() {
                values[format!("accept.{}", v["id"].as_str().unwrap_or_default())] = json!(false);
            }
            (values, info)
        }
        "assets.list" => {
            let info = s.execute("assets.list", json!({})).unwrap_or_else(|_| json!({"assets": [], "summary": {}}));
            (json!({"query": "", "unusedOnly": false}), info)
        }
        "export.preflight" => {
            // The report is computed up front so critical errors and warnings are
            // visible before anything is queued (§32); nothing is exported here.
            let info = s
                .execute("export.preflight", json!({"preset": "YouTube 1080p Full HD"}))
                .unwrap_or_else(|e| json!({"ok": false, "critical": [{"message": e.to_string()}], "warnings": []}));
            (json!({"preset": "YouTube 1080p Full HD", "measureLoudness": false}), info)
        }
        "scene.analyze" => {
            // Report computed up front; the dialog is read-only analysis.
            let info =
                s.execute("scene.analyze", json!({"markdown": true})).unwrap_or_else(|e| json!({"scenes": [], "summary": {}, "warnings": [e.to_string()]}));
            (json!({"sampleFrames": true, "measureAudio": true}), info)
        }
        "thumbnail.propose" => {
            // Candidates computed up front; Accept never pre-checked (§26).
            // Headline defaults to the opening spoken words verbatim.
            let info = s.execute("thumbnail.propose", json!({"dryRun": true})).unwrap_or_else(|_| json!({"candidates": [], "headline": ""}));
            let mut values = json!({"preview": true, "headline": info["headline"], "layout": "faceRightTextLeft", "shorts": false, "path": ""});
            for i in 0..info["candidates"].as_array().map_or(0, |c| c.len().min(12)) {
                values[format!("accept.{i}")] = json!(false);
            }
            (values, info)
        }
        "continuity.check" => {
            let info = s.execute("continuity.check", json!({"dryRun": true})).unwrap_or_else(|_| json!({"flags": []}));
            let mut values = json!({"preview": true});
            for i in 0..info["flags"].as_array().map_or(0, |c| c.len().min(20)) {
                values[format!("accept.{i}")] = json!(false);
            }
            (values, info)
        }
        "sequence.normalizeMixTrack" => (json!({"db":0.0}), Value::Null),
        "transcript.removeFillers" => (json!({"preview":true,"includeReview":false}), Value::Null),
        "transcript.findDuplicates" => {
            // Candidates are computed up front so each gets its own Accept checkbox
            // (never pre-checked: spec §4 accept/reject per candidate).
            let info = s.execute("transcript.findDuplicates", json!({"dryRun": true})).unwrap_or_else(|_| json!({"candidates": []}));
            let mut values = json!({"preview": true, "force": false});
            for i in 0..info["candidates"].as_array().map_or(0, |c| c.len().min(20)) {
                values[format!("accept.{i}")] = json!(false);
                values[format!("keepFirst.{i}")] = json!(false);
            }
            (values, info)
        }
        "sequence.simplify" => (
            json!({"name":s.state.active_sequence.and_then(|q| s.project.item(q)).map(|i| tlf!("{name} (Simplified)", name=i.name)).unwrap_or_default(),"removeDisabled":true,"removeEmptyTracks":true,"closeGaps":false,"moveClipsDown":false,"removeVideoEffects":false,"removeAudioEffects":false,"removeText":false,"keep":"both"}),
            Value::Null,
        ),
        "sequence.transcribe" => (
            json!({"language":"auto","track":"mix","diarize":true}),
            json!({"tracks":s.active_sequence().map(|q| (1..=q.audio_tracks.len()).map(|i| format!("A{i}")).collect::<Vec<_>>()).unwrap_or_default()}),
        ),
        "file.saveAsTemplate" => (json!({"name":s.project.name}), Value::Null),
        "markers.addFlashCue" => (json!({"name":"","comment":""}), Value::Null),
        "file.newColorMatte" => {
            let st = s.active_sequence().map(|q| q.settings.clone()).unwrap_or_default();
            (json!({"color":"#000000","name":"Color Matte","width":st.width,"height":st.height,"seconds":5.0,"bin":shown_bin}), Value::Null)
        }
        "project.matteColor" => {
            let matte = match s.state.project_selection.as_slice() {
                [id] => s.project.item(*id).and_then(|it| match &it.kind {
                    filmcraft_engine::project::ItemKind::Media(m) => match &m.media {
                        filmcraft_engine::project::MediaRef::Generator(filmcraft_media::Generator::ColorMatte { color }) => Some((it.id, *color)),
                        _ => None,
                    },
                    _ => None,
                }),
                _ => None,
            };
            let (id, color) = matte.ok_or("select one Color Matte")?;
            (json!({"item":id.0,"color":filmcraft_color::to_hex(color)}), Value::Null)
        }
        _ => (json!({}), Value::Null),
    })
}

/// The Source Settings form's values for camera raw footage (`clip.sourceSettings`'s description `info`): the item's
/// settings, a custom white balance starting from the file's as-shot one. The form edits the first selected clip only:
/// it shows that clip's values, and applying them to other selected clips would overwrite their own settings.
fn source_settings_params(info: &Value) -> Value {
    let st = &info["settings"];
    let pick = |k: &str, fallback: f64| st[k].as_f64().or_else(|| info["asShot"][k].as_f64()).unwrap_or(fallback);
    let text = |k: &str, fallback: &str| st[k].as_str().unwrap_or(fallback).to_owned();
    json!({
        "items": [info["item"]],
        "whiteBalance": text("whiteBalance", "asShot"),
        "temperature": pick("temperature", 6500.0),
        "tint": pick("tint", 0.0),
        "exposure": st["exposure"].as_f64().unwrap_or(0.0),
        "highlights": text("highlights", "clip"),
        "demosaic": text("demosaic", "high"),
        "output": text("output", "sceneLinearRec709"),
    })
}

/// The Source Settings rows of camera raw footage: white balance (As Shot or a custom temperature and tint), exposure,
/// demosaic quality, notes on highlights and the output colour space, and Reset to As Shot.
fn source_settings_rows(info: &Value) -> Vec<Param> {
    let range = |k: &str, lo: f64, hi: f64| (info["ranges"][k][0].as_f64().unwrap_or(lo), info["ranges"][k][1].as_f64().unwrap_or(hi));
    let (t_lo, t_hi) = range("temperature", 2000.0, 15000.0);
    let (n_lo, n_hi) = range("tint", -150.0, 150.0);
    let (e_lo, e_hi) = range("exposure", -8.0, 8.0);
    let as_shot = info["asShot"]["temperature"].as_f64().zip(info["asShot"]["tint"].as_f64());
    let mut rows = vec![
        Param::read_only_text("pixelFormat", "", info["pixelFormat"].as_str().unwrap_or_default().to_owned()).full_width(),
        Param::section(tl!("White Balance")),
        choice("whiteBalance", tl!("White balance"), &[("asShot", tl!("As Shot")), ("custom", tl!("Custom"))], true),
        Param::number("temperature", tl!("Temperature (K)"), 6500.0, 50.0, 0).bounds(Some(t_lo), Some(t_hi)).visible_when("whiteBalance", "custom"),
        Param::number("tint", tl!("Tint"), 0.0, 1.0, 0).bounds(Some(n_lo), Some(n_hi)).visible_when("whiteBalance", "custom"),
    ];
    if let Some((t, n)) = as_shot {
        rows.push(
            Param::read_only_text("asShotNote", "", tlf!("As shot: {temperature} K, tint {tint}", temperature = t.round(), tint = n.round()))
                .full_width()
                .visible_when("whiteBalance", "asShot"),
        );
    }
    rows.extend([
        Param::section(tl!("Tone")),
        Param::number("exposure", tl!("Exposure (stops)"), 0.0, 0.05, 2).bounds(Some(e_lo), Some(e_hi)),
        Param::read_only_text("highlightsNote", "", tl!("Highlights: clipped (highlight recovery is not available yet)")).full_width(),
        Param::section(tl!("Decode Quality")),
        choice("demosaic", tl!("Demosaic"), &[("high", tl!("High (gradient-corrected)")), ("fast", tl!("Fast (bilinear)"))], true),
        Param::read_only_text("outputNote", "", tl!("Output color space: scene-linear Rec. 709")).full_width(),
        Param::custom("reset", "", move |ui, fields, _| {
            let out = craft::ui::buttons::Button::new(tl!("Reset to As Shot")).automation_key("sourceSettings.reset").show(ui);
            if out.clicks > 0 {
                fields.set("whiteBalance", "asShot");
                fields.set("exposure", 0.0);
                fields.set("demosaic", "high");
                fields.set("highlights", "clip");
                fields.set("output", "sceneLinearRec709");
                if let Some((t, n)) = as_shot {
                    fields.set("temperature", t);
                    fields.set("tint", n);
                }
            }
            out.response
        })
        .full_width(),
    ]);
    rows
}

/// The project's custom metadata columns, which Find and Create Search Bin search beside the built-in ones (#2535).
fn custom_columns(s: &filmcraft_engine::Session) -> Value {
    let custom: Vec<String> = filmcraft_engine::project_panel::all_columns(&s.project)
        .into_iter()
        .filter(|c| !filmcraft_engine::project_panel::BUILTIN_COLUMNS.contains(&c.as_str()))
        .collect();
    json!({ "columns": custom })
}

fn text(key: impl Into<String>, label: &str) -> Param {
    Param::new(key, label.to_owned(), ParamKind::text(""))
}
fn check(key: &str, label: &str) -> Param {
    Param::new(key, label.to_owned(), ParamKind::bool(false))
}
fn choice(key: impl Into<String>, label: &str, options: &[(&str, &str)], radio: bool) -> Param {
    let options = options.iter().map(|(k, label)| ((*k).to_owned(), (*label).to_owned().into())).collect();
    if radio {
        // Production's captioned radio groups stand in a row after their caption.
        Param::new(key, label.to_owned(), ParamKind::radio(options, None)).options_after_caption()
    } else {
        Param::new(key, label.to_owned(), ParamKind::choice(options, None))
    }
}
fn integer(key: &str, label: &str, min: i64, max: i64, unit: UnitKind) -> Param {
    Param::new(key, label.to_owned(), ParamKind::int(Some(min), Some(max), min)).unit(unit)
}

fn params_for(cmd: &str, info: &Value, fields: &DialogFields) -> Vec<Param> {
    let custom = info["columns"].as_array().into_iter().flatten().filter_map(Value::as_str);
    let columns: Vec<(&str, &str)> = COLUMNS.iter().copied().chain(custom).map(|c| (c, c)).collect();
    let operators: Vec<(&str, &str)> = FindOp::ALL.iter().map(|o| (o.name(), o.label())).collect();
    match cmd {
        "edit.find" => {
            let mut rows = vec![
                choice("scope", tl!("Find in"), &[("project", tl!("Project")), ("timeline", tl!("Timeline"))], true),
                Param::custom("scopeDivider", "", |ui, _, _| Divider::horizontal().show(ui)).full_width(),
            ];
            for n in 0..2 {
                rows.push(choice(format!("row.{n}.column"), "", &columns, false).visible_when("scope", "project"));
                rows.push(choice(format!("row.{n}.operator"), "", &operators, false).visible_when("scope", "project").beside_previous());
                // Production's criterion field has no caption; "Find" stays its accessible name. The first is also the
                // timeline's text, which production captioned "Find:".
                let row = text(format!("row.{n}.text"), tl!("Find"));
                let row = if n == 0 { row.hide_caption_when("scope", "project") } else { row.hide_caption().visible_when("scope", "project") };
                rows.push(row.beside_previous());
            }
            rows.push(choice("match", tl!("Match"), &[("all", tl!("All")), ("any", tl!("Any"))], true).visible_when("scope", "project"));
            rows.push(check("caseSensitive", tl!("Case Sensitive")).visible_when("scope", "project").beside_previous());
            rows.push(
                choice("in", tl!("Search"), &[("all", tl!("Clip Names and Markers")), ("clips", tl!("Clip Names")), ("markers", tl!("Markers"))], true)
                    .visible_when("scope", "timeline"),
            );
            rows
        }
        "file.newSearchBin" => vec![
            text("name", tl!("Name")),
            choice("column", tl!("Search"), &columns, false),
            // Production's operator stood on its own line under the column, uncaptioned, at the form's start (an
            // uncaptioned row's place, UncaptionedRows::Start); "Operator" stays its accessible name.
            choice("operator", tl!("Operator"), &operators, false).hide_caption(),
            text("text", tl!("Find")),
        ],
        "clip.editOffline" => [
            ("mediaName", tl!("Media Name")),
            ("tapeName", tl!("Tape Name")),
            ("description", tl!("Description")),
            ("scene", tl!("Scene")),
            ("shot", tl!("Shot/Take")),
            ("logNote", tl!("Log Note")),
        ]
        .iter()
        .map(|(k, l)| text(*k, l))
        .collect(),
        "clip.updateMetadata" => vec![
            Param::content_line("note", tlf!("Write the metadata of the selected clip(s) ({n}) to XMP files next to their media?", n = info["count"])),
            Param::custom("detail", "", |ui, _, _| {
                Text::new(tl!("Existing XMP files written by other applications are left unchanged.")).shade(Shade::Muted).show(ui)
            })
            .full_width(),
        ],
        "clip.automateToSequence" => vec![
            Param::content_line("sequence", tlf!("To {name}", name = info["sequence"].as_str().unwrap_or_default())),
            choice("ordering", tl!("Ordering"), &[("sort", tl!("Sort Order")), ("selection", tl!("Selection Order"))], true),
            choice("placement", tl!("Placement"), &[("sequentially", tl!("Sequentially")), ("unnumberedMarkers", tl!("At Unnumbered Markers"))], true),
            choice("method", tl!("Method"), &[("insert", tl!("Insert Edit")), ("overwrite", tl!("Overwrite Edit"))], true),
            integer("overlapFrames", tl!("Clip Overlap"), 0, 600, UnitKind::Frames),
            integer("stillFrames", tl!("Frames per Still"), 1, 100_000, UnitKind::Frames),
            Param::section(tl!("Transitions")),
            check("audioTransition", tl!("Apply Default Audio Transition")),
            check("videoTransition", tl!("Apply Default Video Transition")),
            Param::section(tl!("Ignore Options")),
            check("ignoreAudio", tl!("Ignore Audio")),
            check("ignoreVideo", tl!("Ignore Video")),
        ],
        "clip.sceneEditDetection" => vec![
            check("applyCuts", tl!("Apply a cut at each detected cut point")),
            check("createSubclips", tl!("Create a bin of subclips from each detected cut point")),
            check("generateMarkers", tl!("Create a clip marker at each detected cut point")),
            Param::new("sensitivity", tl!("Sensitivity"), ParamKind::range(0.0, 100.0, 50.0, SliderScale::Linear)),
        ],
        "clip.removeSilence" => vec![
            choice("thresholdMode", tl!("Threshold"), &[("fixed", tl!("Fixed")), ("adaptive", tl!("Adaptive"))], true),
            Param::number("thresholdDb", tl!("Silence below"), -45.0, 1.0, 0)
                .bounds(Some(-90.0), Some(-5.0))
                .unit(UnitKind::Decibels)
                .visible_when("thresholdMode", "fixed"),
            Param::number("minSilenceSeconds", tl!("Minimum silence"), 0.7, 0.1, 2).bounds(Some(0.05), Some(60.0)).unit(UnitKind::Seconds),
            Param::number("keepSeconds", tl!("Keep around speech"), 0.15, 0.05, 2).bounds(Some(0.0), Some(10.0)).unit(UnitKind::Seconds),
            check("removeLeading", tl!("Remove silence at the start")),
            check("removeTrailing", tl!("Remove silence at the end")),
            check("ripple", tl!("Close the gaps (ripple)")),
            check("preview", tl!("Preview only (don't cut yet)")),
            Param::custom("silenceNote", "", |ui, _, _| {
                Text::new(tl!("Measures the clips' source audio. Quiet music or ambience counts as silence; preview first on music."))
                    .shade(Shade::Muted)
                    .show(ui)
            })
            .full_width(),
        ],
        "clip.smartReframe" => vec![
            choice(
                "aspect",
                tl!("Target aspect"),
                &[("9:16", tl!("Vertical 9:16")), ("1:1", tl!("Square 1:1")), ("4:5", tl!("Vertical 4:5")), ("16:9", tl!("Horizontal 16:9"))],
                true,
            ),
            choice(
                "subject",
                tl!("Follow"),
                &[("auto", tl!("Main subject (auto, per shot)")), ("group", tl!("Everyone (group framing)")), ("track", tl!("One face track (id from Preview)"))],
                true,
            ),
            Param::new("trackId", tl!("Face track id"), ParamKind::int(Some(0), Some(100_000), 0)).visible_when("subject", "track"),
            choice(
                "motion",
                tl!("Camera motion"),
                &[("calm", tl!("Calm")), ("default", tl!("Default")), ("responsive", tl!("Responsive"))],
                true,
            ),
            check("downloadModel", tl!("Download the face model if needed (YuNet, 232 KB, MIT licence)")),
            check("preview", tl!("Preview only (don't reframe yet)")),
            Param::custom("reframeNote", "", |ui, _, _| {
                Text::new(tl!(
                    "Faces are detected and tracked locally on this machine; footage never leaves it and nobody is identified. Preview lists the face tracks with their screen-time — pick one by id above if Auto chooses wrong. Applying writes editable Motion keyframes (one undo step)."
                ))
                .shade(Shade::Muted)
                .show(ui)
            })
            .full_width(),
        ],
        "clip.cameraDrift" => vec![
            choice(
                "preset",
                tl!("Camera move"),
                &[
                    ("auto", tl!("Auto (vary per clip)")),
                    ("zoomIn", tl!("Slow zoom in")),
                    ("zoomOut", tl!("Slow zoom out")),
                    ("panLeft", tl!("Slow pan left")),
                    ("panRight", tl!("Slow pan right")),
                    ("panUp", tl!("Slow pan up")),
                    ("panDown", tl!("Slow pan down")),
                ],
                true,
            ),
            Param::number("zoomPercent", tl!("Zoom amount"), 8.0, 1.0, 0).bounds(Some(0.0), Some(50.0)).unit(UnitKind::Percent),
            Param::number("panPercent", tl!("Pan travel"), 60.0, 5.0, 0).bounds(Some(0.0), Some(100.0)).unit(UnitKind::Percent),
            check("preview", tl!("Preview only (don't apply yet)")),
            Param::custom("driftNote", "", |ui, _, _| {
                Text::new(tl!(
                    "A slow eased Ken Burns move across each selected clip, written as ordinary Motion keyframes (one undo step). The picture always covers the frame: a clip that does not fill the frame is raised to the fill scale, and Preview says so."
                ))
                .shade(Shade::Muted)
                .show(ui)
            })
            .full_width(),
        ],
        "clip.punchIn" => {
            let mut rows = vec![
                Param::number("zoomPercent", tl!("Punch zoom"), 12.0, 1.0, 0).bounds(Some(1.0), Some(25.0)).unit(UnitKind::Percent),
                choice("anchor", tl!("Keep"), &[("center", tl!("Frame centre")), ("upperThird", tl!("Face in upper third"))], true),
                check("preview", tl!("Preview only (don't apply yet)")),
                Param::custom("punchNote", "", |ui, _, _| {
                    Text::new(tl!(
                        "Brief emphasis zooms at numbers, questions, negations and marked moments from the transcript. Uncertain words are never emphasized, frequency is capped, and the scale always returns to baseline. Tick Accept only for proposals you reviewed."
                    ))
                    .shade(Shade::Muted)
                    .show(ui)
                })
                .full_width(),
            ];
            let props = info["proposals"].as_array().cloned().unwrap_or_default();
            if props.is_empty() {
                rows.push(Param::content_line("none", tl!("No emphasis proposals found (transcribe first).")));
            }
            for (i, p) in props.iter().take(20).enumerate() {
                let pct = (p["confidence"].as_f64().unwrap_or(0.0) * 100.0).round();
                rows.push(check(
                    &format!("accept.{i}"),
                    &format!(
                        "Accept #{}: \u{201c}{}\u{201d} at {:.1}s ({pct}%)",
                        i + 1,
                        p["word"].as_str().unwrap_or_default(),
                        p["time"].as_f64().unwrap_or(0.0)
                    ),
                ));
            }
            rows
        }
        "clip.parallax" => vec![
            choice(
                "direction",
                tl!("Camera move"),
                &[
                    ("panRight", tl!("Pan right (يمين)")),
                    ("panLeft", tl!("Pan left (شمال)")),
                    ("panUp", tl!("Pan up (لفوق)")),
                    ("panDown", tl!("Pan down (لتحت)")),
                ],
                true,
            ),
            Param::number("strength", tl!("Parallax strength"), 50.0, 5.0, 0).bounds(Some(0.0), Some(100.0)).unit(UnitKind::Percent),
            Param::number("zoomPercent", tl!("Slow zoom"), 4.0, 1.0, 0).bounds(Some(0.0), Some(25.0)).unit(UnitKind::Percent),
            check("preview", tl!("Preview only (don't apply yet)")),
            Param::custom("parallaxNote", "", |ui, _, _| {
                Text::new(tl!(
                    "Select 2 to 4 overlapping layers stacked back to front (background on the lowest track, foreground cutout on top). Each layer moves at its own depth rate — foreground most — as ordinary Motion keyframes (one undo step). Opaque layers are scaled so edges never show; transparent cutouts keep their scale. Single-image depth parallax is not included: this needs real layered images."
                ))
                .shade(Shade::Muted)
                .show(ui)
            })
            .full_width(),
        ],
        "graphics.trackLink" => vec![
            text("label", tl!("Callout label (التسمية)")),
            Param::number("offsetX", tl!("Label offset X"), 160.0, 10.0, 0).bounds(Some(-2000.0), Some(2000.0)),
            Param::number("offsetY", tl!("Label offset Y"), -120.0, 10.0, 0).bounds(Some(-2000.0), Some(2000.0)),
            Param::number("smoothing", tl!("Path smoothing"), 50.0, 5.0, 0).bounds(Some(0.0), Some(100.0)).unit(UnitKind::Percent),
            check("preview", tl!("Preview only (don't apply yet)")),
            Param::custom("trackLinkNote", "", |ui, _, _| {
                Text::new(tl!(
                    "Select the clip whose mask you tracked (masks.track). A pin, leader line and label are created following the mask, or select a graphic clip too and it moves instead, keeping your layout. The pre-filled label is an example — replace it. Lost-track gaps are flagged in Preview. Smart Reframe face tracks cannot be linked yet: mask the face and track the mask."
                ))
                .shade(Shade::Muted)
                .show(ui)
            })
            .full_width(),
        ],
        "captions.kinetic" => {
            let coverage = format!(
                "{} of {} caption block(s) carry word timings ({} words, {} uncertain). Blocks without timings stay static; regenerate captions from the transcript to time them.",
                info["timedBlocks"].as_u64().unwrap_or(0),
                info["captions"].as_u64().unwrap_or(0),
                info["words"].as_u64().unwrap_or(0),
                info["uncertainWords"].as_u64().unwrap_or(0),
            );
            vec![
                choice(
                    "preset",
                    tl!("Preset"),
                    &[
                        ("custom", tl!("Custom (below)")),
                        ("arabic-highlight", tl!("Arabic Highlight")),
                        ("arabic-reveal", tl!("Arabic Reveal")),
                        ("arabic-pop", tl!("Arabic Pop")),
                        ("shorts-highlight", tl!("Shorts Highlight (9:16 safe zone)")),
                    ],
                    true,
                ),
                choice(
                    "mode",
                    tl!("Word treatment"),
                    &[
                        ("highlight", tl!("Highlight spoken word")),
                        ("reveal", tl!("Reveal as spoken")),
                        ("pop", tl!("Pop spoken word")),
                        ("off", tl!("Off (static captions)")),
                    ],
                    true,
                )
                .visible_when("preset", "custom"),
                Param::new("accent", tl!("Accent colour"), ParamKind::color(None)),
                Param::number("size", tl!("Font size"), 54.0, 1.0, 0).bounds(Some(12.0), Some(160.0)),
                choice(
                    "safeZone",
                    tl!("Safe zone"),
                    &[("none", tl!("None")), ("shorts", tl!("Shorts / Reels / TikTok (9:16)"))],
                    true,
                )
                .visible_when("preset", "custom"),
                check("pill", tl!("Background pill behind the spoken word")),
                check("flagUncertain", tl!("Underline uncertain words for review")),
                check("preview", tl!("Preview only (don't apply yet)")),
                Param::custom("kineticNote", "", move |ui, _, _| {
                    Text::new(format!(
                        "{coverage} The whole line is shaped once and the spoken word is restyled over its shaped glyphs, so Arabic joining never breaks. Uncertain words are flagged, never corrected."
                    ))
                    .shade(Shade::Muted)
                    .show(ui)
                })
                .full_width(),
            ]
        }
        "graphics.infographic" => {
            let mut rows = vec![
                choice(
                    "kind",
                    tl!("Type"),
                    &[
                        ("counter", tl!("Counter (عدّاد)")),
                        ("bars", tl!("Bar chart (أعمدة)")),
                        ("timeline", tl!("Timeline (خط زمني)")),
                        ("ring", tl!("Percentage ring (نسبة)")),
                    ],
                    true,
                ),
                text("title", tl!("Title (العنوان)")),
                text("label", tl!("Label (التسمية)")),
                Param::number("from", tl!("Count from"), 0.0, 1.0, 2).visible_when("kind", "counter"),
                Param::number("to", tl!("Count to"), 100.0, 1.0, 2).visible_when("kind", "counter"),
                text("prefix", tl!("Prefix (before the number)")).visible_when("kind", "counter"),
                Param::number("percent", tl!("Percent"), 75.0, 1.0, 2).visible_when("kind", "ring"),
                choice(
                    "orientation",
                    tl!("Orientation"),
                    &[("auto", tl!("Auto (by frame shape)")), ("horizontal", tl!("Horizontal")), ("vertical", tl!("Vertical"))],
                    true,
                )
                .visible_when("kind", "timeline"),
            ];
            for i in 0..6 {
                rows.push(Param::new(format!("barLabel.{i}"), format!("{} {}", tl!("Bar label"), i + 1), ParamKind::text("")).visible_when("kind", "bars"));
                rows.push(
                    Param::number(format!("barValue.{i}"), format!("{} {}", tl!("Bar value"), i + 1), 0.0, 1.0, 2)
                        .visible_when("kind", "bars")
                        .beside_previous(),
                );
            }
            for i in 0..5 {
                rows.push(Param::new(format!("tlYear.{i}"), format!("{} {}", tl!("Year"), i + 1), ParamKind::text("")).visible_when("kind", "timeline"));
                rows.push(
                    Param::new(format!("tlLabel.{i}"), format!("{} {}", tl!("Milestone"), i + 1), ParamKind::text("")).visible_when("kind", "timeline").beside_previous(),
                );
            }
            rows.extend([
                text("suffix", tl!("Suffix (unit after the number, e.g. مشترك)")),
                Param::new("decimals", tl!("Decimals"), ParamKind::int(Some(0), Some(4), 0)),
                choice("digits", tl!("Digits"), &[("arabic", tl!("Arabic-Indic (١٢٣)")), ("western", tl!("Western (123)"))], true),
                check("rtl", tl!("Right-to-left layout (Arabic)")),
                Param::number("seconds", tl!("Clip duration"), 6.0, 0.5, 1).bounds(Some(2.0), Some(60.0)).unit(UnitKind::Seconds),
                Param::number("animateSeconds", tl!("Animation duration"), 1.6, 0.1, 1).bounds(Some(0.2), Some(10.0)).unit(UnitKind::Seconds),
                text("source", tl!("Source line (المصدر, optional)")),
                check("preview", tl!("Preview only (don't add yet)")),
                Param::custom("infographicNote", "", |ui, _, _| {
                    Text::new(tl!(
                        "The graphic shows exactly the numbers and labels you enter — the pre-filled values are examples, replace them with your data. Empty bar/milestone rows are skipped. The result is ordinary editable layers (one undo step)."
                    ))
                    .shade(Shade::Muted)
                    .show(ui)
                })
                .full_width(),
            ]);
            rows
        }
        "graphics.map" => vec![
            choice(
                "region",
                tl!("Region"),
                &[
                    ("egypt", tl!("Egypt (مصر)")),
                    ("arab", tl!("Arab world (الوطن العربي)")),
                    ("middleEast", tl!("Middle East (الشرق الأوسط)")),
                    ("world", tl!("World (العالم)")),
                ],
                true,
            ),
            text("title", tl!("Title (العنوان)")),
            text("highlight", tl!("Highlight country (code or name, e.g. EGY / مصر)")),
            text("pin1", tl!("Pin 1 (gazetteer place, e.g. Cairo / القاهرة)")),
            text("pin2", tl!("Pin 2 (optional)")),
            text("routeFrom", tl!("Route from (optional)")),
            text("routeTo", tl!("Route to (optional)")),
            choice(
                "style",
                tl!("Style"),
                &[("dark", tl!("Dark (داكن)")), ("parchment", tl!("Parchment (ورقي)")), ("minimal", tl!("Minimal (بسيط)"))],
                true,
            ),
            choice(
                "zoomTo",
                tl!("Camera zoom to"),
                &[
                    ("highlight", tl!("Highlighted country")),
                    ("route", tl!("Route")),
                    ("pins", tl!("Pins")),
                    ("none", tl!("No zoom")),
                ],
                true,
            ),
            check("labels", tl!("Arabic country labels")),
            check("rtl", tl!("Right-to-left labels (Arabic)")),
            check("modernBordersNote", tl!("Show modern-borders note on the map")),
            Param::number("seconds", tl!("Clip duration"), 8.0, 0.5, 1).bounds(Some(3.0), Some(60.0)).unit(UnitKind::Seconds),
            Param::number("animateSeconds", tl!("Animation duration"), 2.2, 0.1, 1).bounds(Some(0.4), Some(12.0)).unit(UnitKind::Seconds),
            check("preview", tl!("Preview only (don't add yet)")),
            Param::custom("mapNote", "", |ui, _, _| {
                Text::new(tl!(
                    "Offline Natural Earth data (public domain) — modern boundaries, not a historical map. Pins and routes use the built-in gazetteer of Arab capitals/major cities; the route is a schematic connector, not a road or flight path. The result is ordinary editable layers (one undo step)."
                ))
                .shade(Shade::Muted)
                .show(ui)
            })
            .full_width(),
        ],
        "sequence.normalizeMixTrack" => {
            vec![Param::number("db", tl!("Normalize Mix Track to"), 0.0, 1.0, 1).bounds(Some(-96.0), Some(24.0)).unit(UnitKind::Decibels)]
        }
        "transcript.removeFillers" => vec![
            check("preview", tl!("Preview only (don't cut yet)")),
            check("includeReview", tl!("Also remove review words (discourse markers like يعني / آه)")),
            Param::custom("fillerNote", "", |ui, _, _| {
                Text::new(tl!(
                    "Hesitation sounds are removed automatically. Words that can carry meaning (يعني, بص, آه = yes) and uncertain words are review-only and stay unless you tick the box above."
                ))
                .shade(Shade::Muted)
                .show(ui)
            })
            .full_width(),
        ],
        "transcript.findDuplicates" => {
            let mut rows = vec![
                check("preview", tl!("Preview only (don't cut yet)")),
                Param::custom("dupNote", "", |ui, _, _| {
                    Text::new(tl!(
                        "Every candidate is verified against the audio, the text and the context, and nothing is removed on text similarity alone. Tick Accept only for repeats you reviewed; the later, complete occurrence is kept unless you tick Keep first."
                    ))
                    .shade(Shade::Muted)
                    .show(ui)
                })
                .full_width(),
            ];
            let cands = info["candidates"].as_array().cloned().unwrap_or_default();
            if cands.is_empty() {
                rows.push(Param::content_line("none", tl!("No repeated speech found.")));
            }
            for (i, c) in cands.iter().take(20).enumerate() {
                let pct = (c["confidence"].as_f64().unwrap_or(0.0) * 100.0).round();
                let flags = format!(
                    "{}{}",
                    if c["possiblyIntentional"] == true { ", possibly intentional" } else { "" },
                    if c["verification"]["audio"]["verified"] == true { "" } else { ", audio not verified" }
                );
                rows.push(check(
                    &format!("accept.{i}"),
                    &format!("Accept #{}: \u{201c}{}\u{201d} ({pct}%{flags})", i + 1, c["first"]["text"].as_str().unwrap_or_default()),
                ));
                rows.push(check(&format!("keepFirst.{i}"), &format!("Keep first occurrence of #{} instead", i + 1)));
            }
            rows.push(check("force", tl!("Remove accepted even if audio could not be verified (I reviewed them)")));
            rows
        }
        "director.propose" => {
            let mut rows = vec![
                check("preview", tl!("Preview only (don't apply yet)")),
                Param::custom("directorNote", "", |ui, _, _| {
                    Text::new(tl!(
                        "Rule-based director (v1): deterministic rules over the transcript propose infographics for spoken numbers, maps for place names, punch-ins, lower thirds, chapter titles, quote cards and B-roll markers — each with its exact evidence quote and confidence. Nothing auto-applies; tick Accept only for proposals you reviewed. An LLM director is a future external-cost decision, not included here."
                    ))
                    .shade(Shade::Muted)
                    .show(ui)
                })
                .full_width(),
            ];
            let props = info["proposals"].as_array().cloned().unwrap_or_default();
            if props.is_empty() {
                rows.push(Param::content_line("none", tl!("No director proposals found (transcribe first).")));
            }
            for (i, p) in props.iter().take(20).enumerate() {
                let pct = (p["confidence"].as_f64().unwrap_or(0.0) * 100.0).round();
                rows.push(check(
                    &format!("accept.{i}"),
                    &format!(
                        "Accept #{} [{}] at {:.1}s ({pct}%): \u{201c}{}\u{201d}",
                        i + 1,
                        p["kind"].as_str().unwrap_or_default(),
                        p["start"].as_f64().unwrap_or(0.0),
                        p["evidence"].as_str().unwrap_or_default()
                    ),
                ));
            }
            rows
        }
        "shorts.propose" => {
            let mut rows = vec![
                check("preview", tl!("Preview only (don't generate yet)")),
                Param::custom("shortsNote", "", |ui, _, _| {
                    Text::new(tl!(
                        "Rule-based Shorts generator (v1): complete-thought segments scored by hook, completeness, ending and retention, each with its verbatim hook quote and confidence. Accepted candidates become new independent 1080x1920 sequences (kinetic captions, Arabic Shorts title, Smart Reframe with centre-crop fallback); the source sequence is never modified and no music is added. An LLM scorer is a future external-cost decision, not included here."
                    ))
                    .shade(Shade::Muted)
                    .show(ui)
                })
                .full_width(),
            ];
            let cands = info["candidates"].as_array().cloned().unwrap_or_default();
            if cands.is_empty() {
                rows.push(Param::content_line("none", tl!("No Shorts candidates found (transcribe first, or the video is too short).")));
            }
            for (i, c) in cands.iter().take(20).enumerate() {
                let pct = (c["confidence"].as_f64().unwrap_or(0.0) * 100.0).round();
                rows.push(check(
                    &format!("accept.{i}"),
                    &format!(
                        "Accept #{} at {:.1}s, {:.0}s ({pct}%): \u{201c}{}\u{201d}",
                        i + 1,
                        c["start"].as_f64().unwrap_or(0.0),
                        c["durationSeconds"].as_f64().unwrap_or(0.0),
                        c["hook"].as_str().unwrap_or_default()
                    ),
                ));
            }
            rows.push(check("cleanup", tl!("Also clean accepted Shorts (auto fillers + long pauses; review words kept)")));
            rows
        }
        "pacing.analyze" => {
            let scores = &info["summary"]["scores"];
            let summary = format!(
                "Pacing {:.0}/100 · Hook {:.0}/100 · Visual variety {:.0}/100 · {:.2} words/s · {} cuts/min · longest pause {:.1}s (heuristic scores over measured signals, not retention predictions)",
                scores["pacing"].as_f64().unwrap_or(0.0),
                scores["hook"].as_f64().unwrap_or(0.0),
                scores["visualVariety"].as_f64().unwrap_or(0.0),
                info["summary"]["avgWordsPerSecond"].as_f64().unwrap_or(0.0),
                info["summary"]["cutsPerMinute"].as_f64().unwrap_or(0.0),
                info["summary"]["longestPauseSeconds"].as_f64().unwrap_or(0.0),
            );
            let mut rows = vec![
                check("preview", tl!("Preview only (don't apply yet)")),
                Param::custom("pacingSummary", "", move |ui, _, _| Text::new(summary.clone()).shade(Shade::Muted).show(ui)).full_width(),
                Param::custom("pacingNote", "", |ui, _, _| {
                    Text::new(tl!(
                        "Rule-based pacing analyzer (v1): measured word timings and clip spans only — no LLM, no retention prediction. Each flag cites its evidence and a suggested fix with its scope; nothing auto-applies. Tick Accept only for fixes you reviewed."
                    ))
                    .shade(Shade::Muted)
                    .show(ui)
                })
                .full_width(),
            ];
            let flags = info["flags"].as_array().cloned().unwrap_or_default();
            if flags.is_empty() {
                rows.push(Param::content_line("none", tl!("No pacing risks found (transcribe first).")));
            }
            for (i, f) in flags.iter().take(20).enumerate() {
                let pct = (f["confidence"].as_f64().unwrap_or(0.0) * 100.0).round();
                rows.push(check(
                    &format!("accept.{i}"),
                    &format!(
                        "Accept #{} [{} · {}] at {:.1}s ({pct}%): {} → {}",
                        i + 1,
                        f["kind"].as_str().unwrap_or_default(),
                        f["severity"].as_str().unwrap_or_default(),
                        f["start"].as_f64().unwrap_or(0.0),
                        f["evidence"].as_str().unwrap_or_default(),
                        f["suggestedFix"]["description"].as_str().unwrap_or_default()
                    ),
                ));
            }
            rows
        }
        "scene.analyze" => {
            let summary = format!(
                "{} scene(s) on {} · {:.1}s · {} flagged · {} speech words",
                info["summary"]["scenes"].as_u64().unwrap_or(0),
                info["pictureTrack"].as_str().unwrap_or("—"),
                info["summary"]["durationSeconds"].as_f64().unwrap_or(0.0),
                info["summary"]["flaggedScenes"].as_u64().unwrap_or(0),
                info["summary"]["speechWords"].as_u64().unwrap_or(0),
            );
            let mut rows = vec![
                Param::custom("sceneSummary", "", move |ui, _, _| Text::new(summary.clone()).shade(Shade::Muted).show(ui)).full_width(),
                Param::custom("sceneNote", "", |ui, _, _| {
                    Text::new(tl!(
                        "Rule-based scene analysis (v1): measured clip spans, word timings, one sampled frame per scene and source-audio loudness. No LLM/vision model — emotion and story meaning are not measured. Face boxes are anonymous."
                    ))
                    .shade(Shade::Muted)
                    .show(ui)
                })
                .full_width(),
            ];
            let scenes = info["scenes"].as_array().cloned().unwrap_or_default();
            if scenes.is_empty() {
                rows.push(Param::content_line("none", tl!("No scenes found (add enabled video clips first).")));
            }
            for sc in scenes.iter().take(20) {
                let flags = sc["flags"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default();
                let line = format!(
                    "#{} {:.1}–{:.1}s [{}] {} — {} words{}",
                    sc["index"].as_u64().unwrap_or(0) + 1,
                    sc["start"].as_f64().unwrap_or(0.0),
                    sc["end"].as_f64().unwrap_or(0.0),
                    sc["shotType"].as_str().unwrap_or_default(),
                    sc["name"].as_str().unwrap_or_default(),
                    sc["speechWords"].as_u64().unwrap_or(0),
                    if flags.is_empty() { String::new() } else { format!(" ⚠ {flags}") },
                );
                rows.push(
                    Param::custom(format!("scene.{}", sc["index"].as_u64().unwrap_or(0)), "", move |ui, _, _| Text::new(line.clone()).show(ui)).full_width(),
                );
            }
            rows
        }
        "thumbnail.propose" => {
            let mut rows = vec![
                check("preview", tl!("Preview only (don't export yet)")),
                text("headline", tl!("Headline (defaults to your opening words)")),
                choice(
                    "layout",
                    tl!("Layout"),
                    &[
                        ("faceRightTextLeft", tl!("Face right, text left (RTL)")),
                        ("faceLeftTextRight", tl!("Face left, text right")),
                        ("centre", tl!("Centre / bottom band")),
                    ],
                    true,
                ),
                check("shorts", tl!("Shorts size 1080×1920 (else 1280×720)")),
                text("path", tl!("Export PNG path (empty = preview data only)")),
                Param::custom("thumbNote", "", |ui, _, _| {
                    Text::new(tl!(
                        "Real frames from your footage, scored on measured sharpness/brightness/contrast and anonymous face boxes. No invented claims, no AI-generated imagery. Tick Accept only for candidates you reviewed."
                    ))
                    .shade(Shade::Muted)
                    .show(ui)
                })
                .full_width(),
            ];
            let cands = info["candidates"].as_array().cloned().unwrap_or_default();
            if cands.is_empty() {
                rows.push(Param::content_line("none", tl!("No thumbnail candidates found.")));
            }
            for (i, c) in cands.iter().take(12).enumerate() {
                rows.push(check(
                    &format!("accept.{i}"),
                    &format!(
                        "Accept #{} at {:.1}s (score {:.2}, {}%): {} · faces {}",
                        i + 1,
                        c["at"].as_f64().unwrap_or(0.0),
                        c["score"].as_f64().unwrap_or(0.0),
                        (c["confidence"].as_f64().unwrap_or(0.0) * 100.0).round(),
                        c["clipName"].as_str().unwrap_or_default(),
                        c["faces"].as_u64().map_or("unmeasured".into(), |n| n.to_string()),
                    ),
                ));
            }
            rows
        }
        "continuity.check" => {
            let mut rows = vec![
                check("preview", tl!("Preview only (don't apply yet)")),
                Param::custom("continuityNote", "", |ui, _, _| {
                    Text::new(tl!(
                        "Rule-based continuity (v1): measured loudness/brightness jumps, caption style, scale, bed gaps, missing media, black gaps and the no-music guard. Appearance/clothing/environment need a vision model and are not claimed. Tick Accept only for fixes you reviewed."
                    ))
                    .shade(Shade::Muted)
                    .show(ui)
                })
                .full_width(),
            ];
            let flags = info["flags"].as_array().cloned().unwrap_or_default();
            if flags.is_empty() {
                rows.push(Param::content_line("none", tl!("No continuity problems found.")));
            }
            for (i, f) in flags.iter().take(20).enumerate() {
                rows.push(check(
                    &format!("accept.{i}"),
                    &format!(
                        "Accept #{} [{} · {}] at {:.1}s ({}%): {} → {}",
                        i + 1,
                        f["kind"].as_str().unwrap_or_default(),
                        f["severity"].as_str().unwrap_or_default(),
                        f["start"].as_f64().unwrap_or(0.0),
                        (f["confidence"].as_f64().unwrap_or(0.0) * 100.0).round(),
                        f["evidence"].as_str().unwrap_or_default(),
                        f["suggestedFix"]["description"].as_str().unwrap_or_default()
                    ),
                ));
            }
            rows
        }
        "audio.voiceChain" => {
            let clips = info["clips"].as_array().cloned().unwrap_or_default();
            let mut summary = String::new();
            for c in clips.iter().take(4) {
                let a = &c["analysis"];
                summary.push_str(&format!(
                    "{}: {:.1} LUFS · peak {:.1} dBTP · noise floor {:.1} dBFS · SNR {:.0} dB · confidence {}%\n",
                    c["name"].as_str().unwrap_or_default(),
                    a["integratedLufs"].as_f64().unwrap_or(f64::NAN),
                    a["truePeakDbtp"].as_f64().unwrap_or(f64::NAN),
                    a["noiseFloorDbfs"].as_f64().unwrap_or(f64::NAN),
                    a["snrDb"].as_f64().unwrap_or(0.0),
                    (c["confidence"].as_f64().unwrap_or(0.0) * 100.0).round()
                ));
                for st in c["settings"].as_array().into_iter().flatten() {
                    summary.push_str(&format!("  {} — {}\n", st["step"].as_str().unwrap_or_default(), st["reason"].as_str().unwrap_or_default()));
                }
            }
            if clips.is_empty() {
                summary = "Select a narration clip first.".into();
            }
            vec![
                check("preview", tl!("Preview only (don't apply yet)")),
                choice(
                    "preset",
                    tl!("Preset"),
                    &[("narration", tl!("Narration Polish")), ("horror", tl!("Horror Narration")), ("presenter", tl!("Presenter"))],
                    true,
                ),
                Param::number("targetLufs", tl!("Target Loudness (LUFS)"), -14.0, 0.5, 1).bounds(Some(-30.0), Some(-6.0)),
                Param::custom("voiceChainSummary", "", move |ui, _, _| Text::new(summary.clone()).shade(Shade::Muted).show(ui)).full_width(),
                Param::custom("voiceChainNote", "", |ui, _, _| {
                    Text::new(tl!(
                        "Measured from source audio: high-pass, noise reduction, de-esser, compressor, presence EQ, gate/expander, limiter and loudness normalization as ordinary adjustable clip settings. No music, no regenerated speech, narrator identity preserved. Uncheck Preview to apply (one undo step)."
                    ))
                    .shade(Shade::Muted)
                    .show(ui)
                })
                .full_width(),
            ]
        }
        "audio.duckUnderNarration" => {
            let clips = info["clips"].as_array().cloned().unwrap_or_default();
            let mut summary = String::new();
            for c in clips.iter().take(4) {
                summary.push_str(&format!(
                    "{}: {} narration region(s), {} volume keyframe(s) at {:+.0} dB\n",
                    c["name"].as_str().unwrap_or_default(),
                    c["regions"].as_array().map_or(0, |a| a.len()),
                    c["keyframes"].as_array().map_or(0, |a| a.len()),
                    c["amountDb"].as_f64().unwrap_or(0.0)
                ));
            }
            if clips.is_empty() {
                summary = "Select an SFX or ambience clip that overlaps narration first.".into();
            }
            vec![
                check("preview", tl!("Preview only (don't apply yet)")),
                Param::number("amountDb", tl!("Duck amount (dB)"), -12.0, 1.0, 0).bounds(Some(-40.0), Some(0.0)),
                Param::number("fadeSeconds", tl!("Fade (seconds)"), 0.6, 0.1, 1).bounds(Some(0.05), Some(5.0)),
                Param::number("sensitivity", tl!("Sensitivity"), 6.0, 1.0, 0).bounds(Some(0.0), Some(10.0)),
                choice(
                    "against",
                    tl!("Duck under"),
                    &[("dialogue", tl!("Dialogue clips")), ("untyped", tl!("Untyped clips")), ("any", tl!("Dialogue or untyped"))],
                    true,
                ),
                Param::custom("duckSummary", "", move |ui, _, _| Text::new(summary.clone()).shade(Shade::Muted).show(ui)).full_width(),
                Param::custom("duckNote", "", |ui, _, _| {
                    Text::new(tl!(
                        "Narration activity is measured and written as editable volume keyframes on the selected SFX/ambience clips, so effects dip under your voice and come back after. No music is added. Uncheck Preview to apply (one undo step)."
                    ))
                    .shade(Shade::Muted)
                    .show(ui)
                })
                .full_width(),
            ]
        }
        "audio.matchConsistency" => {
            let clips = info["clips"].as_array().cloned().unwrap_or_default();
            let mut summary = String::new();
            for c in clips.iter().take(6) {
                summary.push_str(&format!(
                    "{}: {:.1} LUFS now, {:+.1} dB offset{}\n",
                    c["name"].as_str().unwrap_or_default(),
                    c["effectiveLufs"].as_f64().unwrap_or(f64::NAN),
                    c["gainOffsetDb"].as_f64().unwrap_or(0.0),
                    if c["flags"].as_array().is_some_and(|f| !f.is_empty()) { " (flagged)" } else { "" }
                ));
            }
            if clips.is_empty() {
                summary = "Select narration clips first.".into();
            }
            vec![
                check("preview", tl!("Preview only (don't apply yet)")),
                Param::number("targetLufs", tl!("Target Loudness (LUFS)"), -14.0, 0.5, 1).bounds(Some(-30.0), Some(-6.0)),
                Param::number("ceilingDbtp", tl!("True-peak ceiling (dBTP)"), -1.0, 0.5, 1).bounds(Some(-6.0), Some(0.0)),
                Param::custom("matchSummary", "", move |ui, _, _| Text::new(summary.clone()).shade(Shade::Muted).show(ui)).full_width(),
                Param::custom("matchNote", "", |ui, _, _| {
                    Text::new(tl!(
                        "Per-clip gain offsets bring every selected clip to the target, peak-capped. Tone outliers are flagged, never auto-EQ'd. Uncheck Preview to apply (one undo step)."
                    ))
                    .shade(Shade::Muted)
                    .show(ui)
                })
                .full_width(),
            ]
        }
        "sfx.propose" => {
            let mut rows = vec![
                check("preview", tl!("Preview only (don't apply yet)")),
                choice(
                    "intensity",
                    tl!("Intensity"),
                    &[("subtle", tl!("Subtle")), ("standard", tl!("Standard")), ("intense", tl!("Intense"))],
                    true,
                ),
                check("beds", tl!("Ambience bed per scene (rise / fall / stop)")),
                check("transitions", tl!("Whoosh on transitions")),
                check("emphasis", tl!("Riser / hit / heartbeat on emphasis")),
                check("echo", tl!("Echo on scary lines")),
                Param::custom("sfxNote", "", |ui, _, _| {
                    Text::new(tl!(
                        "Every sound is procedurally synthesized in FilmCraft (original DSP, no third-party samples) and there is no music, ever. Beds change with each scene, rise into key moments, stop on them, and duck under narration. External libraries (Pixabay/Mixkit/Freesound) need API keys and per-file licence checks — a future decision. Tick Accept only for proposals you reviewed."
                    ))
                    .shade(Shade::Muted)
                    .show(ui)
                })
                .full_width(),
            ];
            let props = info["proposals"].as_array().cloned().unwrap_or_default();
            if props.is_empty() {
                rows.push(Param::content_line("none", tl!("No SFX proposals found (transcribe first).")));
            }
            for (i, p) in props.iter().take(20).enumerate() {
                let pct = (p["confidence"].as_f64().unwrap_or(0.0) * 100.0).round();
                let key = format!("accept.{}@{}", p["kind"].as_str().unwrap_or_default(), (p["start"].as_f64().unwrap_or(0.0) * 1000.0).round() as i64);
                rows.push(check(
                    &key,
                    &format!(
                        "Accept #{} [{}] at {:.1}s ({pct}%, {:+.0} dB vs narration): \u{201c}{}\u{201d}",
                        i + 1,
                        p["kind"].as_str().unwrap_or_default(),
                        p["start"].as_f64().unwrap_or(0.0),
                        p["levelRelativeToNarrationDb"].as_f64().unwrap_or(0.0),
                        p["evidence"].as_str().unwrap_or_default()
                    ),
                ));
            }
            rows
        }
        "formats.propose" => {
            let mut rows = vec![
                check("preview", tl!("Preview only (don't generate yet)")),
                Param::custom("formatsNote", "", |ui, _, _| {
                    Text::new(tl!(
                        "Each ticked format becomes a new independent sequence: Smart Reframe face tracking (centre-crop fallback with a warning), captions in the format safe zone, graphics re-anchored, SFX/ambience copied. The source sequence is never modified and stays active. No music ever: generation is refused while the guard flags source clips. 9:16 starts ticked as the common output size; untick freely."
                    ))
                    .shade(Shade::Muted)
                    .show(ui)
                })
                .full_width(),
            ];
            let guard = info["musicGuard"]["count"].as_u64().unwrap_or(0);
            if guard > 0 {
                rows.push(Param::content_line(
                    "musicGuard",
                    format!("⚠ No-music guard flags {guard} clip(s) in the source; generation is refused until they are removed or retyped."),
                ));
            }
            for f in info["formats"].as_array().map(|a| a.iter()).into_iter().flatten() {
                let pct = (f["confidence"].as_f64().unwrap_or(0.0) * 100.0).round();
                rows.push(check(
                    &format!("accept.{}", f["format"].as_str().unwrap_or_default()),
                    &format!(
                        "{} — {}×{} ({pct}%){}",
                        f["label"].as_str().unwrap_or_default(),
                        f["width"].as_u64().unwrap_or(0),
                        f["height"].as_u64().unwrap_or(0),
                        if f["alreadyThisAspect"] == json!(true) { " — source already this aspect" } else { "" }
                    ),
                ));
                for w in f["warnings"].as_array().into_iter().flatten() {
                    rows.push(Param::content_line("formatWarning", format!("⚠ {}", w.as_str().unwrap_or_default())));
                }
            }
            rows
        }
        "variants.propose" => {
            let mut rows = vec![
                check("preview", tl!("Preview only (don't generate yet)")),
                Param::custom("variantsNote", "", |ui, _, _| {
                    Text::new(tl!(
                        "Alternative edits as new independent sequences with a measured diff summary; the source is never modified. Tight removes hesitation fillers and long pauses (review words kept), Hook-first opens on the strongest segment verbatim (review the new narrative order), Calm drifts stills slowly and lowers SFX/ambience. Tick Accept only for variants you reviewed."
                    ))
                    .shade(Shade::Muted)
                    .show(ui)
                })
                .full_width(),
            ];
            for v in info["variants"].as_array().map(|a| a.iter()).into_iter().flatten() {
                if v["available"] == json!(true) {
                    let pct = (v["confidence"].as_f64().unwrap_or(0.0) * 100.0).round();
                    rows.push(check(
                        &format!("accept.{}", v["id"].as_str().unwrap_or_default()),
                        &format!("Accept {} ({pct}%, {} risk): {}", v["label"].as_str().unwrap_or_default(), v["risk"].as_str().unwrap_or_default(), v["evidence"].as_str().unwrap_or_default()),
                    ));
                    for c in v["plannedChanges"].as_array().into_iter().flatten() {
                        rows.push(Param::content_line("variantChange", format!("• {}", c.as_str().unwrap_or_default())));
                    }
                } else {
                    rows.push(Param::content_line(
                        "variantUnavailable",
                        format!("{} — unavailable: {}", v["label"].as_str().unwrap_or_default(), v["unavailableReason"].as_str().unwrap_or_default()),
                    ));
                }
            }
            rows
        }
        "assets.list" => {
            let summary = &info["summary"];
            let mut summary_text = format!(
                "{} asset(s) · {} unused · {} missing · {} offline · {} duplicate group(s) · {} music-flagged\n",
                summary["total"].as_u64().unwrap_or(0),
                summary["unused"].as_u64().unwrap_or(0),
                summary["missing"].as_u64().unwrap_or(0),
                summary["offline"].as_u64().unwrap_or(0),
                summary["duplicateGroups"].as_u64().unwrap_or(0),
                summary["musicFlagged"].as_u64().unwrap_or(0),
            );
            for a in info["assets"].as_array().map(|x| x.iter().take(20)).into_iter().flatten() {
                summary_text.push_str(&format!(
                    "[{}] {} — {} · {} clip(s){}{}{}\n",
                    a["type"].as_str().unwrap_or_default(),
                    a["name"].as_str().unwrap_or_default(),
                    a["status"].as_str().unwrap_or_default(),
                    a["clipCount"].as_u64().unwrap_or(0),
                    if a["unused"] == json!(true) { " · unused" } else { "" },
                    if a["duplicateOf"].is_number() { " · duplicate" } else { "" },
                    if a["musicGuard"] == json!(true) { " · ⚠ music guard" } else { "" },
                ));
            }
            vec![
                text("query", tl!("Search name or path")),
                check("unusedOnly", tl!("Unused only")),
                Param::custom("assetsSummary", "", move |ui, _, _| Text::new(summary_text.clone()).shade(Shade::Muted).show(ui)).full_width(),
                Param::custom("assetsNote", "", |ui, _, _| {
                    Text::new(tl!(
                        "Read-only inventory. Provenance is stated, never invented: user-provided media has no recorded licence — verify before publishing. Missing media relinks via Link Media / media.relink."
                    ))
                    .shade(Shade::Muted)
                    .show(ui)
                })
                .full_width(),
            ]
        }
        "export.preflight" => {
            let mut report = String::new();
            if info["ok"] == json!(true) {
                report.push_str(tl!("No critical errors. Warnings, if any, are below; they never block, but they are never silent either."));
                report.push('\n');
            }
            for c in info["critical"].as_array().into_iter().flatten() {
                report.push_str(&format!("⛔ {}\n", c["message"].as_str().unwrap_or_default()));
            }
            for w in info["warnings"].as_array().into_iter().flatten() {
                report.push_str(&format!("⚠ {}\n", w["message"].as_str().unwrap_or_default()));
            }
            let checks = &info["checks"];
            report.push_str(&format!(
                "music-guard: {} · missing media: {} · uncertain caption words: {} · loudness normalization: {} (target {} LUFS)",
                checks["musicGuardViolations"].as_u64().unwrap_or(0),
                checks["missingMedia"].as_u64().unwrap_or(0),
                checks["uncertainCaptionWords"].as_u64().unwrap_or(0),
                if checks["loudness"]["normalizationEnabled"] == json!(true) { "on" } else { "off" },
                checks["loudness"]["targetLufs"].as_f64().unwrap_or(0.0),
            ));
            vec![
                choice(
                    "preset",
                    tl!("Export preset"),
                    &[
                        ("YouTube 1080p Full HD", "YouTube 1080p Full HD"),
                        ("YouTube 2160p 4K Ultra HD", "YouTube 2160p 4K Ultra HD"),
                        ("YouTube Shorts 1080×1920", "YouTube Shorts 1080×1920"),
                        ("Instagram Reels 1080×1920", "Instagram Reels 1080×1920"),
                        ("Facebook Reels 1080×1920", "Facebook Reels 1080×1920"),
                        ("TikTok 1080×1920", "TikTok 1080×1920"),
                        ("Square 1080×1080", "Square 1080×1080"),
                        ("Portrait 1080×1350", "Portrait 1080×1350"),
                        ("Waveform Audio 48 kHz 24-bit", "Waveform Audio 48 kHz 24-bit"),
                        ("MP3 48 kHz 320 kbps", "MP3 48 kHz 320 kbps"),
                    ],
                    false,
                ),
                check("measureLoudness", tl!("Measure source loudness (decodes audio clips)")),
                Param::custom("preflightReport", "", move |ui, _, _| Text::new(report.clone()).shade(Shade::Muted).show(ui)).full_width(),
                Param::custom("preflightNote", "", |ui, _, _| {
                    Text::new(tl!(
                        "Critical errors (the no-music guard) block queueing unless you explicitly acknowledge them. This check exports nothing."
                    ))
                    .shade(Shade::Muted)
                    .show(ui)
                })
                .full_width(),
            ]
        }
        "sequence.simplify" => vec![
            text("name", tl!("Sequence Name")),
            Param::section(tl!("Remove")),
            check("removeDisabled", tl!("Disabled clips")),
            check("removeEmptyTracks", tl!("Empty tracks")),
            check("closeGaps", tl!("Gaps")),
            check("removeVideoEffects", tl!("Video effects")),
            check("removeAudioEffects", tl!("Audio effects")),
            check("removeText", tl!("Text (graphics and captions)")),
            Param::section(tl!("Clips")),
            check("moveClipsDown", tl!("Move clips to the lowest track possible")),
            choice("keep", tl!("Keep"), &[("both", tl!("Video and Audio")), ("video", tl!("Video Only")), ("audio", tl!("Audio Only"))], true),
        ],
        "sequence.transcribe" => {
            // Shared with Settings so the two lists cannot drift (Arabic included).
            let mut languages: Vec<(&str, &str)> = vec![("auto", tl!("Auto-detect"))];
            languages.extend(filmcraft_engine::settings::TRANSCRIPTION_LANGUAGES.iter().copied());
            let mut tracks = vec![("mix".to_owned(), tl!("Mix").to_owned())];
            tracks.extend(info["tracks"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|t| (t.to_owned(), tlf!("Audio on track {t}", t))));
            let tracks: Vec<_> = tracks.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            vec![
                choice("language", tl!("Language"), &languages, false),
                choice("track", tl!("Audio analysis"), &tracks, false),
                check("diarize", tl!("Recognize when different speakers are talking")),
            ]
        }
        "clip.sourceSettings" => source_settings_rows(info),
        "file.saveAsTemplate" => vec![text("name", tl!("Template Name"))],
        "markers.addFlashCue" => vec![text("name", tl!("Name")), text("comment", tl!("Comments"))],
        "file.newColorMatte" | "project.matteColor" => {
            let c = fields.color("color").unwrap_or([0.0; 3]);
            let mut rows = vec![
                Param::new("color", tl!("Color"), ParamKind::color(Some(c))),
                Param::read_only_text("hex", "", filmcraft_color::to_hex([c[0], c[1], c[2], 1.0])).beside_previous(),
            ];
            if cmd == "file.newColorMatte" {
                rows.extend([
                    text("name", tl!("Name")),
                    integer("width", tl!("Width"), 1, 16384, UnitKind::Pixels),
                    integer("height", tl!("Height"), 1, 16384, UnitKind::Pixels),
                    // By whole seconds, as production's drag moved it ("5 s").
                    Param::number("seconds", tl!("Duration"), 5.0, 1.0, 2).bounds(Some(0.04), Some(36000.0)).unit(UnitKind::Seconds),
                ]);
            }
            rows
        }
        _ => Vec::new(),
    }
}

struct MenuForm {
    command: &'static str,
    carried: Value,
}

/// Runs the command; `Ok(Some(status))` keeps the dialog open with that status line (Find), `Ok(None)` closes it.
fn run(app: &mut FilmcraftApp, command: &str, mut p: Value) -> Result<Option<String>, String> {
    if command == "markers.addFlashCue" && p["name"].as_str().is_some_and(str::is_empty) {
        p.as_object_mut().map(|m| m.remove("name"));
    }
    if command == "sequence.transcribe" && p["language"] == "auto" {
        p.as_object_mut().map(|m| m.remove("language"));
    }
    // the as-shot white balance takes no temperature / tint
    if command == "clip.sourceSettings"
        && p["whiteBalance"] == "asShot"
        && let Some(m) = p.as_object_mut()
    {
        m.remove("temperature");
        m.remove("tint");
    }
    if command == "audio.voiceChain" {
        // Preview reports the measured proposal; unchecking Preview applies it as
        // ordinary clip settings in one undo step (spec §10/§26).
        let preview = p["preview"].as_bool().unwrap_or(false);
        if let Some(m) = p.as_object_mut() {
            m.remove("preview");
            m.insert("dryRun".into(), json!(preview));
        }
        let result = app.session.execute(command, p).map_err(|e| e.to_string())?;
        if preview {
            let clips = result["clips"].as_array().cloned().unwrap_or_default();
            if clips.is_empty() {
                return Ok(Some(tl!("Select a narration clip first.").into()));
            }
            let list: Vec<String> = clips
                .iter()
                .take(6)
                .map(|c| {
                    format!(
                        "{}: {:.1} LUFS, SNR {:.0} dB ({}%)",
                        c["name"].as_str().unwrap_or_default(),
                        c["analysis"]["integratedLufs"].as_f64().unwrap_or(f64::NAN),
                        c["analysis"]["snrDb"].as_f64().unwrap_or(0.0),
                        (c["confidence"].as_f64().unwrap_or(0.0) * 100.0).round()
                    )
                })
                .collect();
            return Ok(Some(format!("Measured: {}. Uncheck Preview and click Apply Voice Chain.", list.join("; "))));
        }
        app.ui.status = format!("Voice chain applied to {} clip(s) (one undo step).", result["applied"].as_u64().unwrap_or(0));
        return Ok(None);
    }
    if command == "audio.duckUnderNarration" || command == "audio.matchConsistency" {
        // Preview reports the measured plan; unchecking Preview applies it in
        // one undo step (spec §10/§26), like the voice chain.
        let preview = p["preview"].as_bool().unwrap_or(false);
        if let Some(m) = p.as_object_mut() {
            m.remove("preview");
            m.insert("dryRun".into(), json!(preview));
        }
        let result = app.session.execute(command, p).map_err(|e| e.to_string())?;
        let clips = result["clips"].as_array().cloned().unwrap_or_default();
        if preview {
            if clips.is_empty() {
                return Ok(Some(tl!("Nothing measured yet — select clips first.").into()));
            }
            let list: Vec<String> = clips
                .iter()
                .take(6)
                .map(|c| {
                    if command == "audio.duckUnderNarration" {
                        format!(
                            "{}: {} region(s), {} keyframe(s)",
                            c["name"].as_str().unwrap_or_default(),
                            c["regions"].as_array().map_or(0, |a| a.len()),
                            c["keyframes"].as_array().map_or(0, |a| a.len())
                        )
                    } else {
                        format!(
                            "{}: {:.1} LUFS, {:+.1} dB",
                            c["name"].as_str().unwrap_or_default(),
                            c["effectiveLufs"].as_f64().unwrap_or(f64::NAN),
                            c["gainOffsetDb"].as_f64().unwrap_or(0.0)
                        )
                    }
                })
                .collect();
            return Ok(Some(format!("Measured: {}. Uncheck Preview and apply.", list.join("; "))));
        }
        app.ui.status = format!("Applied to {} clip(s) (one undo step).", result["applied"].as_u64().unwrap_or(0));
        return Ok(None);
    }
    if command == "clip.removeSilence" {
        // Preview runs the analysis and reports the proposed cuts without changing anything;
        // unchecking Preview and clicking again applies them (background job, one undo step).
        let preview = p["preview"].as_bool().unwrap_or(false);
        if let Some(m) = p.as_object_mut() {
            m.remove("preview");
            if preview {
                m.insert("dryRun".into(), json!(true));
                m.insert("wait".into(), json!(true));
            }
        }
        let learned = json!({
            "silenceThresholdDb": p["thresholdDb"],
            "silenceMinSeconds": p["minSilenceSeconds"],
            "silenceKeepSeconds": p["keepSeconds"],
        });
        let result = app.session.execute(command, p).map_err(|e| e.to_string())?;
        if preview {
            let n = result["removed"].as_u64().unwrap_or(0);
            if n == 0 {
                return Ok(Some(tl!("No silence found with these settings.").into()));
            }
            let secs = |v: &Value| v.as_i64().unwrap_or(0) as f64 / filmcraft_time::TICKS_PER_SECOND as f64;
            let ranges: Vec<String> =
                result["ranges"].as_array().into_iter().flatten().take(12).map(|r| format!("{:.2}–{:.2}s", secs(&r["start"]), secs(&r["end"]))).collect();
            let more = if n > 12 { format!(" (+{} more)", n - 12) } else { String::new() };
            return Ok(Some(format!(
                "{} silent range(s), {:.2} s total: {}{}. Uncheck Preview and click Remove Silence to apply.",
                n,
                result["removedSeconds"].as_f64().unwrap_or(0.0),
                ranges.join(", "),
                more
            )));
        }
        // Learn the explicit values as this project's defaults (§25).
        let _ = app.session.execute("ai.preferences.set", json!({"preferences": learned}));
        app.ui.status = tl!("Remove Silence: analysing in the background (see Progress)").into();
        return Ok(None);
    }
    if command == "clip.smartReframe" {
        // Preview first (§26 assisted mode): analyse and report the face tracks, segments and
        // warnings without changing anything; unchecking Preview and clicking again applies in
        // a background job (one undo step).
        let preview = p["preview"].as_bool().unwrap_or(false);
        if let Some(m) = p.as_object_mut() {
            m.remove("preview");
            let track_id = m.remove("trackId").and_then(|v| v.as_u64());
            if m.get("subject").and_then(Value::as_str) == Some("track") {
                m.insert("subject".into(), json!(track_id.unwrap_or(0)));
            }
            if preview {
                m.insert("dryRun".into(), json!(true));
                m.insert("wait".into(), json!(true));
            }
        }
        let result = app.session.execute(command, p).map_err(|e| e.to_string())?;
        if preview {
            let clips = result["clips"].as_array().cloned().unwrap_or_default();
            let tracks: Vec<String> = clips
                .iter()
                .flat_map(|c| c["tracks"].as_array().cloned().unwrap_or_default())
                .map(|t| {
                    format!(
                        "track {} ({:.0}% of the clip, {:.1}s)",
                        t["id"].as_u64().unwrap_or(0),
                        t["screenTime"].as_f64().unwrap_or(0.0) * 100.0,
                        t["spanSeconds"].as_f64().unwrap_or(0.0)
                    )
                })
                .collect();
            if tracks.is_empty() {
                return Ok(Some(tl!("No face track found in the selected clip(s).").into()));
            }
            let keys: usize = clips.iter().map(|c| c["keyframes"].as_array().map_or(0, |k| k.len())).sum();
            let segments: Vec<String> = clips
                .iter()
                .flat_map(|c| c["segments"].as_array().cloned().unwrap_or_default())
                .map(|s| {
                    format!(
                        "{:.1}–{:.1}s {}%",
                        s["start"].as_f64().unwrap_or(0.0),
                        s["end"].as_f64().unwrap_or(0.0),
                        (s["confidence"].as_f64().unwrap_or(0.0) * 100.0).round()
                    )
                })
                .collect();
            let warnings: Vec<String> = result["warnings"].as_array().into_iter().flatten().filter_map(|w| w.as_str().map(str::to_owned)).collect();
            return Ok(Some(format!(
                "Found {}. {} keyframe(s) proposed; confidence {}.{}{} Uncheck Preview and click Smart Reframe to apply.",
                tracks.join(", "),
                keys,
                segments.join(", "),
                if warnings.is_empty() { String::new() } else { format!(" Warnings: {}.", warnings.join(" ")) },
                ""
            )));
        }
        app.ui.status = tl!("Smart Reframe: analysing in the background (see Progress)").into();
        return Ok(None);
    }
    if command == "clip.cameraDrift" {
        // Preview first (§26 assisted mode): report each clip's move, confidence and
        // warnings without changing anything; unchecking Preview applies (one undo step).
        let preview = p["preview"].as_bool().unwrap_or(false);
        if let Some(m) = p.as_object_mut() {
            m.remove("preview");
            if preview {
                m.insert("dryRun".into(), json!(true));
            }
        }
        let result = app.session.execute(command, p).map_err(|e| e.to_string())?;
        if preview {
            let clips = result["clips"].as_array().cloned().unwrap_or_default();
            let list: Vec<String> = clips
                .iter()
                .map(|c| {
                    format!(
                        "\u{201c}{}\u{201d}: {} ({}%)",
                        c["name"].as_str().unwrap_or_default(),
                        c["preset"].as_str().unwrap_or_default(),
                        (c["confidence"].as_f64().unwrap_or(0.0) * 100.0).round()
                    )
                })
                .collect();
            let warnings: Vec<String> = result["warnings"].as_array().into_iter().flatten().filter_map(|w| w.as_str().map(str::to_owned)).collect();
            return Ok(Some(format!(
                "{} clip(s): {}.{} Uncheck Preview and click Apply Drift to apply.",
                clips.len(),
                list.join("; "),
                if warnings.is_empty() { String::new() } else { format!(" Warnings: {}.", warnings.join(" ")) }
            )));
        }
        app.ui.status = tl!("Camera Drift applied (one undo step).").into();
        return Ok(None);
    }
    if command == "clip.punchIn" {
        // Preview first (§26): list emphasis proposals with confidence and reasons.
        // Applying sends only the ticked proposals as explicit confirms.
        let preview = p["preview"].as_bool().unwrap_or(false);
        let mut probe = json!({"dryRun": true});
        for k in ["zoomPercent", "anchor"] {
            if !p[k].is_null() {
                probe[k] = p[k].clone();
            }
        }
        let found = app.session.execute(command, probe).map_err(|e| e.to_string())?;
        let props = found["proposals"].as_array().cloned().unwrap_or_default();
        if props.is_empty() {
            return Ok(Some(tl!("No emphasis proposals found.").into()));
        }
        if preview {
            let list: Vec<String> = props
                .iter()
                .take(8)
                .enumerate()
                .map(|(i, pr)| {
                    format!(
                        "#{} \u{201c}{}\u{201d} at {:.1}s ({}%)",
                        i + 1,
                        pr["word"].as_str().unwrap_or_default(),
                        pr["time"].as_f64().unwrap_or(0.0),
                        (pr["confidence"].as_f64().unwrap_or(0.0) * 100.0).round()
                    )
                })
                .collect();
            return Ok(Some(format!(
                "{} proposal(s): {}. Tick Accept for the ones to apply, uncheck Preview, and click Apply Accepted.",
                props.len(),
                list.join("; ")
            )));
        }
        let confirm: Vec<Value> = props
            .iter()
            .take(20)
            .enumerate()
            .filter(|(i, _)| p[format!("accept.{i}")].as_bool().unwrap_or(false))
            .map(|(_, pr)| json!({"clip": pr["clip"], "time": pr["time"]}))
            .collect();
        if confirm.is_empty() {
            return Ok(Some(tl!("No proposal accepted; nothing applied.").into()));
        }
        let mut apply = json!({"confirm": confirm});
        for k in ["zoomPercent", "anchor"] {
            if !p[k].is_null() {
                apply[k] = p[k].clone();
            }
        }
        let result = app.session.execute(command, apply).map_err(|e| e.to_string())?;
        app.ui.status = format!("Applied {} emphasis punch-in(s).", result["accepted"].as_u64().unwrap_or(0));
        return Ok(None);
    }
    if command == "director.propose" {
        // Preview first (§26 assisted mode): list proposals with evidence and
        // confidence. Applying sends only the ticked proposals as explicit confirms;
        // the engine folds them into one grouped undo step.
        let preview = p["preview"].as_bool().unwrap_or(false);
        let types = app.session.project.settings.ai_studio.preferences.enabled_director_types();
        let found = app.session.execute(command, json!({"dryRun": true, "types": types})).map_err(|e| e.to_string())?;
        let props = found["proposals"].as_array().cloned().unwrap_or_default();
        if props.is_empty() {
            return Ok(Some(tl!("No director proposals found.").into()));
        }
        if preview {
            let list: Vec<String> = props
                .iter()
                .take(8)
                .enumerate()
                .map(|(i, pr)| {
                    format!(
                        "#{} [{}] at {:.1}s ({}%)",
                        i + 1,
                        pr["kind"].as_str().unwrap_or_default(),
                        pr["start"].as_f64().unwrap_or(0.0),
                        (pr["confidence"].as_f64().unwrap_or(0.0) * 100.0).round()
                    )
                })
                .collect();
            return Ok(Some(format!(
                "{} proposal(s): {}. Tick Accept for the ones to apply, uncheck Preview, and click Apply Accepted.",
                props.len(),
                list.join("; ")
            )));
        }
        let confirm: Vec<Value> = props
            .iter()
            .take(20)
            .enumerate()
            .filter(|(i, _)| p[format!("accept.{i}")].as_bool().unwrap_or(false))
            .map(|(_, pr)| json!({"id": pr["id"]}))
            .collect();
        if confirm.is_empty() {
            return Ok(Some(tl!("No proposal accepted; nothing applied.").into()));
        }
        let types = app.session.project.settings.ai_studio.preferences.enabled_director_types();
        let result = app.session.execute(command, json!({"types": types, "confirm": confirm})).map_err(|e| e.to_string())?;
        app.ui.status = format!("Applied {} director proposal(s) (one undo step).", result["applied"].as_u64().unwrap_or(0));
        return Ok(None);
    }
    if command == "shorts.propose" {
        // Preview first (§26 assisted mode): list candidates with verbatim hook,
        // duration and confidence. Generating sends only the ticked candidates as
        // explicit confirms; each becomes an independent 9:16 sequence and the
        // batch folds into one grouped undo step.
        let preview = p["preview"].as_bool().unwrap_or(false);
        let found = app.session.execute(command, json!({"dryRun": true, "targetSeconds": 45})).map_err(|e| e.to_string())?;
        let cands = found["candidates"].as_array().cloned().unwrap_or_default();
        if cands.is_empty() {
            return Ok(Some(tl!("No Shorts candidates found.").into()));
        }
        if preview {
            let list: Vec<String> = cands
                .iter()
                .take(8)
                .enumerate()
                .map(|(i, c)| {
                    format!(
                        "#{} at {:.1}s, {:.0}s ({}%)",
                        i + 1,
                        c["start"].as_f64().unwrap_or(0.0),
                        c["durationSeconds"].as_f64().unwrap_or(0.0),
                        (c["confidence"].as_f64().unwrap_or(0.0) * 100.0).round()
                    )
                })
                .collect();
            return Ok(Some(format!(
                "{} candidate(s): {}. Tick Accept for the ones to generate, uncheck Preview, and click Generate Accepted.",
                cands.len(),
                list.join("; ")
            )));
        }
        let cleanup = p["cleanup"].as_bool().unwrap_or(false);
        let confirm: Vec<Value> = cands
            .iter()
            .take(20)
            .enumerate()
            .filter(|(i, _)| p[format!("accept.{i}")].as_bool().unwrap_or(false))
            .map(|(_, c)| json!({"id": c["id"], "cleanup": cleanup}))
            .collect();
        if confirm.is_empty() {
            return Ok(Some(tl!("No candidate accepted; nothing generated.").into()));
        }
        let result = app.session.execute(command, json!({"targetSeconds": 45, "confirm": confirm})).map_err(|e| e.to_string())?;
        app.ui.status = format!("Generated {} Short(s) as independent 9:16 sequences (one undo step).", result["generated"].as_u64().unwrap_or(0));
        return Ok(None);
    }
    if command == "formats.propose" {
        // Preview first (§26): list formats with confidence and warnings.
        // Generating sends only the ticked formats; each becomes an independent
        // sequence and the batch folds into one grouped undo step.
        let preview = p["preview"].as_bool().unwrap_or(false);
        let found = app.session.execute(command, json!({"dryRun": true})).map_err(|e| e.to_string())?;
        let formats = found["formats"].as_array().cloned().unwrap_or_default();
        if preview {
            let list: Vec<String> = formats
                .iter()
                .map(|f| {
                    format!(
                        "{} {}×{} ({}%)",
                        f["format"].as_str().unwrap_or_default(),
                        f["width"].as_u64().unwrap_or(0),
                        f["height"].as_u64().unwrap_or(0),
                        (f["confidence"].as_f64().unwrap_or(0.0) * 100.0).round()
                    )
                })
                .collect();
            let guard = found["musicGuard"]["count"].as_u64().unwrap_or(0);
            return Ok(Some(format!(
                "Formats: {}.{} Tick the formats to generate, uncheck Preview, and click Generate Accepted.",
                list.join("; "),
                if guard > 0 {
                    format!(" ⚠ No-music guard flags {guard} source clip(s); generation is refused until they are removed or retyped.")
                } else {
                    String::new()
                }
            )));
        }
        let confirm: Vec<Value> = formats
            .iter()
            .filter(|f| p[format!("accept.{}", f["format"].as_str().unwrap_or_default())].as_bool().unwrap_or(false))
            .map(|f| json!({"format": f["format"]}))
            .collect();
        if confirm.is_empty() {
            return Ok(Some(tl!("No format ticked; nothing generated.").into()));
        }
        let result = app.session.execute(command, json!({"confirm": confirm})).map_err(|e| e.to_string())?;
        app.ui.status = format!("Generated {} format sequence(s) (one undo step); source stays active.", result["generated"].as_u64().unwrap_or(0));
        return Ok(None);
    }
    if command == "variants.propose" {
        // Preview first (§26): list variants with evidence and planned changes.
        // Generating sends only the ticked variants as explicit confirms.
        let preview = p["preview"].as_bool().unwrap_or(false);
        let found = app.session.execute(command, json!({"dryRun": true})).map_err(|e| e.to_string())?;
        let variants = found["variants"].as_array().cloned().unwrap_or_default();
        if preview {
            let list: Vec<String> = variants
                .iter()
                .map(|v| {
                    if v["available"] == json!(true) {
                        format!("{} ({}%)", v["label"].as_str().unwrap_or_default(), (v["confidence"].as_f64().unwrap_or(0.0) * 100.0).round())
                    } else {
                        format!("{} — unavailable", v["label"].as_str().unwrap_or_default())
                    }
                })
                .collect();
            return Ok(Some(format!("Variants: {}. Tick Accept, uncheck Preview, and click Generate Accepted.", list.join("; "))));
        }
        let confirm: Vec<Value> = variants
            .iter()
            .filter(|v| v["available"] == json!(true) && p[format!("accept.{}", v["id"].as_str().unwrap_or_default())].as_bool().unwrap_or(false))
            .map(|v| json!({"id": v["id"]}))
            .collect();
        if confirm.is_empty() {
            return Ok(Some(tl!("No variant accepted; nothing generated.").into()));
        }
        let result = app.session.execute(command, json!({"confirm": confirm})).map_err(|e| e.to_string())?;
        app.ui.status = format!("Generated {} alternative edit(s) (one undo step); source stays active.", result["generated"].as_u64().unwrap_or(0));
        return Ok(None);
    }
    if command == "assets.list" {
        // Read-only inventory; Search re-queries and reports in the status line.
        let result = app
            .session
            .execute(command, json!({"query": p["query"].as_str().unwrap_or_default(), "unusedOnly": p["unusedOnly"].as_bool().unwrap_or(false)}))
            .map_err(|e| e.to_string())?;
        let names: Vec<String> = result["assets"]
            .as_array()
            .into_iter()
            .flatten()
            .take(10)
            .map(|a| format!("[{}] {}", a["type"].as_str().unwrap_or_default(), a["name"].as_str().unwrap_or_default()))
            .collect();
        return Ok(Some(format!(
            "{} asset(s) match. {}{}",
            result["count"].as_u64().unwrap_or(0),
            names.join("; "),
            if result["count"].as_u64().unwrap_or(0) > 10 { " …" } else { "" }
        )));
    }
    if command == "export.preflight" {
        // Read-only check; re-run with the chosen preset and report in the status line.
        let result = app
            .session
            .execute(
                command,
                json!({"preset": p["preset"].as_str().unwrap_or("YouTube 1080p Full HD"), "measureLoudness": p["measureLoudness"].as_bool().unwrap_or(false)}),
            )
            .map_err(|e| e.to_string())?;
        let critical = result["critical"].as_array().map_or(0, |a| a.len());
        let warnings = result["warnings"].as_array().map_or(0, |a| a.len());
        let first =
            result["critical"][0]["message"].as_str().or_else(|| result["warnings"][0]["message"].as_str()).unwrap_or("no critical errors, no warnings");
        return Ok(Some(format!("Pre-export check: {critical} critical, {warnings} warning(s). {first}")));
    }
    if command == "sfx.propose" {
        // Preview first (§26 assisted mode): list proposals with evidence, level and
        // confidence. Applying re-probes with the chosen intensity/toggles and sends
        // only the ticked sounds (matched by kind + moment) as explicit confirms;
        // the engine folds them into one grouped undo step.
        let preview = p["preview"].as_bool().unwrap_or(false);
        let probe = json!({
            "dryRun": true,
            "intensity": p["intensity"].as_str().unwrap_or("standard"),
            "beds": p["beds"].as_bool().unwrap_or(true),
            "transitions": p["transitions"].as_bool().unwrap_or(true),
            "emphasis": p["emphasis"].as_bool().unwrap_or(true),
            "echo": p["echo"].as_bool().unwrap_or(true),
        });
        let found = app.session.execute(command, probe.clone()).map_err(|e| e.to_string())?;
        let props = found["proposals"].as_array().cloned().unwrap_or_default();
        if props.is_empty() {
            return Ok(Some(tl!("No SFX proposals found.").into()));
        }
        if preview {
            let list: Vec<String> = props
                .iter()
                .take(8)
                .enumerate()
                .map(|(i, pr)| {
                    format!(
                        "#{} [{}] at {:.1}s ({}%)",
                        i + 1,
                        pr["kind"].as_str().unwrap_or_default(),
                        pr["start"].as_f64().unwrap_or(0.0),
                        (pr["confidence"].as_f64().unwrap_or(0.0) * 100.0).round()
                    )
                })
                .collect();
            return Ok(Some(format!(
                "{} SFX proposal(s): {}. Tick Accept for the ones to apply, uncheck Preview, and click Apply Accepted.",
                props.len(),
                list.join("; ")
            )));
        }
        let ticked: Vec<(String, f64)> = p
            .as_object()
            .map(|m| {
                m.iter()
                    .filter(|(k, v)| k.starts_with("accept.") && v.as_bool().unwrap_or(false))
                    .filter_map(|(k, _)| {
                        let rest = k.strip_prefix("accept.")?;
                        let (kind, ms) = rest.rsplit_once('@')?;
                        Some((kind.to_string(), ms.parse::<f64>().ok()? / 1000.0))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let confirm: Vec<Value> = props
            .iter()
            .filter(|pr| ticked.iter().any(|(kind, at)| pr["kind"].as_str() == Some(kind.as_str()) && (pr["start"].as_f64().unwrap_or(-9.0) - at).abs() < 0.6))
            .map(|pr| json!({"id": pr["id"]}))
            .collect();
        if confirm.is_empty() {
            return Ok(Some(tl!("No proposal accepted; nothing applied.").into()));
        }
        let mut apply = probe;
        if let Some(m) = apply.as_object_mut() {
            m.remove("dryRun");
            m.insert("confirm".into(), json!(confirm));
        }
        let intensity = apply["intensity"].clone();
        let result = app
            .session
            .edit_group("Apply SFX Proposals", |s| {
                let result = s.execute(command, apply)?;
                s.execute("ai.preferences.set", json!({"preferences": {"sfxIntensity": intensity}}))?;
                Ok(result)
            })
            .map_err(|e| e.to_string())?;
        app.ui.status = format!("Applied {} SFX proposal(s) (one undo step).", result["applied"].as_u64().unwrap_or(0));
        return Ok(None);
    }
    if command == "scene.analyze" {
        // Read-only report; nothing is applied from this dialog.
        let found = app.session.execute(command, json!({"markdown": true})).map_err(|e| e.to_string())?;
        let scenes = found["scenes"].as_array().cloned().unwrap_or_default();
        let list: Vec<String> = scenes
            .iter()
            .take(8)
            .map(|sc| {
                format!(
                    "#{} {} [{}]",
                    sc["index"].as_u64().unwrap_or(0) + 1,
                    sc["name"].as_str().unwrap_or_default(),
                    sc["shotType"].as_str().unwrap_or_default()
                )
            })
            .collect();
        return Ok(Some(format!(
            "{} scene(s): {}. {} flagged. Full JSON/Markdown via the scene.analyze command.",
            scenes.len(),
            list.join("; "),
            found["summary"]["flaggedScenes"].as_u64().unwrap_or(0)
        )));
    }
    if command == "thumbnail.propose" {
        // Preview first (§26): scored real-frame candidates. Exporting sends
        // only the ticked candidates with the edited headline/layout.
        let preview = p["preview"].as_bool().unwrap_or(false);
        let found = app.session.execute(command, json!({"dryRun": true})).map_err(|e| e.to_string())?;
        let cands = found["candidates"].as_array().cloned().unwrap_or_default();
        if cands.is_empty() {
            return Ok(Some(tl!("No thumbnail candidates found.").into()));
        }
        if preview {
            let list: Vec<String> = cands
                .iter()
                .take(6)
                .enumerate()
                .map(|(i, c)| format!("#{} at {:.1}s (score {:.2})", i + 1, c["at"].as_f64().unwrap_or(0.0), c["score"].as_f64().unwrap_or(0.0)))
                .collect();
            return Ok(Some(format!(
                "{} candidate(s): {}. Headline: «{}». Tick Accept, uncheck Preview, and click Export Accepted Thumbnails.",
                cands.len(),
                list.join("; "),
                p["headline"].as_str().unwrap_or_default()
            )));
        }
        let path = p["path"].as_str().unwrap_or_default().trim().to_string();
        let confirm: Vec<Value> = cands
            .iter()
            .take(12)
            .enumerate()
            .filter(|(i, _)| p[format!("accept.{i}")].as_bool().unwrap_or(false))
            .map(|(_, c)| {
                let mut entry = json!({
                    "id": c["id"],
                    "headline": p["headline"].as_str().unwrap_or_default(),
                    "layout": p["layout"].as_str().unwrap_or("faceRightTextLeft"),
                    "shorts": p["shorts"].as_bool().unwrap_or(false),
                });
                if !path.is_empty() {
                    entry["path"] = json!(path);
                }
                entry
            })
            .collect();
        if confirm.is_empty() {
            return Ok(Some(tl!("No candidate accepted; nothing exported.").into()));
        }
        if path.is_empty() {
            return Ok(Some(tl!("Set an export PNG path first, then export the accepted candidate.").into()));
        }
        let result = app.session.execute(command, json!({"confirm": confirm})).map_err(|e| e.to_string())?;
        app.ui.status = format!("Exported {} thumbnail PNG(s) from real frames.", result["exported"].as_u64().unwrap_or(0));
        return Ok(None);
    }
    if command == "continuity.check" {
        // Preview first (§26): flags with measured evidence; applying sends
        // only ticked flags, one grouped undo, rollback whole on failure.
        let preview = p["preview"].as_bool().unwrap_or(false);
        let found = app.session.execute(command, json!({"dryRun": true})).map_err(|e| e.to_string())?;
        let flags = found["flags"].as_array().cloned().unwrap_or_default();
        if flags.is_empty() {
            return Ok(Some(tl!("No continuity problems found.").into()));
        }
        if preview {
            let list: Vec<String> = flags
                .iter()
                .take(8)
                .enumerate()
                .map(|(i, f)| format!("#{} [{}] at {:.1}s", i + 1, f["kind"].as_str().unwrap_or_default(), f["start"].as_f64().unwrap_or(0.0)))
                .collect();
            return Ok(Some(format!(
                "{} continuity flag(s): {}. Tick Accept for the fixes to apply, uncheck Preview, and click Apply Accepted Fixes.",
                flags.len(),
                list.join("; ")
            )));
        }
        let confirm: Vec<Value> = flags
            .iter()
            .take(20)
            .enumerate()
            .filter(|(i, _)| p[format!("accept.{i}")].as_bool().unwrap_or(false))
            .map(|(_, f)| json!({"id": f["id"]}))
            .collect();
        if confirm.is_empty() {
            return Ok(Some(tl!("No fix accepted; nothing applied.").into()));
        }
        let result = app.session.execute(command, json!({"confirm": confirm})).map_err(|e| e.to_string())?;
        app.ui.status = format!("Applied {} continuity fix(es) (one undo step).", result["applied"].as_u64().unwrap_or(0));
        return Ok(None);
    }
    if command == "pacing.analyze" {
        // Preview first (§26 assisted mode): summary scores + flags with evidence.
        // Applying sends only the ticked flags as explicit confirms; the engine
        // folds fixes into one grouped undo step and rolls back whole on failure.
        let preview = p["preview"].as_bool().unwrap_or(false);
        let found = app.session.execute(command, json!({"dryRun": true})).map_err(|e| e.to_string())?;
        let flags = found["flags"].as_array().cloned().unwrap_or_default();
        if flags.is_empty() {
            return Ok(Some(tl!("No pacing risks found.").into()));
        }
        if preview {
            let list: Vec<String> = flags
                .iter()
                .take(8)
                .enumerate()
                .map(|(i, f)| {
                    format!(
                        "#{} [{}] at {:.1}s ({}%)",
                        i + 1,
                        f["kind"].as_str().unwrap_or_default(),
                        f["start"].as_f64().unwrap_or(0.0),
                        (f["confidence"].as_f64().unwrap_or(0.0) * 100.0).round()
                    )
                })
                .collect();
            return Ok(Some(format!(
                "{} pacing flag(s): {}. Tick Accept for the fixes to apply, uncheck Preview, and click Apply Accepted Fixes.",
                flags.len(),
                list.join("; ")
            )));
        }
        let confirm: Vec<Value> = flags
            .iter()
            .take(20)
            .enumerate()
            .filter(|(i, _)| p[format!("accept.{i}")].as_bool().unwrap_or(false))
            .map(|(_, f)| json!({"id": f["id"]}))
            .collect();
        if confirm.is_empty() {
            return Ok(Some(tl!("No fix accepted; nothing applied.").into()));
        }
        let result = app.session.execute(command, json!({"confirm": confirm})).map_err(|e| e.to_string())?;
        app.ui.status = format!("Applied {} pacing fix(es) (one undo step).", result["applied"].as_u64().unwrap_or(0));
        return Ok(None);
    }
    if command == "transcript.removeFillers" {
        // Preview first (spec §5): list auto vs review hits without cutting; uncheck Preview
        // and click again to apply (one undo step). Review words need the explicit tick.
        let preview = p["preview"].as_bool().unwrap_or(false);
        if let Some(m) = p.as_object_mut() {
            m.remove("preview");
            if preview {
                m.insert("dryRun".into(), json!(true));
            }
        }
        let result = app.session.execute(command, p).map_err(|e| e.to_string())?;
        if preview {
            let list = |tier: &str| {
                result["hits"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|h| h["tier"] == tier)
                    .take(12)
                    .map(|h| h["text"].as_str().unwrap_or_default().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let (auto, review) = (result["auto"].as_u64().unwrap_or(0), result["review"].as_u64().unwrap_or(0));
            if auto + review == 0 {
                return Ok(Some(tl!("No filler words found.").into()));
            }
            return Ok(Some(format!(
                "{auto} to remove: {}. {review} review-only (kept unless ticked): {}. Uncheck Preview and click Remove Fillers to apply.",
                list("auto"),
                list("review")
            )));
        }
        app.ui.status =
            format!("Removed {} filler(s); {} review word(s) kept.", result["removed"].as_u64().unwrap_or(0), result["reviewKept"].as_u64().unwrap_or(0));
        return Ok(None);
    }
    if command == "transcript.findDuplicates" {
        // Preview first (spec §4): list candidates with confidence and verification flags
        // without cutting. Applying sends only the ticked candidates as explicit confirms;
        // unticked candidates are rejected and stay.
        let preview = p["preview"].as_bool().unwrap_or(false);
        let found = app.session.execute(command, json!({"dryRun": true})).map_err(|e| e.to_string())?;
        let cands = found["candidates"].as_array().cloned().unwrap_or_default();
        if cands.is_empty() {
            return Ok(Some(tl!("No repeated speech found.").into()));
        }
        if preview {
            let list: Vec<String> = cands
                .iter()
                .take(8)
                .enumerate()
                .map(|(i, c)| {
                    format!(
                        "#{} \u{201c}{}\u{201d} {}%{}{}",
                        i + 1,
                        c["first"]["text"].as_str().unwrap_or_default(),
                        (c["confidence"].as_f64().unwrap_or(0.0) * 100.0).round(),
                        if c["possiblyIntentional"] == true { " possibly-intentional" } else { "" },
                        if c["verification"]["audio"]["verified"] == true { "" } else { " audio-unverified" }
                    )
                })
                .collect();
            return Ok(Some(format!(
                "{} candidate(s): {}. Tick Accept for the ones to remove, uncheck Preview, and click Remove Accepted.",
                cands.len(),
                list.join("; ")
            )));
        }
        let force = p["force"].as_bool().unwrap_or(false);
        let confirm: Vec<Value> = cands
            .iter()
            .take(20)
            .enumerate()
            .filter(|(i, _)| p[format!("accept.{i}")].as_bool().unwrap_or(false))
            .map(|(i, c)| {
                json!({
                    "firstFrom": c["first"]["from"], "firstTo": c["first"]["to"],
                    "secondFrom": c["second"]["from"], "secondTo": c["second"]["to"],
                    "keep": if p[format!("keepFirst.{i}")].as_bool().unwrap_or(false) { "first" } else { "second" },
                    "force": force,
                })
            })
            .collect();
        if confirm.is_empty() {
            return Ok(Some(tl!("No candidate accepted; nothing removed.").into()));
        }
        let result = app.session.execute(command, json!({"confirm": confirm})).map_err(|e| e.to_string())?;
        app.ui.status = format!("Removed {} repeated passage(s).", result["accepted"].as_u64().unwrap_or(0));
        return Ok(None);
    }
    if command == "clip.parallax" {
        // Preview first (§26 assisted mode): report each layer's depth rate, travel and
        // warnings without changing anything; unchecking Preview applies (one undo step).
        let preview = p["preview"].as_bool().unwrap_or(false);
        if let Some(m) = p.as_object_mut() {
            m.remove("preview");
            if preview {
                m.insert("dryRun".into(), json!(true));
            }
        }
        let result = app.session.execute(command, p).map_err(|e| e.to_string())?;
        if preview {
            let layers = result["layers"].as_array().cloned().unwrap_or_default();
            let list: Vec<String> = layers
                .iter()
                .map(|l| {
                    format!(
                        "\u{201c}{}\u{201d} depth {:.0}% travels {:.0}px",
                        l["name"].as_str().unwrap_or_default(),
                        l["depth"].as_f64().unwrap_or(0.0) * 100.0,
                        l["travelPx"].as_f64().unwrap_or(0.0)
                    )
                })
                .collect();
            let warnings: Vec<String> = result["warnings"].as_array().into_iter().flatten().filter_map(|w| w.as_str().map(str::to_owned)).collect();
            return Ok(Some(format!(
                "{} layer(s), back to front: {}. Confidence {}%.{} Uncheck Preview and click Apply Parallax to apply.",
                layers.len(),
                list.join("; "),
                (result["confidence"].as_f64().unwrap_or(0.0) * 100.0).round(),
                if warnings.is_empty() { String::new() } else { format!(" Warnings: {}.", warnings.join(" ")) }
            )));
        }
        app.ui.status = tl!("Parallax applied (one undo step).").into();
        return Ok(None);
    }
    if command == "graphics.trackLink" {
        // Preview first (§26): report the tracked span, keyframes, lost segments and
        // confidence without changing anything; unchecking Preview links (one undo step).
        let preview = p["preview"].as_bool().unwrap_or(false);
        if let Some(m) = p.as_object_mut() {
            m.remove("preview");
            if preview {
                m.insert("dryRun".into(), json!(true));
            }
        }
        let result = app.session.execute(command, p).map_err(|e| e.to_string())?;
        if preview {
            let warnings: Vec<String> = result["warnings"].as_array().into_iter().flatten().filter_map(|w| w.as_str().map(str::to_owned)).collect();
            return Ok(Some(format!(
                "Mask \u{201c}{}\u{201d} tracked {:.1}\u{2013}{:.1}s: {} raw keyframe(s) become {} smoothed position key(s), confidence {}%.{}{} Uncheck Preview and click Link Callout to apply.",
                result["maskName"].as_str().unwrap_or_default(),
                result["span"]["start"].as_f64().unwrap_or(0.0),
                result["span"]["end"].as_f64().unwrap_or(0.0),
                result["rawKeyframes"].as_u64().unwrap_or(0),
                result["positionKeys"].as_u64().unwrap_or(0),
                (result["confidence"].as_f64().unwrap_or(0.0) * 100.0).round(),
                if result["mode"] == "existing" { " Your selected graphic clip will move." } else { " A new callout will be created." },
                if warnings.is_empty() { String::new() } else { format!(" Warnings: {}.", warnings.join(" ")) }
            )));
        }
        app.ui.status = tl!("Callout linked to the track (one undo step).").into();
        return Ok(None);
    }
    if command == "captions.kinetic" {
        // Preview first (§26): report timing coverage without changing the style;
        // unchecking Preview applies the preset/custom style (one undo step).
        let preview = p["preview"].as_bool().unwrap_or(false);
        let chosen_preset = p["preset"].as_str().unwrap_or("custom").to_string();
        if let Some(m) = p.as_object_mut() {
            m.remove("preview");
            if m.get("preset").and_then(Value::as_str) == Some("custom") {
                m.remove("preset");
            } else {
                // a preset is data: its accent/size/safe-zone win over the custom fields
                for k in ["mode", "accent", "size", "safeZone", "pill", "flagUncertain"] {
                    m.remove(k);
                }
            }
            if preview {
                m.insert("dryRun".into(), json!(true));
            }
        }
        let result = if preview {
            app.session.execute(command, p).map_err(|e| e.to_string())?
        } else {
            app.session
                .edit_group("Apply Kinetic Captions", |s| {
                    let result = s.execute(command, p)?;
                    s.execute("ai.preferences.set", json!({"preferences": {"kineticPreset": chosen_preset, "captionStyle": chosen_preset}}))?;
                    Ok(result)
                })
                .map_err(|e| e.to_string())?
        };
        if preview {
            if result["canApply"] != true {
                return Ok(Some(result["reason"].as_str().unwrap_or("Cannot apply kinetic captions.").to_string()));
            }
            return Ok(Some(format!(
                "{} mode: {} of {} block(s) will animate ({} timed words, {} uncertain, mean confidence {}%). Uncheck Preview and click Apply Kinetic Style.",
                result["mode"].as_str().unwrap_or_default(),
                result["timedBlocks"].as_u64().unwrap_or(0),
                result["captions"].as_u64().unwrap_or(0),
                result["words"].as_u64().unwrap_or(0),
                result["uncertainWords"].as_u64().unwrap_or(0),
                (result["meanConfidence"].as_f64().unwrap_or(0.0) * 100.0).round(),
            )));
        }
        app.ui.status = format!(
            "Kinetic captions applied: {} of {} block(s) animate (one undo step).",
            result["timedBlocks"].as_u64().unwrap_or(0),
            result["captions"].as_u64().unwrap_or(0)
        );
        return Ok(None);
    }
    if command == "graphics.infographic" {
        // Assemble the data rows; empty rows are skipped, entered values pass through
        // exactly. Preview builds and reports the final texts without placing anything.
        let preview = p["preview"].as_bool().unwrap_or(false);
        let kind = p["kind"].as_str().unwrap_or("counter").to_string();
        if let Some(m) = p.as_object_mut() {
            m.remove("preview");
            let mut items = Vec::new();
            if kind == "bars" {
                for i in 0..6 {
                    let label = m.remove(&format!("barLabel.{i}")).and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
                    let value = m.remove(&format!("barValue.{i}")).and_then(|v| v.as_f64()).unwrap_or(0.0);
                    if !label.trim().is_empty() {
                        items.push(json!({"label": label, "value": value}));
                    }
                }
            }
            if kind == "timeline" {
                for i in 0..5 {
                    let year = m.remove(&format!("tlYear.{i}")).and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
                    let label = m.remove(&format!("tlLabel.{i}")).and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
                    if !year.trim().is_empty() && !label.trim().is_empty() {
                        items.push(json!({"year": year, "label": label}));
                    }
                }
            }
            for i in 0..6 {
                m.remove(&format!("barLabel.{i}"));
                m.remove(&format!("barValue.{i}"));
            }
            for i in 0..5 {
                m.remove(&format!("tlYear.{i}"));
                m.remove(&format!("tlLabel.{i}"));
            }
            if !items.is_empty() {
                m.insert("items".into(), Value::Array(items));
            }
            if preview {
                m.insert("dryRun".into(), json!(true));
            }
        }
        let result = app.session.execute(command, p).map_err(|e| e.to_string())?;
        if preview {
            let texts: Vec<String> = result["finalTexts"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)).collect();
            return Ok(Some(format!(
                "{} layer(s) will be added, showing: {}. Uncheck Preview and click Add Infographic.",
                result["layers"].as_u64().unwrap_or(0),
                texts.join(" · ")
            )));
        }
        app.ui.status =
            format!("Infographic added: {} ({} layers, one undo step).", result["name"].as_str().unwrap_or_default(), result["layers"].as_u64().unwrap_or(0));
        return Ok(None);
    }
    if command == "graphics.map" {
        // Assemble pins/route from the text fields; empty fields are skipped.
        // Preview builds and reports without placing anything (§26).
        let preview = p["preview"].as_bool().unwrap_or(false);
        if let Some(m) = p.as_object_mut() {
            m.remove("preview");
            let mut pins = Vec::new();
            for key in ["pin1", "pin2"] {
                if let Some(v) = m.remove(key).and_then(|v| v.as_str().map(str::to_string)) {
                    if !v.trim().is_empty() {
                        pins.push(json!(v.trim()));
                    }
                }
            }
            if !pins.is_empty() {
                m.insert("pins".into(), Value::Array(pins));
            }
            let from = m.remove("routeFrom").and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
            let to = m.remove("routeTo").and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
            if !from.trim().is_empty() && !to.trim().is_empty() {
                m.insert("route".into(), json!({"from": from.trim(), "to": to.trim()}));
            }
            if preview {
                m.insert("dryRun".into(), json!(true));
            }
        }
        let result = app.session.execute(command, p).map_err(|e| e.to_string())?;
        if preview {
            return Ok(Some(format!(
                "{} layer(s), {} countries, highlight {}. {}. Uncheck Preview and click Add Map.",
                result["layers"].as_u64().unwrap_or(0),
                result["countriesDrawn"].as_u64().unwrap_or(0),
                result["highlight"].as_array().into_iter().flatten().filter_map(|v| v.as_str()).collect::<Vec<_>>().join(", "),
                result["modernBordersWarning"].as_str().unwrap_or_default(),
            )));
        }
        app.ui.status = format!(
            "Map added: {} ({} layers, one undo step). {}",
            result["name"].as_str().unwrap_or_default(),
            result["layers"].as_u64().unwrap_or(0),
            result["modernBordersWarning"].as_str().unwrap_or_default(),
        );
        return Ok(None);
    }
    let result = app.session.execute(command, p).map_err(|e| e.to_string())?;
    if command == "edit.find" {
        return Ok(Some(tlf!("Match {n} of {total}", n = result["index"].as_u64().unwrap_or(0) + 1, total = result["matches"].as_u64().unwrap_or(0))));
    }
    if command == "file.saveAsTemplate" {
        app.ui.status = tlf!("Saved template {path}", path = result["path"].as_str().unwrap_or_default());
    }
    if command == "clip.sceneEditDetection" {
        app.ui.status = tl!("Scene Edit Detection: analysing in the background (see Progress)").into();
    }
    Ok(None)
}

impl FormOwner for MenuForm {
    fn accept(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context, result: &ParamResult) -> Accepted {
        let fields = &result.fields;
        let mut p = serde_json::to_value(fields).unwrap_or_else(|_| json!({}));
        if self.command == "edit.find" {
            let timeline = fields.text("scope") == Some("timeline");
            p = if timeline {
                // The timeline scope shows only the text and where to look: the hidden project rows' column,
                // operator and case (kept from an earlier project Find) do not apply.
                json!({"scope": "timeline", "rows": [{"text": fields.text("row.0.text").unwrap_or_default()}], "in": fields.text("in").unwrap_or("all")})
            } else {
                let mut rows: Vec<_> = (0..2)
                    .map(|n| {
                        json!({
                            "column": fields.text(&format!("row.{n}.column")).unwrap_or("Name"),
                            "operator": fields.text(&format!("row.{n}.operator")).unwrap_or("contains"),
                            "text": fields.text(&format!("row.{n}.text")).unwrap_or_default(),
                        })
                    })
                    .collect();
                // The form shows two criteria; a saved query's further ones go back unchanged.
                rows.extend(self.carried["rows"].as_array().into_iter().flatten().skip(2).cloned());
                json!({"scope": "project", "rows": rows, "matchAll": fields.text("match") != Some("any"), "caseSensitive": fields.bool("caseSensitive").unwrap_or(false), "in": fields.text("in").unwrap_or("all")})
            };
        }
        if let Some(color) = fields.color("color") {
            p["color"] = json!(filmcraft_color::to_hex([color[0], color[1], color[2], 1.0]));
        }
        if let Some(color) = fields.color("accent") {
            p["accent"] = json!(filmcraft_color::to_hex([color[0], color[1], color[2], 1.0]));
        }
        for key in ["item", "items", "bin"] {
            if let Some(v) = self.carried.get(key) {
                p[key] = v.clone();
            }
        }
        match run(app, self.command, p) {
            Ok(Some(status)) => {
                result.remember(ctx);
                Accepted::KeepOpen(status)
            }
            Ok(None) => {
                result.remember(ctx);
                Accepted::Close
            }
            Err(e) => Accepted::Refused(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_with_a_menu_dialog_can_be_bound() {
        // graphics.infographic: `kind` and its per-kind values are genuinely required
        // engine parameters (the dialog supplies them), so it cannot be key-bound bare.
        crate::panels::clip_dialogs::tests::assert_dialog_commands_bindable(
            "menu_dialogs::meta",
            |id| meta(id).is_some(),
            &["project.matteColor", "graphics.infographic"],
        );
    }
}
