# AI Video Editing Studio architecture

This document describes the AI Studio layer added on the `ai-studio/*` branch
stack, integrated on `ai-studio/main`. It complements the general FilmCraft
architecture in [`architecture.md`](architecture.md). In the master
specification, architecture is §31 and the implementation roadmap is §33;
external-cost decisions are documented separately in
[`ai-studio-external-costs.md`](ai-studio-external-costs.md).

## Design position

The shipped AI Studio is a **local, rule-based and measurement-based editing
layer** over FilmCraft's existing editor. It does not contain an LLM, a vision
language model, an image/video diffusion model, or a cloud inference client.
Whisper and YuNet are the only neural models used by the new workflow, and both
run locally on CPU after an explicit model download.

That boundary is deliberate:

- deterministic rules and measured signals can be tested headlessly;
- proposals can show their evidence instead of asking the user to trust a
  black box;
- footage and narration stay on the user's machine;
- paid or GPU-backed capabilities remain explicit future decisions, with cost
  stated before adoption;
- no feature is presented as semantic understanding when it is only a
  heuristic.

## Layer map

FilmCraft's crate layers remain the foundation. The AI Studio work mostly adds
engine commands and UI dialogs, plus focused DSP, project-model and vision
support.

| Layer | Crates used by AI Studio | Responsibility |
|---|---|---|
| L0–L1 | `time`, `geom`, `color`, `frame`, `media`, `project`, `audio-dsp`, `text` | Exact timeline time, project data, audio measurement/synthesis, Arabic text shaping and layout |
| L2 | `edit`, `captions`, `speech`, `vision`, `codecs` | Edit algebra, transcript operations, caption data, Whisper, YuNet/tracking, media decoding |
| L3 | `render`, `gpu`, `export` | Sequence evaluation, compositing, export presets and render queue |
| L4 | `engine` | Session, command registry, jobs, undo, proposal engines, preflight and automation surface |
| L5 | `ui-egui`, `automation`, `platform` | Desktop panels/dialogs, MCP/control clients, OS media integration |
| L6 | `filmcraft`, `filmcraft-cli`, `filmcraft-web` | Desktop, headless CLI and browser applications |

The important architectural rule is unchanged: **panels do not mutate project
state directly**. They dispatch registered engine commands. The same command
IDs are therefore available to the GUI, CLI, control channel and MCP surface,
subject to each host's enabled features.

## Main components

### Project model (`filmcraft-project`)

The project crate owns serialisable data, including sequences, tracks, clips,
captions, graphic templates, kinetic-caption presets and AI Studio preferences
under `settings.aiStudio`. Preferences include mode, per-operation auto
thresholds, caption/SFX/silence defaults, kinetic preset, director toggles and
interface-language preference.

Project files are JSON (`.fcproj`) and saves are atomic. Source media files are
referenced, not rewritten by editing operations. Generated SFX WAV files and
exported thumbnails are new assets; undo removes timeline use of generated SFX
clips, but rendered WAV files may remain in the project media folder.

### Edit and transcript layer (`filmcraft-edit`, `filmcraft-captions`)

Pure edit operations provide ripple deletion, extraction, transcript selection,
pause/filler handling and caption synchronisation. Arabic matching normalises
forms for comparison only; it does not rewrite the user's caption text.
Egyptian filler handling is tiered so meaningful words are review-only.

Caption data carries word timings and recogniser confidence where available.
Kinetic caption rendering uses shaped Arabic spans so highlighting does not
break letter joining. SRT/WebVTT and other caption exports remain ordinary
caption-track exports rather than a separate AI-only format.

### Speech (`filmcraft-speech`)

Whisper tiny/base/small are catalogue entries with pinned source revisions,
file sizes, licences and SHA-256 hashes. Weights are never bundled or
committed. They download only after user confirmation into the per-user data
directory under `models/<id>/`, then run locally through candle on CPU.

The engine exposes Arabic (`ar`) in the shared transcription-language list,
stores the caption-track language, and derives per-word confidence from model
log probabilities. Confidence is a review signal, not a calibrated accuracy
percentage. Egyptian-dialect accuracy still requires a benchmark against a
reference recording from the user.

### Vision and tracking (`filmcraft-vision`)

