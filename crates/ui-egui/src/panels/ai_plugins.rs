//! Plugin-style home for the AI Studio panel: every AI tool the studio ships
//! as a card in a named pack (category), Egyptian-dialect Arabic first, like a
//! plugin browser — search, favourites, recently used, collapsible packs.
//!
//! Honesty rule (spec §32): every card opens a real existing feature — a
//! hosted dialog (`menu_dialogs`), another panel, or a section of this panel
//! (inbox, inspector, assets, render, providers, preferences). There are no
//! placeholder cards. Card state (pending proposals, connected providers) is
//! read from the panel's last refresh, never invented; before the first
//! refresh the cards simply show no state.
//!
//! Automation ids: `aiStudio.plugins.search`, `aiStudio.plugins.pack.<pack>`,
//! `aiStudio.plugins.open.<tool>`, `aiStudio.plugins.fav.<tool>`,
//! `aiStudio.plugins.back`, `aiStudio.plugins.language`,
//! `aiStudio.plugins.mode`.

use craft::behavior::IconId;
use craft::ui::buttons::{Button, IconButton};
use craft::ui::contract::{Bind, Gap, Props as _, RowAlign, Show as _, ShowContainer as _, Sizing};
use craft::ui::display::{Badge, Divider, Icon, Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::primitives::IconSpec;
use craft::ui::style::TypeRole;
use craft::ui::text::TextField;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::FilmcraftApp;

/// A section of the AI Studio panel a card can open in place of the home view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Inbox,
    Inspector,
    Assets,
    Render,
    Providers,
    Preferences,
}

