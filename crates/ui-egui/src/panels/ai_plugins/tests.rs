use super::*;

/// No fake cards (spec §32): every dialog card maps to a hosted dialog the
/// menu route knows, every panel card to a real dock panel, ids are unique,
/// and every pack has tools.
#[test]
fn registry_maps_every_card_to_a_real_surface() {
    let mut ids = std::collections::HashSet::new();
    for tool in TOOLS {
        assert!(ids.insert(tool.id), "duplicate tool id {}", tool.id);
        assert!(PACKS.iter().any(|p| p.id == tool.pack), "{}: unknown pack {}", tool.id, tool.pack);
        match tool.action {
            ToolAction::Dialog(command) => {
                assert!(super::super::menu_dialogs::meta(command).is_some(), "{}: no hosted dialog for {command}", tool.id);
            }
            ToolAction::Panel(command) => {
                let name = command.strip_prefix("window.panel.").unwrap_or_else(|| panic!("{}: panel command {command}", tool.id));
                assert!(crate::dock::PanelKind::from_name(name).is_some(), "{}: unknown panel {name}", tool.id);
            }
            ToolAction::Section(_) => {}
        }
    }
    for pack in PACKS {
        assert!(!pack_tools(pack.id).is_empty(), "pack {} is empty", pack.id);
    }
}

/// Every pack/tool name and description has an Egyptian-dialect Arabic entry.
#[test]
fn arabic_catalog_covers_every_card() {
    let ar = crate::i18n::code_lang("ar").expect("Arabic is offered");
    let mut keys: Vec<&str> = Vec::new();
    for pack in PACKS {
        keys.push(pack.name);
        keys.push(pack.desc);
    }
    for tool in TOOLS {
        keys.push(tool.name);
        keys.push(tool.desc);
    }
    for key in keys {
        let shown = crate::i18n::I18N.get(ar, "", key).unwrap_or_else(|| panic!("ar: missing {key:?}"));
        assert!(!shown.is_empty() && shown != key, "ar: {key:?} is translated");
    }
}

#[test]
fn search_matches_arabic_and_english() {
    let silence = tool("silence").expect("silence tool");
    assert!(matches(silence, "silence"));
    assert!(matches(silence, "سكتات"));
    assert!(matches(silence, "قص السكتات"));
    assert!(!matches(silence, "thumbnail"));
    let shorts = tool("shorts").expect("shorts tool");
    assert!(matches(shorts, "شورتس"));
    assert!(matches(shorts, "SHORTS"));
    assert!(matches(shorts, ""));
    // Arabic folding: ة/ه and diacritics do not block a match.
    assert_eq!(normalize("السَّكْتَات"), normalize("السكتات"));
    assert_eq!(normalize("مدرسة"), normalize("مدرسه"));
}

#[test]
fn prefs_favourites_recent_and_collapsed_persist() {
    let mut prefs = Prefs::default();
    prefs.toggle_favourite("shorts");
    prefs.toggle_favourite("sfx");
    prefs.toggle_favourite("shorts");
    assert_eq!(prefs.favourites, ["sfx"]);
    prefs.toggle_favourite("no-such-tool");
    assert_eq!(prefs.favourites, ["sfx"], "unknown tools cannot be favourited");

    for id in ["silence", "shorts", "silence", "sfx", "map", "duck", "render", "inbox"] {
        prefs.record_open(id);
    }
    assert_eq!(prefs.recent, ["inbox", "render", "duck", "map", "sfx", "silence"], "recent is newest-first, deduped, capped at 6");
    prefs.record_open("no-such-tool");
    assert_eq!(prefs.recent.len(), 6);

    assert!(!prefs.pack_collapsed("audio"));
    prefs.toggle_pack("audio");
    assert!(prefs.pack_collapsed("audio"));
    prefs.toggle_pack("audio");
    assert!(!prefs.pack_collapsed("audio"));

    let json = serde_json::to_string(&prefs).expect("prefs serialise");
    let back: Prefs = serde_json::from_str(&json).expect("prefs deserialise");
    assert_eq!(back.favourites, prefs.favourites);
    assert_eq!(back.recent, prefs.recent);
    assert_eq!(back.collapsed_packs, prefs.collapsed_packs);
    // Older saved state without the field loads as empty prefs.
    let empty: Prefs = serde_json::from_str("{}").expect("empty prefs load");
    assert!(empty.favourites.is_empty() && empty.recent.is_empty());
}