YuNet face detection runs through tract with a small MIT-licensed ONNX model,
downloaded and verified in the same model-store pattern as Whisper. Detection
returns anonymous boxes and landmarks only; there is no face identification.

Pure tracking code associates detections, smooths the crop path, applies
dead-zone and velocity limits, resets at shot cuts, and accounts for headroom,
look-room and caption/platform keep-out areas. `clip.smartReframe` writes
ordinary Motion keyframes and scale, so the result remains editable.

### Audio DSP (`filmcraft-audio-dsp`)

Audio analysis and synthesis are local DSP:

- BS.1770 loudness, peaks, noise-floor and band-energy estimates;
- silence detection;
- voice-chain parameter derivation from measurements;
- deterministic procedural SFX and ambience synthesis;
- ducking envelopes and loudness consistency calculations.

The SFX catalogue has only SFX and ambience categories. There is no music
category for the proposal engine to emit. Synthesised beds are approximations,
not field recordings, and are labelled accordingly.

### Engine proposal systems (`filmcraft-engine`)

Each feature is an engine command or command family. Representative commands:

| Area | Commands |
|---|---|
| Speech precision | `clip.removeSilence`, `transcript.findDuplicates`, filler/pause commands, `captions.kinetic` |
| Visual automation | `clip.smartReframe`, `clip.cameraDrift`, `clip.punchIn`, `clip.parallax`, `graphics.trackLink`, `graphics.infographic`, `graphics.map` |
| Editorial proposals | `director.propose`, `shorts.propose`, `pacing.analyze`, `sfx.propose` |
| Audio | `audio.analyze`, `audio.voiceChain`, `audio.duckUnderNarration`, `audio.matchConsistency` |
| Repurposing | `formats.propose`, `variants.propose`, `assets.list` |
| Quality | `scene.analyze`, `thumbnail.propose`, `continuity.check`, `export.preflight`, `ai.inspector` |
| Backbone | `ai.proposals.list`, `ai.proposals.apply`, `ai.proposals.applyAuto`, `ai.preferences.*`, `ai.musicGuard.check` |

Preview/dry-run paths do not change the project. Confirm paths validate IDs
and editable fields before applying; unknown IDs refuse the whole batch.
Accepted batches use grouped undo and roll back on failure. Ripple-changing
families are not mixed in one backbone batch because each would invalidate the
others' times and word indices.

### Proposal backbone

The backbone is an adapter, not a rewrite of each engine. It runs engine
previews, normalises results into a common proposal shape, and dispatches only
known owning-engine confirm commands.

Every proposal carries:

- namespaced ID and source engine;
- operation and kind;
- time range;
- evidence quote or measurement;
- confidence capped at 0.97;
- reasons and risk;
- touched clips;
- payload command and confirm payload;
- auto-eligibility decision and its reason.

Assisted mode is the default. Auto mode requires user-set per-operation
thresholds. Speech deletion has a hard floor: duplicate removal, filler
removal and pacing fixes that remove spoken words can never auto-apply,
regardless of stored settings.

### No-music guard

The guard checks Essential Sound type, track names and whole-token clip/item
names in Arabic and English. It surfaces violations in the AI Studio panel,
inspector, asset manager and export preflight; excludes affected proposals;
and prevents multi-format/variant generation from propagating flagged source
material.

It is explicitly **not audio classification**. Untyped music with an innocuous
name can pass. A future audio classifier would be a model decision, not a
silent extension of the current heuristic.

### UI (`filmcraft-ui-egui`)

The desktop UI adds:

- an **AI Studio** dock panel with proposal inbox, inspector summary, mode and
  threshold controls, preferences, assets and render/preflight sections;
- dialogs for the AI commands, following preview-first patterns;
- Arabic translations for the AI Studio panel, AI dialogs and top-level menus;
- right-aligned AI Studio panel rows when Arabic is selected.

Arabic coverage is partial. The whole interface is not mirrored RTL, and
untranslated surfaces fall back to English. GUI behaviour is compile- and
test-verified headlessly; visual and keyboard verification on Windows remains
a user-machine acceptance step.

## Data flow

A typical proposal flow is:

```text
source media + project state
        │
        ▼
local measurement / transcript / rules
        │
        ▼
preview proposal (evidence, confidence, warnings)
        │
        ├── reject ──► no project change
        │
        └── accept ──► owning engine confirm command
                              │
                              ▼
                    grouped undoable project edit
```