/// What a card does when opened. Every variant is a real, existing surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolAction {
    /// A hosted menu dialog, opened through the normal command route.
    Dialog(&'static str),
    /// Another dock panel, opened by its `window.panel.*` command.
    Panel(&'static str),
    /// A section of this panel.
    Section(Section),
}

/// One tool card. `name`/`desc` are English i18n keys; the Arabic catalog
/// carries the Egyptian-dialect wording.
#[derive(Clone, Copy, Debug)]
pub struct Tool {
    pub id: &'static str,
    pub pack: &'static str,
    pub icon: &'static str,
    pub name: &'static str,
    pub desc: &'static str,
    pub action: ToolAction,
    /// Extra search words (English + Arabic) beyond name/description.
    pub keywords: &'static str,
}

/// One pack (category) of tools.
#[derive(Clone, Copy, Debug)]
pub struct Pack {
    pub id: &'static str,
    pub icon: &'static str,
    pub name: &'static str,
    pub desc: &'static str,
}

pub const PACKS: &[Pack] = &[
    Pack { id: "speech", icon: "chat", name: "Clean up speech", desc: "Silence, filler words and repeated takes" },
    Pack { id: "captions", icon: "captions", name: "Arabic captions", desc: "Transcribe, style and review your captions" },
    Pack { id: "shorts", icon: "play_filled", name: "Shorts & formats", desc: "Shorts, vertical versions and alternative cuts" },
    Pack { id: "camera", icon: "camera", name: "Face & camera", desc: "Face tracking, slow zooms and emphasis punch-ins" },
    Pack { id: "motion", icon: "sparkle_filled", name: "Motion & graphics", desc: "Arabic templates, infographics and maps" },
    Pack { id: "audio", icon: "volume", name: "Voice & sound effects", desc: "Voice polish and SFX — never music" },
    Pack { id: "director", icon: "eye", name: "Smart director", desc: "Proposals, pacing and scene understanding" },
    Pack { id: "publish", icon: "export", name: "Publish & export", desc: "Thumbnails, pre-export check and render presets" },
    Pack { id: "project", icon: "folder", name: "Project management", desc: "Inbox, inspector, assets, AI providers, preferences" },
];

pub const TOOLS: &[Tool] = &[
    // ---- تنضيف الكلام
    Tool {
        id: "silence",
        pack: "speech",
        icon: "zigzag",
        name: "Remove silence",
        desc: "Cuts the long pauses out of your speech",
        action: ToolAction::Dialog("clip.removeSilence"),
        keywords: "silence pause cut سكتات صمت قص",
    },
    Tool {
        id: "fillers",
        pack: "speech",
        icon: "chat",
        name: "Remove filler words",
        desc: "Finds hesitation words and asks before removing",
        action: ToolAction::Dialog("transcript.removeFillers"),
        keywords: "filler hesitation يعني بص حشو",
    },
    Tool {
        id: "duplicates",
        pack: "speech",
        icon: "list",
        name: "Repeated speech",
        desc: "Catches repeated takes, verified by audio and text",
        action: ToolAction::Dialog("transcript.findDuplicates"),
        keywords: "duplicate repeat take مكرر تكرار إعادة",
    },
    // ---- الكابشن العربي
    Tool {
        id: "transcribe",
        pack: "captions",
        icon: "captions",
        name: "Transcribe & captions",
        desc: "Writes your speech down and builds Arabic captions",
        action: ToolAction::Dialog("sequence.transcribe"),
        keywords: "transcribe whisper speech text تفريغ كلام كابشن",
    },
    Tool {
        id: "kinetic",
        pack: "captions",
        icon: "sparkle_filled",
        name: "Kinetic captions",
        desc: "Word-by-word highlighted captions, Arabic-safe",
        action: ToolAction::Dialog("captions.kinetic"),
        keywords: "kinetic animated highlight حركي تظليل",
    },
    Tool {
        id: "caption-review",
        pack: "captions",
        icon: "search",
        name: "Review uncertain words",
        desc: "Words the recogniser was unsure about, flagged for you",
        action: ToolAction::Section(Section::Inspector),
        keywords: "uncertain review confidence مشكوك مراجعة ثقة",
    },
    // ---- الشورتس والصيغ
    Tool {
        id: "shorts",
        pack: "shorts",
        icon: "play_filled",
        name: "Shorts generator",
        desc: "Pulls self-contained 9:16 Shorts out of a long video",
        action: ToolAction::Dialog("shorts.propose"),
        keywords: "shorts reels tiktok vertical شورتس ريلز",
    },
    Tool {
        id: "formats",
        pack: "shorts",
        icon: "grid",
        name: "Multi-format versions",
        desc: "9:16, 1:1 and 4:5 versions with face tracking",
        action: ToolAction::Dialog("formats.propose"),
        keywords: "format aspect square portrait صيغ مقاسات",
    },
    Tool {
        id: "variants",
        pack: "shorts",
        icon: "sequence",
        name: "Alternative edits",
        desc: "Tight, hook-first and calm cuts of the same video",
        action: ToolAction::Dialog("variants.propose"),
        keywords: "variant alternative hook نسخ بديلة هوك",
    },
    // ---- الوش والكاميرا
    Tool {
        id: "reframe",
        pack: "camera",
        icon: "camera",
        name: "Face tracking reframe",
        desc: "Keeps the face framed when you go vertical",
        action: ToolAction::Dialog("clip.smartReframe"),
        keywords: "face track reframe crop وش تتبع تأطير",
    },
    Tool {
        id: "drift",
        pack: "camera",
        icon: "slide",
        name: "Slow zoom drift",
        desc: "Gentle zoom and pan so stills feel alive",
        action: ToolAction::Dialog("clip.cameraDrift"),
        keywords: "zoom pan ken burns drift زوم حركة صورة",
    },
    Tool {
        id: "punch-in",
        pack: "camera",
        icon: "gauge",
        name: "Punch-in on emphasis",
        desc: "Quick zoom on the moments that matter",
        action: ToolAction::Dialog("clip.punchIn"),
        keywords: "punch emphasis zoom تأكيد لحظة",
    },
    Tool {
        id: "parallax",
        pack: "camera",
        icon: "nest",
        name: "Parallax layers",
        desc: "Layers move at different speeds for depth",
        action: ToolAction::Dialog("clip.parallax"),
        keywords: "parallax depth layers بارالاكس عمق طبقات",
    },
    // ---- الموشن والجرافيك
    Tool {
        id: "templates",
        pack: "motion",
        icon: "folder",
        name: "Arabic templates",
        desc: "Lower thirds, titles and quote cards, right-to-left",
        action: ToolAction::Panel("window.panel.EssentialGraphics"),
        keywords: "template title lower third quote قوالب عنوان اقتباس",
    },
    Tool {
        id: "infographic",
        pack: "motion",
        icon: "adjustments",
        name: "Infographics",
        desc: "Counters, bars, timelines and percentage rings",
        action: ToolAction::Dialog("graphics.infographic"),
        keywords: "chart counter bars timeline ring إنفوجرافيك أرقام",
    },
    Tool {
        id: "map",
        pack: "motion",
        icon: "globe",
        name: "Maps",
        desc: "Offline maps with Arabic labels and pins",
        action: ToolAction::Dialog("graphics.map"),
        keywords: "map place city route خريطة مكان مدينة",
    },
    Tool {
        id: "track-link",
        pack: "motion",
        icon: "link",
        name: "Tracked callouts",
        desc: "A label that follows the tracked subject",
        action: ToolAction::Dialog("graphics.trackLink"),
        keywords: "callout label track pin تعليق تتبع",
    },
    // ---- الصوت والمؤثرات
    Tool {
        id: "voice-chain",
        pack: "audio",
        icon: "volume",
        name: "Voice polish",
        desc: "Measured cleanup and YouTube loudness in one click",
        action: ToolAction::Dialog("audio.voiceChain"),
        keywords: "voice clean noise loudness تنقية صوت ضوضاء",
    },
    Tool {
        id: "duck",
        pack: "audio",
        icon: "slide",
        name: "Duck under narration",
        desc: "Effects dip automatically under your voice",
        action: ToolAction::Dialog("audio.duckUnderNarration"),
        keywords: "duck volume under narration خفض تحت الكلام",
    },
    Tool {
        id: "match-loudness",
        pack: "audio",
        icon: "gauge",
        name: "Match clip loudness",
        desc: "Every clip at the same level, outliers flagged",
        action: ToolAction::Dialog("audio.matchConsistency"),
        keywords: "loudness match level consistency توحيد مستوى",
    },
    Tool {
        id: "sfx",
        pack: "audio",
        icon: "bell",
        name: "Sound effects",
        desc: "Scene beds, whoosh, riser and echo — never music",
        action: ToolAction::Dialog("sfx.propose"),
        keywords: "sfx whoosh riser hit echo ambience مؤثرات صدى",
    },
    // ---- المخرج الذكي
    Tool {
        id: "director",
        pack: "director",
        icon: "eye",
        name: "Director proposals",
        desc: "Graphics, maps and zooms proposed from your words",
        action: ToolAction::Dialog("director.propose"),
        keywords: "director propose suggest مخرج اقتراحات",
    },
    Tool {
        id: "ai-director",
        pack: "director",
        icon: "sparkle_filled",
        name: "AI director",
        desc: "A language model reads the story and proposes edits",
        action: ToolAction::Section(Section::Providers),
        keywords: "ai llm model gemini groq نموذج ذكاء",
    },
    Tool {
        id: "scene-analysis",
        pack: "director",
        icon: "list",
        name: "Scene analysis",
        desc: "A measured report for every scene",
        action: ToolAction::Dialog("scene.analyze"),
        keywords: "scene report shot analysis مشاهد تقرير",
    },
    Tool {
        id: "pacing",
        pack: "director",
        icon: "stopwatch",
        name: "Pacing & retention",
        desc: "Where viewers may leave, with a fix for each spot",
        action: ToolAction::Dialog("pacing.analyze"),
        keywords: "pacing retention hook slow إيقاع احتفاظ",
    },
    Tool {
        id: "continuity",
        pack: "director",
        icon: "check",
        name: "Continuity check",
        desc: "Level jumps, gaps and mismatches, with evidence",
        action: ToolAction::Dialog("continuity.check"),
        keywords: "continuity gap jump mismatch استمرارية فجوات",
    },
    // ---- النشر والتصدير
    Tool {
        id: "thumbnail",
        pack: "publish",
        icon: "camera",
        name: "Thumbnail maker",
        desc: "Best frames scored, Arabic headline, PNG export",
        action: ToolAction::Dialog("thumbnail.propose"),
        keywords: "thumbnail cover frame headline ثمبنيل صورة مصغرة",
    },
    Tool {
        id: "preflight",
        pack: "publish",
        icon: "check",
        name: "Pre-export check",
        desc: "Music guard, missing media and loudness before export",
        action: ToolAction::Dialog("export.preflight"),
        keywords: "preflight check export warning فحص تصدير",
    },
    Tool {
        id: "render",
        pack: "publish",
        icon: "export",
        name: "Export presets & queue",
        desc: "YouTube, Shorts and Reels presets at −14 LUFS",
        action: ToolAction::Section(Section::Render),
        keywords: "export render preset queue youtube تصدير رندر",
    },
    // ---- إدارة المشروع
    Tool {
        id: "inbox",
        pack: "project",
        icon: "list",
        name: "Proposal inbox",
        desc: "Every engine's proposals in one place, accept or reject",
        action: ToolAction::Section(Section::Inbox),
        keywords: "inbox proposals accept reject صندوق اقتراحات",
    },
    Tool {
        id: "inspector",
        pack: "project",
        icon: "search",
        name: "Inspector",
        desc: "Clip or sequence state at a glance",
        action: ToolAction::Section(Section::Inspector),
        keywords: "inspector state check مفتش حالة",
    },
    Tool {
        id: "assets",
        pack: "project",
        icon: "folder",
        name: "Media assets",
        desc: "Usage, missing files, duplicates and provenance",
        action: ToolAction::Section(Section::Assets),
        keywords: "assets media missing duplicate أصول ملفات",
    },
    Tool {
        id: "providers",
        pack: "project",
        icon: "settings",
        name: "AI providers",
        desc: "Your free Gemini, Groq, OpenRouter or Ollama key",
        action: ToolAction::Section(Section::Providers),
        keywords: "provider api key gemini groq openrouter ollama مفتاح",
    },
    Tool {
        id: "preferences",
        pack: "project",
        icon: "wrench",
        name: "Mode & preferences",
        desc: "Assisted or auto, thresholds and project memory",
        action: ToolAction::Section(Section::Preferences),
        keywords: "mode auto assisted threshold preferences وضع تفضيلات",
    },
];

pub fn tool(id: &str) -> Option<&'static Tool> {
    TOOLS.iter().find(|t| t.id == id)
}

