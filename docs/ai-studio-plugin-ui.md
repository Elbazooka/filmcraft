# AI Studio plugin home

The AI Studio panel opens on a plugin-style home: every AI tool as a card in
a named pack, Egyptian-dialect Arabic first (English names/descriptions are
the i18n keys; `crates/ui-egui/src/i18n/ar.tsv` carries the shaabi wording).

## Layout

- **Header** — studio name, language quick toggle (العربية/English), mode
  button (Assisted/Auto, opens Mode & preferences), refresh.
- **Search** — matches Arabic and English (letter folding: ة/ه, ي/ى,
  diacritics stripped), across names, descriptions and keywords.
- **Favourites** (star on any card) and **Recently used** (last 6 opened),
  persisted in app settings (`UiState.ai_plugins`), not the project file.
- **Packs** — collapsible (state persisted): تنضيف الكلام (clean up speech),
  الكابشن العربي (Arabic captions), الشورتس والصيغ (Shorts & formats),
  الوش والكاميرا (face & camera), الموشن والجرافيك (motion & graphics),
  الصوت والمؤثرات (voice & SFX), المخرج الذكي (smart director),
  النشر والتصدير (publish & export), إدارة المشروع (project management).
- **Cards** — icon, name, one-line description, a real state badge when the
  last refresh knows one (pending proposals, configured providers, missing
  assets), favourite star, and **افتح / Open**. In Arabic the card row
  mirrors (icon right, actions left).

## Honesty rules

- Every card opens a real existing surface: a hosted dialog, the Essential
  Graphics panel (Arabic templates), or a section of this panel (inbox,
  inspector, assets, render, providers, preferences) with a back button.
  A registry test fails if a card points at a dialog/panel that does not
  exist. There are no placeholder cards.
- Card state comes only from the panel's last refresh; before the first
  refresh, cards show no state rather than a guessed one.
- Two audio tools gained hosted dialogs with this change so their cards are
  real: **Duck under narration** (`audio.duckUnderNarration`) and **Match
  clip loudness** (`audio.matchConsistency`), both preview-first like the
  voice chain.

## Automation ids

`aiStudio.plugins.search`, `aiStudio.plugins.pack.<pack>`,
`aiStudio.plugins.open.<tool>`, `aiStudio.plugins.fav.<tool>`,
`aiStudio.plugins.back`, `aiStudio.plugins.language`,
`aiStudio.plugins.mode`. Existing section ids are unchanged.

## Limitations

- GUI is compile-verified only on the headless build device; visual check
  happens on the Windows build.
- Card icons are the existing craft icon set, not thumbnails of results.
- The rest of the interface is still not mirrored RTL as a whole (see
  `docs/arabic-ui-render.md`); the plugin home mirrors its card rows.
