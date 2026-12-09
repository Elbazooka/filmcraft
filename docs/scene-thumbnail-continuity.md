# Scene Analysis, Thumbnail Generator, Continuity Checker (spec §1/§18/§22)

Rule-based v1, all local, no external service and no cost. Assisted mode
(§26): previews change nothing, accepts are explicit and never pre-checked,
confidence is capped at 0.97 (§29), uncertain transcript words (< 0.60)
never drive a suggestion, and no music is proposed or touched (§32).

## `scene.analyze` — Scene Analysis Report (§1)

Sequence ▸ Scene Analysis Report… Per-scene breakdown of the picture track
(the enabled video track covering the most timeline; the report names it),
black gaps included as scenes:

- boundaries/duration, clip kind (footage/still/graphic/nested/adjustment/gap)
- shot type heuristic: presenter close/medium, group, no-face B-roll (face
  presence/size from anonymous YuNet boxes when a detector is available —
  host factory or an already-downloaded model; this command never downloads),
  still image, graphic/title, or `footageUnmeasured` stated plainly
- speech words + excerpt, measured source-audio loudness (LUFS + clip gain)
  of the overlapping narration clip
- camera-motion state, brightness and dominant colours from one sampled
  frame per scene (4-bit/channel quantised buckets, method stated)
- heuristic importance score (speech density, emphasis, face, duration —
  labelled a heuristic, not story comprehension)
- rule-based suggested edit and suggested SFX (echo/heartbeat on
  scary-keyword lines, whoosh into titles, ambience bed per scene — SFX
  only, via `sfx.propose`)
- flags: `tooLongStatic`, `silentNoVisualChange`, `abruptCutMidSentence`,
  `blackGap`, each with measured reasons
- `markdown: true` adds a Markdown report beside the JSON

**Not measured:** emotional state (`emotion: null`), character identity,
story meaning — those need an LLM/vision model, a future external-cost
decision (§31). Face detection is anonymous boxes only, never identification.

Params: `sampleFrames` (default true, bounded at 60 scenes),
`measureAudio` (default true, bounded at 40 clips), `staticSeconds`
(5–300, default 20), `markdown`.

## `thumbnail.propose` — local Thumbnail Generator (§18)

Sequence ▸ Thumbnail Generator… Candidate frames sampled from the picture
track's own footage/stills (bounded at 120 samples, near-duplicates within
1.5 s dropped), scored on measured signals only:

- sharpness (Laplacian variance), brightness near mid, contrast
- face presence/size/centredness when a detector is available (ideal face
  share roughly 4–25% of frame)

Expression and blink are **not** measurable from YuNet's five landmarks and
are never claimed. AI-generated thumbnail imagery is a future external-cost
decision; these are the sequence's real frames, so the thumbnail stays tied
to the real content.

The headline defaults to the opening spoken words verbatim (≤8 certain
words — never an invented claim) and is editable per confirm entry.
Layouts: `faceRightTextLeft` (RTL default), `faceLeftTextRight`, `centre`;
the frame is cover-cropped toward the face side, a dark gradient panel sits
under the text, and the headline is shaped with the text engine (Arabic
joining/RTL, Noto Sans Arabic) in white with a dark outline inside a 5%
safe margin. Export is a real PNG: 1280×720, or 1080×1920 with
`shorts: true`. Confirm entries: `{id, headline?, layout?, shorts?, path?}`
— without `path` the PNG returns as `pngBase64`. Unknown ids/layouts refuse
the whole batch before anything is written.

## `continuity.check` — Continuity Checker (§22)

Sequence ▸ Continuity Check… Rule-based flags, each with location, measured
evidence, severity, confidence and a suggested fix mapped to an existing
command (markers for review items, `audio.matchConsistency` for level
jumps), applied only on explicit confirm as one grouped undo with
whole-batch rollback:

- `timelineGap` — black gaps on the picture track
- `exposureJump` — mean-brightness step between adjacent picture clips
  (one sampled frame per clip, threshold `exposureJump`, default 0.25)
- `scaleJump` — Motion scale / source-aspect step between neighbours
- `audioLevelJump` — measured narration loudness step (gain included,
  threshold `levelJumpDb`, default 6 dB)
- `sfxBedGap` / `sfxBedOverlap` — ambience/SFX beds vanishing mid-narration
  or overlapping across tracks
- `captionStyleInconsistent` — enabled caption tracks differing in
  font/size/colour/position/kinetic
- `uncertainCaptions` — caption words below 0.60 confidence (flagged for
  review, never auto-corrected)
- `missingMedia` — offline clips on the timeline
- `musicGuard` — no-music-guard violations (§32; type/track/name
  heuristics, not audio classification)

Continuity flags also appear in the AI Studio proposal inbox
(`ai.proposals.list`, source `continuity`). That operation has no stored
auto threshold, so it is never auto-accepted — explicit accept only.
Music-guard flags overlap the guarded clip, so the inbox lists them as
excluded by the guard with the reason, like every other proposal.

**Not checked:** character appearance, clothing, environment identity,
motion direction — those need a vision model (future external-cost
decision) and are stated as such in every result.

## Limits

- GUI dialogs are compile-verified; visual check happens on the Windows
  build.
- One sampled frame per scene/clip: brightness/colour/face figures describe
  that frame, not the whole clip, and say so.
- Frame sampling and audio measurement are synchronous and bounded
  (60 scenes/clips, 120 thumbnail samples, 40 measured audio clips);
  bounds are reported as warnings, never silent.