pub fn pack_tools(pack: &str) -> Vec<&'static Tool> {
    TOOLS.iter().filter(|t| t.pack == pack).collect()
}

/// Persisted plugin-home preferences (app settings, not the project file):
/// favourite tool ids, most-recently opened tool ids, collapsed pack ids.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub favourites: Vec<String>,
    pub recent: Vec<String>,
    pub collapsed_packs: Vec<String>,
}

impl Prefs {
    pub fn is_favourite(&self, id: &str) -> bool {
        self.favourites.iter().any(|f| f == id)
    }

    pub fn toggle_favourite(&mut self, id: &str) {
        if let Some(at) = self.favourites.iter().position(|f| f == id) {
            self.favourites.remove(at);
        } else if tool(id).is_some() {
            self.favourites.push(id.to_string());
        }
    }

    /// Records an opened tool at the front of the recent list (max 6, no dupes).
    pub fn record_open(&mut self, id: &str) {
        if tool(id).is_none() {
            return;
        }
        self.recent.retain(|r| r != id);
        self.recent.insert(0, id.to_string());
        self.recent.truncate(6);
    }

    pub fn pack_collapsed(&self, pack: &str) -> bool {
        self.collapsed_packs.iter().any(|p| p == pack)
    }

    pub fn toggle_pack(&mut self, pack: &str) {
        if let Some(at) = self.collapsed_packs.iter().position(|p| p == pack) {
            self.collapsed_packs.remove(at);
        } else {
            self.collapsed_packs.push(pack.to_string());
        }
    }
}

