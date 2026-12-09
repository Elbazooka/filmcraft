# Director Proposals (rule-based v1)

Sequence ▸ **Director Proposals…** is the AI Director of the AI Video Editing Studio
(spec §2-lite + §13, Slice G). It reads the sequence transcript and proposes visual
treatments, each tied to evidence in the spoken words. **Assisted mode is the only
mode**: preview first, tick Accept per proposal, nothing auto-applies. Accepted
proposals run their underlying commands and fold into **one grouped undo step**; if
any accepted proposal fails, the whole batch is rolled back.

## Honest scope

This is a **rule-based** director: deterministic patterns over the transcript, not a
language model. It does not understand meaning beyond the rules below. An LLM
director (choosing moments by meaning) is a future external-cost decision (spec §31)
— stated here and in the dialog, never faked. No music is ever proposed or touched.

## What it proposes

| Evidence in the transcript | Proposal | Runs |
|---|---|---|
| A spoken number («٤٥ ألف مشترك», `45,000`) | Counter landing on the exact value, unit as suffix | `graphics.infographic` |
| A percentage («خمسة وسبعين في المية») | Percentage ring | `graphics.infographic` |
| 2+ labelled numbers in one sentence | Bar chart of exactly those values | `graphics.infographic` |
| A place name in the Natural Earth gazetteer («القاهرة») | Map with pin + country highlight | `graphics.map` |
| A question, exclamation, or emphasis phrase («خد بالك») | Brief punch-in, then back to baseline | `clip.punchIn` |
| A named speaker's first words, or a spoken introduction («معانا النهاردة أحمد سامي») | Arabic RTL lower third | `graphics.template.apply` |
| A transition phrase opening a sentence («أولًا», «النقطة اللي بعدها») | Chapter title from the sentence's own words | `graphics.template.apply` |
| Quoted speech («…») | Quote card with the exact words; source line left empty for you to fill from a verified source | `graphics.template.apply` |
| A still image held ≥ 25 s under narration | Slow Ken Burns drift | `clip.cameraDrift` |
| A presenter clip ≥ 25 s with no visual change | A **marker only** flagging where B-roll would help — no imagery is generated | `markers.add` |

Rules that protect the narration:

- **Numbers and quotes are exactly as spoken.** Spelled-out numbers count only with a
  multiplier or percent after them («خمسة وأربعين ألف» = 45,000), so «واحد» the
  pronoun never becomes a statistic. Religious text is never invented: a quote card
  shows only the transcript's words and leaves the source for you.
- **Uncertain words never trigger a proposal.** A word below 0.60 recogniser
  confidence (§6) cannot be the number, place, name, or phrase that fires a rule.
- **Confidence is capped at 0.97** and scaled by recogniser confidence; ambiguous
  place names (الجزائر / تونس / طرابلس) score lower and say why.
- Punch-ins respect the same pacing caps as `clip.punchIn` (min gap, per-minute cap).
- The same place is proposed at most once a minute; the same speaker is introduced once.

## Automation

`director.propose {dryRun, types?, maxProposals=40, confirm?}`

- `dryRun: true` returns the proposal list and changes nothing. Each proposal:
  `id`, `kind`, `start`/`end` (seconds + ticks), `evidence` (the exact sentence),
  `confidence`, `reasons`, `command`, the exact `payload` accepting would run, and
  `editable` — the payload fields you may change before accepting.
- Apply with `confirm: [{id, edits?}]`. `edits` merge into the payload; a field the
  proposal does not list as editable refuses the whole batch before anything
  changes, as does an unknown `id`. Rejected proposals are simply not confirmed.
- Result: `applied` count, per-proposal results, and the full proposal list.

## Limits

- Spelled-out numbers cover common Egyptian/fusha forms with ألف/مليون/مليار or
  percent; bare spelled numbers and fractions are not proposed.
- Lower-third names from spoken introductions are the next words after the phrase —
  verify spelling before accepting (the proposal says so).
- Static-stretch detection is clip-length based; it cannot see that a presenter is
  actually moving. The B-roll proposal is a marker for your judgment, nothing more.
- The dialog shows the first 20 proposals; the command returns up to `maxProposals`.
