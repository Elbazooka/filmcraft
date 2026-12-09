# Arabic RTL UI v1 (§30) + Render presets & queue (§27)

## Arabic interface (§30)

- **Language setting.** Edit ▸ Language ▸ العربية and Settings ▸ General ▸ Interface
  Language (`general.interfaceLanguage` = `ar`) switch the interface and persist in app
  settings, exactly like every other language. `app.language.arabic` works over the
  control channel. The AI Studio panel also stores a per-project preference
  (`settings.aiStudio.preferences.interfaceLanguage`: `system` | `en` | `ar`, via
  `ai.preferences.set`); saving `en`/`ar` there also switches the app language.
- **Catalog.** `crates/ui-egui/src/i18n/ar.tsv` (~400 entries) covers, honestly and
  only: the AI Studio panel, every AI dialog (silence, smart reframe, camera drift,
  punch-in, parallax, track link, filler removal, duplicate speech, kinetic captions,
  infographics, maps, director, Shorts, pacing, voice chain, SFX, multi-format,
  alternative edits, asset manager, pre-export check), the top-level menus
  (File/Edit/Clip/Sequence/Markers/Graphics/View/Window/Help) and the labels the test
  suite requires in every catalog. **Everything else falls back to English** — the rest
  of the interface (timeline, effects, export mode, settings pages, engine messages)
  is not translated yet. Coverage grows by adding rows; `cargo xtask i18n-report`
  lists what Arabic still lacks.
- **RTL.** Arabic text is shaped by the interface fonts (Arabic fallback faces; if no
  installed font can draw Arabic the switch is refused with a status message, like
  Japanese/Chinese). The AI Studio panel right-aligns its text rows when Arabic is
  shown (`i18n::is_rtl`). **The interface as a whole is not mirrored right-to-left**
  — menus, dialogs and panels keep their left-to-right layout; full mirroring is
  future work in the craft-ui layer, not faked here.
- **Numbers/dates** keep Western digits in technical fields (timecode, LUFS, dB);
  Arabic-Indic digits remain a caption/infographic choice, as before.

## Render presets (§27)

Built-in presets (`crates/export/src/presets.rs`), all H.264/AAC 320 kbps at the
sequence frame rate unless noted, loudness normalized to **−14 LUFS, −1 dBTP**:

| Preset | Size | Bitrate |
|---|---|---|
| YouTube 1080p Full HD | 1920×1080 (fit) | 16 Mbps VBR |
| YouTube 2160p 4K Ultra HD | 3840×2160 (fit) | 45 Mbps VBR |
| YouTube Shorts / Instagram Reels | 1080×1920 (fill) | 12 / 8 Mbps |
| Facebook Reels / TikTok | 1080×1920 (fill) | 10 Mbps |
| Square 1080×1080 | 1:1 (fill) | 10 Mbps |
| Portrait 1080×1350 | 4:5 (fill) | 10 Mbps |
| Waveform Audio 48 kHz 24-bit | WAV PCM | — |
| MP3 48 kHz 320 kbps | MP3 | 320 kbps |

The export queue already existed (`export.queue.add/list/start/stop/cancel/retry/
remove/move/clear`: multiple sequences and ranges per add, progress + ETA, cancel,
failure reporting with the reached fraction, output paths, background jobs). The AI
Studio panel's Render section queues the active sequence with a chosen preset.
Proxy media: items can carry a proxy and export always renders full-resolution
media; there is still no one-click proxy generation workflow — documented, not faked.
GPU/hardware encoding stays the existing `hardwareEncoding` setting.

## Pre-export check (§32)

`export.preflight` (Sequence menu ▸ Pre-Export Check, AI Studio Render section, and
the command) reports, read-only, for a sequence + preset:

- **Critical** — clips explicitly typed Music (no-music guard). These **block**
  `export.queue.add` and `export.quick` until the caller passes
  `acknowledgeWarnings: true` (the panel's acknowledge switch, never pre-ticked).
- **Warnings** (never block, never silent; they ride along in the queue result):
  name/track music heuristics, missing/offline media the sequence uses, uncertain
  caption words, loudness normalization off or targeted away from −14 LUFS.
- **Loudness measured** on request (`measureLoudness: true`): source audio of the
  sequence's clips decoded and measured per clip (bounded; clip gain/effects
  excluded — it is not the rendered mix, and says so).

Music detection is by Essential Sound type, track name and clip/item name
heuristics — not audio classification; an untyped, innocuously named music clip
will not be caught.