/// Normalises for search: lowercase, Arabic letter folding (ة/ه, ي/ى, إ/ا…)
/// and diacritic stripping, so «سكتات» and «sktat»-style queries both match.
pub fn normalize(text: &str) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\u{064b}'..='\u{0652}' | '\u{0670}' | '\u{0640}' => None,
            'أ' | 'إ' | 'آ' => Some('ا'),
            'ة' => Some('ه'),
            'ى' => Some('ي'),
            'ؤ' => Some('و'),
            'ئ' => Some('ي'),
            other => Some(other),
        })
        .collect::<String>()
        .to_lowercase()
}

/// Does `query` match this tool in either language? Matches the English name
/// and description, their Arabic translations, and the keyword list.
pub fn matches(tool: &Tool, query: &str) -> bool {
    let query = normalize(query.trim());
    if query.is_empty() {
        return true;
    }
    let haystack = normalize(&format!("{} {} {} {} {}", tool.name, tool.desc, crate::i18n::t(tool.name), crate::i18n::t(tool.desc), tool.keywords,));
    // Arabic definite article: «السكتات» should match a keyword «سكتات».
    query.split_whitespace().all(|word| haystack.contains(word) || word.strip_prefix("ال").is_some_and(|bare| haystack.contains(bare)))
}

/// Real state shown on a card, from the panel's last refresh only.
fn card_state(app: &FilmcraftApp, tool: &Tool) -> Option<String> {
    match tool.id {
        "inbox" => {
            let inbox = app.ui.ai_studio.inbox.as_ref()?;
            let count = inbox["count"].as_u64().unwrap_or(0);
            (count > 0).then(|| format!("{count} {}", tl!("pending")))
        }
        "providers" | "ai-director" => {
            let providers = app.ui.ai_studio.providers.as_ref()?;
            let configured = providers["providers"].as_array().map_or(0, |a| a.len());
            Some(if configured > 0 { format!("{configured} {}", tl!("configured")) } else { tl!("no key yet").to_string() })
        }
        "assets" => {
            let assets = app.ui.ai_studio.assets.as_ref()?;
            let missing = assets["summary"]["missing"].as_u64().unwrap_or(0);
            (missing > 0).then(|| format!("{missing} {}", tl!("missing")))
        }
        _ => None,
    }
}

