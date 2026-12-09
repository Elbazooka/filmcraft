# Pacing & Retention Analyzer (rule-based v1)

Sequence ▸ **Pacing & Retention…** is the pacing analyzer of the AI Video Editing
Studio (spec §8). It measures the sequence transcript and video clip spans and
reports where viewers are most likely to drift — with the evidence numbers behind
every flag. **Assisted mode is the only mode**: preview first, tick Accept per fix,
nothing auto-applies. Accepted fixes run their underlying commands and fold into
**one grouped undo step**; if any accepted fix fails, the whole batch is rolled back.

## Honest scope

This is a **rule-based** analyzer: deterministic measurements over word timings and
clip spans, not a language model and **not a retention prediction**. Scores are
labelled heuristics over measured signals; confidence is capped at 0.97. An LLM
pacing judgement is a future external-cost decision (spec §31) — stated here and in
the dialog, never faked. No music is ever proposed or touched, and nothing important
is deleted automatically: every fix is a proposal the user accepts or rejects.

Known limits: overlay graphics and captions are not counted as visual change (a
"static" clip may already carry a title); open-loop detection searches for answer
markers (الإجابة/الحل/لأن/عشان…), it does not comprehend the answer; repeated-content
flags use the text+context layer — acoustic verification still happens inside
`transcript.findDuplicates` when the fix runs, and it refuses rather than cutting on
text alone.

## What it measures

- **Segments** (default 15 s): words/s curve, speech vs pause seconds, longest
  pause, filler density per 100 words, emphasis moments, cuts, static seconds, and
  a 0–100 segment score with reasons.
- **Hook** (first 5/15/30 s): speech rate, question/number/negation/exclamation
  presence, time to first emphasis, hook score.
- **Pause map**, **open loops** (question → first answer marker delay), cut
  frequency, filler counts by tier, repeated-speech candidates.

## Flags and their fixes

| Flag | Evidence | Suggested fix |
|---|---|---|
| `slowStart` | late first word, slow first 15 s, few hook signals | `transcript.removePauses` (scope stated: sequence-wide) or a marker |
| `longPause` | one gap over the threshold (default 2 s) | `clip.removeSilence` on the containing clip (audio-measured) |
| `pauseCluster` | 3+ pauses over 1.2 s in one segment | `transcript.removePauses` |
| `fillerDensity` | > 6 fillers/100 words in a segment | `transcript.removeFillers` (review words confirmed per hit, never auto-deleted) |
| `repeatedContent` | repeated phrase (text+context) | `transcript.findDuplicates` (audio verification inside; may refuse) |
| `staticVisual` / `overlongSegment` | one clip ≥ 20 s / ≥ 45 s, no cut, no camera motion | `clip.cameraDrift` for stills, B-roll marker for presenter clips |
| `midSag` | weak middle segment score | `clip.punchIn` on its emphasis moment, else a marker |
| `openLoop` | question answered after > 20 s or never | `clip.punchIn` on the question, else a marker |
| `abruptEnding` | trailing silence or unfinished final sentence | `transcript.removePauses` or a marker |

Fix scopes are stated per flag: some fixes (pause removal, filler words) act wider
than the flagged range, and the report says so before anything is accepted.

## Automation

`pacing.analyze {dryRun: true, segmentSeconds?, longPauseSeconds?, staticSeconds?,
openLoopSeconds?}` returns `{summary, hook, segments, pauses, openLoops, flags}`.
Apply with `confirm: [{id}]` from a preview; unknown ids refuse the whole batch.
Non-ripple fixes run first, ripple fixes last in reverse time order.
