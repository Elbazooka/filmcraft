# AI Studio proposal backbone

Spec §24 (inspector), §25 (project memory/preferences), §26 (Auto vs
Assisted modes), §29 (quality/confidence) and §32 (production rules).

The backbone is an **adapter layer, not a rewrite**. The director, Shorts,
pacing, SFX, silence, filler and duplicate engines keep their own commands
and dialogs. The backbone runs their preview modes, normalises every result
into one proposal shape for a single inbox (the **AI Studio** panel, Window
menu / All Panels workspace), and applies accepted proposals through the
owning engine's confirm path as **one grouped undo step** for the batch,
rolled back whole if any part fails.

## Commands

| Command | What it does |
|---|---|
| `ai.proposals.list` | Aggregate pending proposals from the engines (`sources` subset optional). Read-only. |
| `ai.proposals.apply` | Apply explicitly accepted proposal ids. Unknown, rejected or music-excluded ids refuse the whole batch before anything changes. |
| `ai.proposals.applyAuto` | In Auto mode, apply proposals at/above the user's per-operation thresholds. In Assisted mode, applies nothing and says why. |
| `ai.proposals.reject` / `ai.proposals.clearRejected` | Session-only rejected ids (not stored in the project file). |
| `ai.musicGuard.check` | List audio clips flagged by the no-music guard. |
| `ai.inspector` | Read-only AI state of the selected clip (or sequence): transcript confidence, pacing flags, pending proposals touching it, audio analysis, rule violations. |
| `ai.preferences.get` / `.set` / `.reset` | View, edit and reset mode, thresholds and last-used dialog preferences. Undoable. |

Every proposal carries: namespaced `id` (`director:…`, `sfx:…`, …),
`sourceEngine`, `kind`, `operation`, time range (seconds and ticks),
`evidence` (the exact quote/measurement), `confidence` (**capped at 0.97**,
§29 — nothing claims 100%), `reasons`, `payloadCommand` + `payload` (the
confirm entry handed to the owning engine; the backbone only ever dispatches
known engine commands, never an arbitrary payload command), `risk`
(low/medium/high), `touchesClips`, and an `auto` decision with its reason.

Batch-shaped engines stay honest about their shape: silence cuts for the
selected clip(s) are one batch proposal, and auto-tier hesitation fillers are
one batch proposal, because the owning commands apply those tiers at once.
Review-tier fillers and duplicate candidates are individual proposals.

Accepted proposals from more than one **ripple family** (pacing ripple
fixes, duplicates, fillers, silence) cannot apply in one batch — each ripple
shifts the others' word indices and times — so the backbone refuses with an
explanation (manual apply) or applies the strongest family and defers the
rest (auto apply). Refresh between batches.

## Modes (§26)

- **Assisted (default):** nothing applies without an explicit accept.
  Accept switches are never pre-ticked.
- **Auto:** proposals auto-accept only at/above the user's per-operation
  threshold (`silenceCut`, `director`, `shorts`, `pacingFix`, `sfx`;
  defaults 0.90, Shorts never). A threshold of `null` means never.
- **Hard floor (§32):** deleting spoken words — duplicate speech, filler
  words (auto and review tier), and any pacing fix that removes fillers or
  duplicates — can **never** be auto-applied, whatever mode or threshold is
  stored. Thresholds for those operations are shown for transparency and
  never honoured. Shorts cleanup (which removes fillers inside the generated
  Short) is likewise never enabled by the backbone; only an explicit human
  accept entry may switch it on.

Mode and thresholds persist in the project file.

## No-music guard (§32)

No music ever; SFX/ambience only. Any audio clip in the active sequence that
looks like music is flagged in the inbox and inspector, and proposals
touching it (overlapping range, referencing the clip, or sequence-wide
fixes) are **excluded** from the inbox and cannot be applied or auto-applied.

Detection is by heuristics only, stated plainly:

- Essential Sound type is **Music**, or
- the track name, clip name or source item name contains a music token
  (`music`, `soundtrack`, `score`, `bgm`, `song`, `موسيقى`, `أغنية`, `لحن`, …;
  whole-token match, so “musical chairs dialogue” is not flagged).

This is **not audio classification**: an untyped, innocuously named music
clip will not be caught. Rename/retype it, or remove it, and refresh.

## Project memory (§25)

Stored in the project file under `settings.aiStudio`, viewable/editable/
resettable in the AI Studio panel and via `ai.preferences.*`:

- mode and per-operation auto thresholds;
- caption style, SFX intensity, silence defaults (threshold/min/keep),
  kinetic caption preset, director proposal-type toggles.

“Learning” is deliberately narrow: when the user applies a dialog or the
inbox with explicit values, those last-used values become this project's
defaults for that dialog (silence, SFX intensity, kinetic preset, director
types). Nothing is learned from previews, and older projects open with
Assisted defaults unchanged.

## Inspector (§24)

`ai.inspector` aggregates existing engines read-only — no new analysis is
invented: transcript word count / mean & min confidence / uncertain words
(confidence is an uncalibrated proxy, not accuracy), pacing flag counts,
pending proposals touching the target, measured audio analysis for the
selected/linked audio clip (a sequence target summarises clip types instead
of inventing a whole-sequence measurement), and rule violations (music
guard, uncertain caption words). It changes nothing and creates no undo step.