/// Opens a tool: records it as recent, then routes to its dialog, panel or
/// section. Returns the section to show, when the tool is a section card.
pub fn open_tool(app: &mut FilmcraftApp, ctx: &egui::Context, tool: &Tool) -> Option<Section> {
    app.ui.ai_plugins.record_open(tool.id);
    match tool.action {
        ToolAction::Dialog(command) | ToolAction::Panel(command) => {
            if let Err(e) = crate::menus::invoke(app, ctx, command, json!({})) {
                app.ui.ai_studio.status = e;
            }
            None
        }
        ToolAction::Section(section) => Some(section),
    }
}

fn rtl() -> bool {
    crate::i18n::is_rtl()
}

/// One tool card: icon, name, one-line description, real state badge,
/// favourite star and an Open button. In RTL the row mirrors (icon at the
/// right, actions at the left).
fn card(app: &mut FilmcraftApp, ui: &mut egui::Ui, tool: &Tool) -> Option<Section> {
    let mut opened = None;
    let favourite = app.ui.ai_plugins.is_favourite(tool.id);
    let state = card_state(app, tool);
    let name = crate::i18n::t(tool.name).to_string();
    let desc = crate::i18n::t(tool.desc).to_string();
    let mut row = Row::new().fill_width().gap(Gap::CardRow);
    if rtl() {
        row = row.align(RowAlign::End);
    }
    row.show(ui, |ui, _| {
        let icon = |ui: &mut egui::Ui| {
            Icon::new(IconSpec::svg(IconId::new(tool.icon))).label(name.clone()).show(ui);
        };
        let texts = |ui: &mut egui::Ui| {
            Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
                Row::new().gap(Gap::Tight).show(ui, |ui, _| {
                    Text::new(name.clone()).role(TypeRole::Title).show(ui);
                    if let Some(state) = &state {
                        Badge::new(state.clone()).show(ui);
                    }
                });
                Text::new(desc.clone()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
            });
        };
        let actions = |app: &mut FilmcraftApp, ui: &mut egui::Ui, opened: &mut Option<Section>| {
            let star = if favourite { "star_filled" } else { "star" };
            let star_label = if favourite { tl!("Remove from favourites") } else { tl!("Add to favourites") };
            if IconButton::new(IconId::new(star))
                .label(star_label)
                .tooltip(star_label)
                .automation_key(format!("aiStudio.plugins.fav.{}", tool.id))
                .show(ui)
                .clicked()
            {
                app.ui.ai_plugins.toggle_favourite(tool.id);
            }
            if Button::new(tl!("Open")).automation_key(format!("aiStudio.plugins.open.{}", tool.id)).show(ui).clicked() {
                *opened = open_tool(app, ui.ctx(), tool);
            }
        };
        if rtl() {
            actions(app, ui, &mut opened);
            texts(ui);
            icon(ui);
        } else {
            icon(ui);
            texts(ui);
            actions(app, ui, &mut opened);
        }
    });
    opened
}