Generated sequences for Shorts, formats and variants are independent project
sequences. The source sequence remains present and unmodified. Graphics,
captions, SFX clips and reframing keyframes are ordinary editable project
objects after generation.

## Local versus cloud

### Local today

- timeline editing, rendering and export;
- silence, duplicate, filler, pacing, director, Shorts, SFX, scene,
  continuity and asset heuristics;
- audio analysis, voice chain, ducking and procedural SFX;
- Whisper transcription after model download;
- YuNet face detection after model download;
- Arabic templates, infographics, embedded Natural Earth maps, thumbnails
  from existing frames;
- project preferences, proposal state and preflight checks.

### Network use today

Network access is needed to download the Windows artifact and, only after user
confirmation, model files from their pinned sources. The local AI features do
not upload footage, narration, transcripts or project files for inference.

### Real-AI provider layer (user-approved 2026-12-09)

`crates/engine/src/ai_providers.rs` + `ai_director.rs` (see
[`ai-providers.md`](ai-providers.md)): user-configured LLM/vision APIs — Google
AI Studio (Gemini), Groq, OpenRouter, local Ollama, any OpenAI-compatible
endpoint — behind the `ai-providers` cargo feature. Keys live only in a
restricted-permissions file in the app-data folder (no OS credential-store
dependency in the stack yet), never in project files, results, journal or logs.
Free tiers that may train on content require a one-time privacy
acknowledgement before any send; estimates precede batch sends; usage is
counted locally per provider per day; 429/quota fails over automatically.
`director.aiPropose` validates model output locally (verbatim evidence,
numbers as spoken, empty quote source, confidence capped and labelled
model-estimated, Assisted only); `scene.aiAnalyze` labels model descriptions
and continuity flags as model-generated beside untouched measured data. No
key/offline/quota-out falls back to the rule-based engines with a plain named
failure. Generation APIs (image/video) remain unimplemented.

## Privacy and offline behaviour

- Editing and proposal generation work offline once the app and any required
  models are present.
- Model downloads verify SHA-256 and store weights in the per-user data
  directory, not in the project.
- Face detection is anonymous; no identity database or face template is
  created.
- Asset provenance is stated conservatively. User media is labelled
  `user-provided (licence not recorded — verify before publishing)` unless the
  project has stronger recorded provenance.
- Rejected proposal IDs are session-only and are not stored in the project.
- API keys live only in the restricted app-data keys file; they are never
  written into project files, docs, results, the session journal or logs.

## Performance and resource behaviour

The development device used for this work has 4 CPU cores, about 7.8 GB RAM, no
GPU and no display. Builds and tests therefore use `CARGO_BUILD_JOBS=2`.
Windows release builds run in GitHub Actions with Whisper and face-tracking
features enabled.

Several analyses are synchronous and bounded rather than background jobs. Bounds
are reported as warnings where applicable. Examples include scene/thumbnail
sampling limits, continuity measurement limits and preflight loudness
measurement limits. Whisper small is substantially slower than base on CPU;
model choice is a user-visible speed/accuracy tradeoff, not a hidden default
change.

## Testing architecture

Tests are distributed by layer:

- DSP unit tests for silence, loudness, synthesis and voice-chain behaviour;
- edit/transcript tests for Arabic fillers, duplicates and caption timing;
- vision tests for YuNet decoding, tracking and crop paths;
- engine session tests for preview/confirm/refusal/undo behaviour;
- UI tests for dialog bindings, Arabic catalogue coverage and dock panels;
- export tests for presets and preflight gates.

The remaining acceptance gap is real-user media: Egyptian narration with a
known transcript, noisy/multi-speaker recordings, long and vertical videos,
fast transitions, and visual GUI checks on Windows. Synthetic and fixture
tests do not substitute for those checks.

## Future architecture work

Priority order for future work should be:

1. Windows GUI acceptance and fixes from real use.
2. Whisper Egyptian-dialect benchmark and default-model decision.
3. Background jobs/progress for bounded synchronous analyses that feel slow.
4. Fuller Arabic translation and true RTL mirroring in the UI layer.
5. Provider abstraction only after an explicit external-cost decision.
6. Local model evaluations where they can replace paid services without
   lowering honesty or quality gates.
