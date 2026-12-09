# Multi-format, alternative edits, asset manager (spec §19 / §17 / §20)

Rule-based v1 over measured project state, like the director and the Shorts
generator: no language model, no invented numbers, confidence capped at 0.97
(§29), assisted mode only (§26). Preview with `dryRun: true`, then generate
accepted entries via `confirm`. Generated sequences are always **new
independent sequences**; the source sequence is never modified and stays the
active sequence (generated sequences open in tabs). A confirm batch folds into
**one grouped undo step** and rolls back whole on failure.

**No music ever (§32).** If the no-music guard flags clips in the source
sequence, format/variant generation is refused with the clips named — a copy
must not propagate music into new sequences. In the proposal inbox
(`ai.proposals.list`, sources `formats` and `variants`) the same proposals are
sequence-wide, so the guard excludes them there too. Detection is Essential
Sound type / track / name heuristics, not audio classification.

## §19 Multi-format repurposing — `formats.propose`

Sequence ▸ Multi-Format Repurposing… (9:16 starts ticked in the dialog as the
common output size — an explicit size choice, not an AI accept; untick freely.
Inbox accepts are never pre-ticked.)

| Format | Size | Captions | Face-tracking keep-out |
| --- | --- | --- | --- |
| 9:16 Shorts/Reels/TikTok | 1080×1920 | `shorts-highlight`, Shorts safe zone | bottom 22%, right 12% |
| 4:5 portrait feed | 1080×1350 | `arabic-highlight`, margin 14% | bottom 15% |
| 1:1 square feed | 1080×1080 | `arabic-highlight`, margin 14% | bottom 12% |
| 16:9 YouTube | 1920×1080 | existing style kept | — |

Per generated sequence: presenter clips get Smart Reframe face tracking for
the target aspect, with an honest centre-crop fallback (warning stated) when
no face track is found or the model is unavailable; stills centre-crop to
cover; nested/graphic clips are re-anchored proportionally (static value and
keyframes), clamped out of the 9:16 occlusion zones, and flagged unreframed;
caption tracks move to the format safe zone/kinetic preset (captions without
word timings are counted in a warning — they will not animate); SFX/ambience
tracks copy as-is. The preview reports presenter/still/unreframed counts,
caption state, warnings and a heuristic confidence (lower when many clips
cannot be reframed). Generating the aspect the source already has makes an
independent copy and says so.

## §17 Alternative edits — `variants.propose`

Sequence ▸ Alternative Edits… Three strategies, each with measured planned
changes in the preview and a measured diff summary after generation:

- **Tight** (fast-paced cleanup): auto-tier hesitation fillers removed,
  review-tier words kept (meaningful words are never auto-deleted), long
  pauses (>1.2 s) tightened to 0.15 s. Unavailable when nothing is measured.
- **Hook-first** (storytelling): the strongest complete-thought segment
  (Shorts scoring) moves to the front; everything before it follows; the rest
  keeps its absolute times, so duration is unchanged. The hook is verbatim.
  Reordering changes narrative order — the preview, result and inbox all flag
  it for meaning/context review before publishing (§32). Items/captions
  spanning a boundary are split; transitions crossing a boundary are dropped
  and counted in warnings. Unavailable without a transcript, without a scored
  segment, or when the strongest segment already opens the video.
- **Calm** (minimal/documentary): slow camera drift (4% zoom) on still clips
  without existing animated motion, SFX/ambience clips lowered 6 dB, no
  punch-ins added, narration/captions/edit points untouched. Unavailable when
  there is nothing for a calm pass to change.

Cinematic colour-pass variants are **not** faked here; colour work stays in
the existing Lumetri toolset (§15).

## §20 Smart media asset manager — `assets.list`

File ▸ Media Asset Manager…, plus a summary section in the AI Studio panel.
Read-only inventory of every project item:

- **Type**: video / audio / image / `sfx` (synthesized) / synthetic / graphic /
  sequence / subclip / adjustment / script.
- **Usage**: sequences and clip counts per asset, subclip references, unused
  flag.
- **Status**: online / missing / unreadable / offline / generated / project
  (via the existing `media.status` machinery).
- **Duplicates**: same file path or same recorded identity (size +
  fingerprint); `duplicateOf` points at the first copy.
- **Provenance/licence**: `synthesized/original` for FilmCraft's procedural
  SFX, `generated` for generator media, `project-created`, or
  `user-provided (licence not recorded — verify before publishing)`. A licence
  is never invented.
- **Music guard**: assets used with Essential Sound type Music, or with
  music-token names, are flagged (§32 heuristics).
- **Search**: `query` matches name/path; `type` and `unusedOnly` filter.
  Semantic search over asset content is a future provider/GPU decision, not
  included.

Relinking missing media stays with the existing `media.relink` /
`media.autoRelink` commands (Link Media dialog); the inventory points at them
instead of duplicating them.

## Proposal inbox integration

`formats` and `variants` are inbox sources (operations `multiFormat` and
`alternativeEdit`). They have **no default auto threshold**, so they are never
auto-accepted unless the user sets a threshold in the AI Studio panel
(Assisted remains the default). Unavailable variants are not proposals.
Backbone apply runs formats/variants before Shorts generation, because they
copy the active source sequence.
