# Audio Intelligence v1 (spec §10)

Measured analysis of source audio plus a measured voice-chain proposal, ducking
under narration, and loudness/tone consistency matching. Local DSP only — no
model, no external service, no per-video cost. Voice isolation and speaker
separation need a separation model and remain a future decision with costs
stated before adoption. Nothing here regenerates speech or changes the
narrator's identity, and no music is proposed or touched (SFX/ambience only).

Assisted mode (§26): every mutating command defaults to `dryRun: true` —
analysis plus the exact settings it would write, each with its measured reason
and a confidence capped at 0.97 (§29). Applying is one undo step and writes
ordinary, adjustable clip data.

## Commands

### `audio.analyze {"clips":[id]?}`

Read-only report per audio clip, measured from the **source media** (clip gain
and effects excluded): integrated loudness (BS.1770 LUFS), loudness range,
max short-term, sample/true peak, RMS, crest factor, noise-floor estimate
(10th-percentile 10 ms frame level), speech level (90th percentile), SNR
estimate, silence ratio, clipped-sample count, DC offset, and coarse band
energies (rumble <120 Hz, body ~1 kHz, presence ~4 kHz, sibilance >5.5 kHz),
plus plain-language warnings the measurements prove and a set summary
(median loudness, spread, worst noise floor, total clipping).

Noise floor/SNR are frame-percentile estimates: continuous sound with no
pauses reads its quietest frames as the floor, and the payload says so.

### `audio.voiceChain {"clips":[id]?,"preset":"narration|horror|presenter"?,"targetLufs":-14?,"ceilingDbtp":-1?,"dryRun":true?}`

One-click voice chain, tuned from the measurement — not fixed amounts:

| Step | Driven by |
|---|---|
| High-pass (Reduce Rumble) | rumble-vs-body band excess → cutoff |
| Noise reduction | estimated SNR (off when already clean or unmeasurable) |
| De-esser | sibilance-vs-presence excess (off when not hot) |
| Compressor (Clarity dynamics) | crest factor + preset base |
| Presence EQ | preset curve; amount up when presence measures dull |
| Gate + expander | threshold 8/6 dB above the measured noise floor |
| Limiter | true-peak ceiling (default −1 dBTP) |
| Loudness normalization | measured LUFS → target (default −14, YouTube), gain capped so the limiter absorbs ≤6 dB of peaks |

Presets: **Narration Polish** (Balanced Voice EQ), **Horror Narration**
(Warm Voice, stronger dynamics, slower gate release), **Presenter**
(Presence Lift, lighter dynamics).

Applying stores Essential Sound Dialogue settings (reconciled into ordinary
clip effects: highpass / denoise / deesser / dynamics / parametric EQ) plus
one Dynamics rack instance for gate/expander/limiter, updated in place on
re-apply — never stacked. Every parameter stays adjustable in Effect
Controls / Essential Sound. Also in the Clip menu as
**Voice Chain (Audio Intelligence)…** with a preview-first dialog.

### `audio.duckUnderNarration {"clips":[id]?,"amountDb":-12?,"fadeSeconds":0.6?,"sensitivity":6?,"against":"dialogue|untyped|any"?,"dryRun":true?}`

Sidechain-style ducking for SFX/Ambience/Music clips under narration:
narration activity regions are measured from the trigger clips' envelope and
written as editable Volume keyframes (amount + fade controls). Unlike
Essential Sound ducking this also works for SFX-typed clips. The narration
itself is refused as a target.

### `audio.matchConsistency {"clips":[id]?,"targetLufs":-14?,"ceilingDbtp":-1?,"dryRun":true?}`

Per-clip gain offsets to a common loudness target (peak-capped), reported per
clip before applying. Tone outliers (presence/body balance deviating >6 dB
from the set median, rumble-heavy clips) are flagged for review, never
auto-EQ'd. Effective loudness is source + clip gain; clip effects are
excluded and the payload states that.

## Refusals

All before anything changes, naming the clip: no audio clips selected,
offline media, nested sequence / graphic / adjustment clip, missing audio
stream, clip too long to analyse in one command, locked track (apply only),
Dialogue clip as a ducking target, no overlapping narration for ducking.

## Limits (v1)

- Analysis is synchronous in the command (bounded at 2 h of source audio per
  clip); very long clips will take a moment.
- Noise floor/SNR/sibilance are estimates from percentiles and coarse bands,
  not a voice-activity or phonetic analysis.
- The gate is the Dynamics rack gate/expander; there is no spectral noise
  print or voice isolation (model decision, future).
- GUI dialog is compile-verified; visual check on the Windows build.
