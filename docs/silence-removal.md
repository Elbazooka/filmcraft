# Remove Silence

Clip ▸ **Remove Silence…** finds silent ranges in the selected clips' audio and removes them —
the narration-tightening step of the AI Video Editing Studio (spec §3). It measures the decoded
source audio directly (10 ms RMS frames), so it works without a transcript and before any
speech recognition exists.

## Using it

1. Select a clip (selecting only the video half of a linked pair is enough; the link group is
   cut together). Several non-overlapping clips can be selected at once.
2. **Preview only** is on by default: clicking *Remove Silence* analyses and lists the proposed
   cuts (count, total seconds, each range) without changing anything.
3. Uncheck *Preview only* and click again to apply. Analysis runs as a cancellable background
   job (see Progress; `jobs.cancel` stops it). Applying is **one undo step**.

## Settings

| Setting | Default | Meaning |
|---|---|---|
| Threshold | Fixed | *Fixed*: silence is anything below the dB level. *Adaptive*: the level is derived from the clip's own room tone and speech levels (a starting point, not magic — preview the result). |
| Silence below | −45 dB | Fixed threshold, dBFS. Hysteresis (6 dB) stops a range flickering at the boundary, and sounds shorter than ~30 ms (clicks) don't split a pause. |
| Minimum silence | 0.7 s | Shorter pauses are kept whole. |
| Keep around speech | 0.15 s | Padding kept on each speech side of a cut, so letters and breaths at word edges are not clipped. |
| Remove silence at the start / end | on | Leading/trailing silence of the clip. A completely silent clip is never removed. |
| Close the gaps (ripple) | on | On: later material shifts left on the selected/linked tracks and every sync-locked track (captions included). Off: ranges are lifted, leaving gaps, and nothing shifts. |

Durations are timeline seconds; on a sped-up/slowed-down clip they are mapped through the
clip's speed, so 0.7 s means 0.7 s on the timeline. Cuts are frame-snapped inward, so rounding
never eats into the padding.

## What it cuts, and what it refuses

- **Cut:** selected/linked tracks, plus unlocked sync-locked tracks and caption tracks (ripple
  mode). Non-sync-locked tracks (e.g. a music bed) are never cut; if one would fall out of
  sync, the result warns and names it. Locked sync-locked material inside a silent range
  refuses the whole apply instead of breaking sync silently.
- **Refused before anything changes:** offline/missing media, locked selected/linked tracks,
  disabled audio, reversed or frame-held clips, animated time remapping, nested sequences,
  multicam, adjustment/graphic clips, missing audio streams or source channels, and audio
  targets that overlap each other in time (cutting only where *every* playing selected track
  is silent is a follow-up).
- If a target clip changes while analysis runs, nothing is applied.

## Honest limits

- This is **energy detection**: it cannot tell quiet music or ambience from dead air. On a
  music track it will happily propose cutting the quiet parts — preview first. (The studio's
  rule stands: no music is added anywhere; this feature only measures.)
- Breaths louder than the threshold keep their pause; very quiet word endings below it rely on
  the padding. −45 dB / 0.7 s / 0.15 s are starting defaults to tune on real recordings.
- Clip gain, effects, mute/solo and mixer state are **not** applied: the source audio the clip
  plays is what gets measured, from the original media (never a proxy).
- Preview analysis runs synchronously and can take a moment on long clips; applying runs in the
  background with progress and cancel. One job analyses at most 6 hours of selected audio.

## Automation

`clip.removeSilence {clips?, thresholdMode, thresholdDb, minSilenceSeconds, keepSeconds,
minSpeechSeconds, removeLeading, removeTrailing, ripple, dryRun, wait}` — explicit `clips`
(ids) or the selection. `dryRun: true` requires `wait: true` and returns the proposed cuts
with a confidence per range, changing nothing. `wait: true` applies synchronously and returns
`{job, dryRun, ripple, clips: [{clip, name, thresholdDb, allSilent, ranges: [{start, end,
confidence}], removedTicks}], ranges, removed, removedTicks, removedSeconds, warnings}`
(ranges are timeline ticks before the edit). Without `wait`, it returns `{job, samples}` and
applies when the job finishes.
