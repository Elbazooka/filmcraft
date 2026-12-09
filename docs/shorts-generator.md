# AI Shorts Generator v1 (rule-based)

Sequence ▸ **Shorts Generator…** is the Shorts generator of the AI Video Editing
Studio (spec §7, with the §14 F5 Shorts wiring and §19 vertical output). It reads
the sequence transcript, proposes complete-thought segments worth cutting as
Shorts, and — only for the candidates you accept — generates each one as a **new
independent 1080×1920 sequence**. The source sequence is never modified.

## Honest scope

This is a **rule-based** generator: deterministic patterns over the transcript,
not a language model. It does not understand meaning beyond the rules below. An
LLM scorer (choosing moments by meaning) is a future external-cost decision
(spec §31) — stated here and in the dialog, never faked. No music is added or
touched, and no sound effects are added by default (§32).

## How candidates are chosen

- **Complete thoughts only.** Candidate windows start and end on sentence
  boundaries (terminal punctuation, a >1.2 s pause, or a speaker change), so a
  sentence is never cut out of its context. Duration targets are 30/45/60 s
  (or any `targetSeconds` 15–60); the end sentence closest to the target wins.
- **Hook strength** of the opening sentence: a question, a spoken number, a
  negation, Egyptian hook openers («تخيل», «عارف إن», «خد بالك», «السر»,
  «محدش»…), an exclamation, a short opening that lands fast.
- **Completeness.** Openings that lean on earlier context are refused when the
  reference is explicit («زي ما قلت», «كما ذكرنا») and scored down when it is
  weak («وكمان», «عشان كده»…). A question whose answer is inside the segment
  scores up.
- **Ending strength**: a full stop or a conclusion phrase («في النهاية»,
  «الخلاصة») scores up; ending on a question invites comments; no terminal
  punctuation is flagged in the reasons.
- **Retention signals**: emphasis/question beats per minute, speaking pace
  (2.0–3.4 words/s suits Shorts), long internal pauses, filler density, and
  the share of uncertain transcript words.
- **Confidence is capped at 0.97** and scaled by recogniser confidence;
  uncertain words never make a hook. Overlapping candidates are suppressed in
  favour of the strongest, so proposals do not duplicate each other.
- **No misleading hooks.** The hook/title text is the opening sentence's own
  words, verbatim from the transcript (first 8 words at most). Nothing is
  invented or reworded; you may edit the title per candidate before generating.

## What a generated Short contains

- The segment's video/audio clips copied and trimmed to the segment, shifted to
  start at 0 (transitions and markers inside the segment come along; source
  caption tracks do not — fresh captions are built from the segment's words).
- **Kinetic captions**: word-timed, `shorts-highlight` preset with the 9:16
  safe zone, Arabic font when the transcript is Arabic.
- **Arabic Shorts title template** (`builtin:ar-shorts-title`) carrying the
  verbatim hook, in the upper third clear of the caption zone and action rail.
- **9:16 reframing**: Smart Reframe face tracking (subject auto, caption/action
  keep-out bands) when it can run; otherwise an honest **centre-crop fallback**
  with a warning in the result saying so. Nested/graphic clips are left
  unreframed and warned about.
- **Cleanup is proposed, not forced.** The preview reports auto/review filler
  counts and long pauses per candidate. Confirming with `cleanup: true` removes
  auto-tier fillers and long pauses inside the generated Short; review-tier
  fillers (يعني، بص، آه…) are never removed by it.
- Sequence settings are 1080×1920 at the source frame rate — export with any
  Shorts/Reels/TikTok preset.

The last generated Short becomes the active sequence for immediate review. The
whole confirm batch is **one grouped undo step**; if any candidate fails, the
batch rolls back and the source sequence is active again.

## Automation

`shorts.propose {dryRun, targetSeconds=45, maxCandidates=8, confirm?}`

- `dryRun: true` returns candidates and changes nothing. Each candidate: `id`,
  `start`/`end` (seconds + ticks), `durationSeconds`, verbatim `hook`/`title`,
  `confidence`, `reasons`, opening/closing `evidence` quotes, and the proposed
  `cleanup` counts.
- Generate with `confirm: [{id, title?, cleanup?, reframe?, titleCard?,
  captions?}]`. An unknown `id` refuses the whole batch before anything
  changes. Rejected candidates are simply not confirmed.
- Result: `generated` count, per-Short details (sequence id, name, size,
  duration, `reframed`, `cleanupApplied`, `warnings`), and the candidate list.

## Limits

- Rule-based scoring cannot judge story quality, humour, or emotional impact
  beyond surface signals — read the evidence quotes before accepting.
- One target duration per run; run again with another target for alternatives.
- Smart Reframe needs the YuNet model downloaded (it asks first in its own
  dialog); without it, generation still succeeds with the centre-crop fallback.
- Existing Motion scale/position on copied clips is replaced by the 9:16
  reframing; other effects, grades and audio settings are copied as-is.
- The dialog shows the first 20 candidates at a 45 s target; the command
  accepts other targets and up to 50 candidates.