/// The plugin home: header, search, favourites, recently used, then the packs.
/// Returns the section to show when a section card is opened.
pub fn home(app: &mut FilmcraftApp, ui: &mut egui::Ui) -> Option<Section> {
    let mut opened = None;
    // ---- header: studio name + language/mode quick toggles
    Row::new().fill_width().gap(Gap::CardRow).show(ui, |ui, _| {
        Icon::new(IconSpec::svg(IconId::new("sparkle_filled"))).label(tl!("AI Studio")).show(ui);
        Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
            Text::new(tl!("AI Studio")).role(TypeRole::Heading).show(ui);
            Text::new(tl!("Every AI tool in one place, pack by pack. Nothing applies without your accept."))
                .role(TypeRole::Caption)
                .shade(Shade::Muted)
                .show(ui);
        });
    });
    Row::new().wrap(true).gap(Gap::Tight).show(ui, |ui, _| {
        let (lang_label, lang_cmd) = if rtl() { ("English", "app.language.english") } else { ("العربية", "app.language.arabic") };
        if Button::new(lang_label).automation_key("aiStudio.plugins.language").show(ui).clicked() {
            let ctx = ui.ctx().clone();
            if let Err(e) = crate::menus::invoke(app, &ctx, lang_cmd, json!({})) {
                app.ui.ai_studio.status = e;
            }
        }
        let mode = app.ui.ai_studio.draft.mode.clone();
        let mode_label = if mode == "auto" { tl!("Mode: Auto") } else { tl!("Mode: Assisted") };
        if Button::new(mode_label).automation_key("aiStudio.plugins.mode").show(ui).clicked() {
            opened = Some(Section::Preferences);
        }
        if Button::new(tl!("Refresh proposals and inspector")).automation_key("aiStudio.refresh").show(ui).clicked() {
            super::ai_studio::refresh_all(app);
        }
    });
    if !app.ui.ai_studio.status.is_empty() {
        Text::new(app.ui.ai_studio.status.clone()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
    }

    // ---- search (Arabic + English)
    let mut search = app.ui.ai_studio.plugin_search.clone();
    TextField::new(tl!("Search tools"), Bind::bound(&mut search))
        .placeholder(tl!("Search tools…"))
        .sizing(Sizing::FillWidth)
        .automation_key("aiStudio.plugins.search")
        .show(ui);
    app.ui.ai_studio.plugin_search = search.clone();
    let searching = !search.trim().is_empty();

    // ---- favourites + recently used (hidden while searching)
    if !searching {
        let favourites: Vec<&Tool> = app.ui.ai_plugins.favourites.iter().filter_map(|id| tool(id)).collect();
        if !favourites.is_empty() {
            pack_heading(ui, "star_filled", tl!("Favourites"), None);
            for tool in favourites {
                if let Some(section) = card(app, ui, tool) {
                    opened = Some(section);
                }
            }
            Divider::horizontal().show(ui);
        }
        let recent: Vec<&Tool> = app.ui.ai_plugins.recent.iter().filter_map(|id| tool(id)).collect();
        if !recent.is_empty() {
            pack_heading(ui, "stopwatch", tl!("Recently used"), None);
            for tool in recent {
                if let Some(section) = card(app, ui, tool) {
                    opened = Some(section);
                }
            }
            Divider::horizontal().show(ui);
        }
    }

    // ---- packs
    let mut any_match = false;
    for pack in PACKS {
        let tools: Vec<&Tool> = pack_tools(pack.id).into_iter().filter(|t| matches(t, &search)).collect();
        if tools.is_empty() {
            continue;
        }
        any_match = true;
        let collapsed = !searching && app.ui.ai_plugins.pack_collapsed(pack.id);
        let chevron = if collapsed { "chevron_right" } else { "chevron_left" };
        Row::new().fill_width().gap(Gap::Tight).show(ui, |ui, _| {
            Icon::new(IconSpec::svg(IconId::new(pack.icon))).label(crate::i18n::t(pack.name)).show(ui);
            Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
                Text::new(crate::i18n::t(pack.name)).role(TypeRole::Heading).show(ui);
                Text::new(crate::i18n::t(pack.desc)).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
            });
            if IconButton::new(IconId::new(chevron))
                .label(if collapsed { tl!("Expand pack") } else { tl!("Collapse pack") })
                .tooltip(if collapsed { tl!("Expand pack") } else { tl!("Collapse pack") })
                .automation_key(format!("aiStudio.plugins.pack.{}", pack.id))
                .show(ui)
                .clicked()
            {
                app.ui.ai_plugins.toggle_pack(pack.id);
            }
        });
        if !collapsed {
            for tool in tools {
                if let Some(section) = card(app, ui, tool) {
                    opened = Some(section);
                }
            }
        }
        Divider::horizontal().show(ui);
    }
    if searching && !any_match {
        Text::new(tl!("No tool matches that search.")).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
    }
    opened
}

fn pack_heading(ui: &mut egui::Ui, icon: &'static str, title: &str, _unused: Option<()>) {
    Row::new().gap(Gap::Tight).show(ui, |ui, _| {
        Icon::new(IconSpec::svg(IconId::new(icon))).label(title.to_string()).show(ui);
        Text::new(title.to_string()).role(TypeRole::Heading).show(ui);
    });
}

#[cfg(test)]
mod tests;
