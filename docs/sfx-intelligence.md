# SFX Intelligence (procedural synthesis v1)

Sequence ▸ **SFX Intelligence…** is the sound-design proposer of the AI Video
Editing Studio (spec §9). It reads the sequence transcript, video cuts, chapter
markers and title graphics and proposes: an ambience **bed per scene** that
crossfades at boundaries, **rises into** a scary line, **stops dead on it** and
returns after; **whooshes** centred on transitions; **risers** ending exactly on
chapter reveals and on lines after a suspense pause; **hits** on emphasis;
**heartbeat** under dread lines; and **echo** (keyframed Delay mix) on flagged
scary lines, dry voice untouched.

**Assisted mode is the only mode** (§26): preview first, tick Accept per proposal
(never pre-checked), nothing auto-applies. Accepted proposals render WAV assets
into the project media folder (`SFX/…`), place clips on **SFX Beds** / **SFX**
tracks typed Ambience/SFX in Essential Sound, write volume automation (bed
rise/fall/stop + ducking under speech), and fold into **one grouped undo step**;
any failure rolls the whole batch back. Intensity (subtle / standard / intense)
scales levels, ducking depth and whoosh density.

## Licensing — synthesized originals only

Every sound is **procedurally synthesized** by `filmcraft_audio_dsp::sfx`
(filtered noise, pitch-dropping sines, deterministic chirp schedules) and
labelled `synthesized/original` in proposals, the catalogue and clip names.
No third-party sample is bundled, so there is no licence to verify.

External libraries — **Pixabay, Mixkit, Freesound** — are a future decision:
they need API keys and **per-file licence verification** before any file may be
used commercially (spec §9/§31). That cost/licence step is stated here and in
the dialog, never faked.

## No music, ever

The synth catalogue has exactly two categories — **SFX** and **Ambience**. There
is no music kind to propose, render or place (§32 absolute rule).

## Levels and ducking

Proposal levels are stated as target RMS relative to narration (beds ≈ −20 dB,
hits ≈ 0 dB at standard intensity). The placed clip gain is computed from the
rendered asset's **measured** RMS, and every clip carries ducking keyframes
under transcript speech regions, so effects never cover the narrator. All
keyframes are ordinary editable volume automation.

## Honest limits

- Rule-based detection: scary/emphasis lines come from Arabic/English keyword
  lists over confident transcript words (uncertain words never trigger, §6);
  confidence is capped at 0.97 (§29). It does not comprehend the story.
- Synthesized beds are honest approximations (wind = wandering filtered noise,
  night = quiet bed + synthesized chirps, room tone = low filtered noise) —
  not recordings of real places.
- Beds longer than 90 s tile the loop-crossfaded asset; automation and ducking
  keyframes are written per tile.
- Echo reuses the clip's Delay effect; if its mix is already animated, applying
  refuses rather than clobbering your automation.
- Rendered WAV files stay in the media folder if you undo (the clips and echo
  are removed; delete the files manually if unwanted).
