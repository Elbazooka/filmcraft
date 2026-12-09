# Camera Drift & Punch-In on Emphasis

Clip ▸ **Camera Drift…** and Clip ▸ **Punch-In on Emphasis…** are the AI keyframe
automation of the AI Video Editing Studio (spec §13, Slice A). Both write ordinary,
manually editable Motion keyframes as **one undo step**, preview before applying, and
report a confidence that is never 100%. Neither touches audio — no music, ever.

## Camera Drift (Ken Burns)

A slow eased zoom or pan across each selected clip — the scene-image move. Select one or
more clips (the audio half of a linked pair is enough), preview, then apply.

| Setting | Default | Meaning |
|---|---|---|
| Camera move | Auto | *Auto* varies the move per clip in timeline order (zoom in, pan right, zoom out, pan left, pan up, pan down, …) so consecutive scenes never repeat. Or pick one move for every selected clip. |
| Zoom amount | 8 % | How much the scale grows (zoom in), shrinks from (zoom out), or the overscan a pan travels through. |
| Pan travel | 60 % | Pan distance as a share of the available overscan. 100 % travels edge to edge. |

The picture **always covers the frame**: the scale never drops below the fill scale, pan
travel is a fraction of the slack, and Position/Scale share one easing curve so coverage
holds between keyframes too. If a clip does not fill the frame (a letterboxed still), the
proposal raises it to the fill scale and the preview says so — that is a reframing, not a
silent crop. A clip that already has animated Motion Position/Scale (your own camera
work, Smart Reframe output, a previous drift) is refused, never overwritten.

Automation: `clip.cameraDrift {clips?, preset, zoomPercent, panPercent, dryRun}` —
`dryRun: true` returns per-clip preset, keyframes, confidence, reasons and warnings and
changes nothing.

## Punch-In on Emphasis

Brief scale punch-ins (default 100 % → 112 % → 100 %) on a presenter clip at emphasized
words from the sequence transcript: numbers (Western or Arabic-Indic digits), questions
and exclamations, quoted words, negations (لا / مش / أبداً / never…), shouted capitals,
and moments you marked with a sequence marker. Transcribe first; without a transcript
the command refuses and says so.

- Uncertain transcript words (recogniser confidence below 0.60) are **never** emphasized.
- Frequency is capped: at most one punch per `minGapSeconds` (default 8 s) and
  `maxPerMinute` (default 3) in any rolling minute; stronger signals win the slots.
- The scale always returns to exactly the baseline it started from.
- *Keep: Face in upper third* also shifts Position down slightly at the peak (clamped so
  no edge is exposed) so the face stays high in frame; *Frame centre* zooms in place.
- Proposals are accepted/rejected individually: preview lists them with confidence and
  reasons, tick **Accept** for the ones you reviewed, then apply.

Automation: `clip.punchIn {clips?, zoomPercent, minGapSeconds, maxPerMinute, anchor,
dryRun, confirm?}` — `dryRun: true` lists proposals; applying requires an explicit
`confirm: [{clip, time}]` list matching current proposals (unknown entries refuse the
whole apply).

## Presets

Manual starting points in the effect presets: **Ken Burns In**, **Ken Burns Out**,
**Slow Pan**, **Punch-In**. The commands above are the timed versions — drift computes
the overscan per clip, punch-in times itself to the words.
