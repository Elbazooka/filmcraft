# AI Studio external services and costs

This document lists every AI Studio capability that would need an external API,
a GPU, a paid service, third-party content licences, or a larger local model
than the current build ships. It is the cost boundary for the master
specification: architecture and technical requirements are §31, production
rules are §32, and final delivery is §35.

## Binding rule

**Nothing paid runs without explicit per-project approval, with the cost stated
before use.**

Approval for one project, provider, model or batch does not automatically
approve another. Before any external feature is enabled, the user must be told:

- provider and model/service name;
- exactly what data leaves the machine (audio, frames, transcript, prompts,
  project metadata);
- whether the provider retains or trains on submitted data, if documented;
- unit of billing and estimated cost for the specific job;
- licence/commercial-use terms for generated or downloaded assets;
- local/free alternative already available;
- failure, retry and cancellation behaviour, including whether failed jobs are
  billed.

Prices are intentionally **not invented in this document**. Unless a price is
documented in repository files at decision time, treat it as
**check provider at decision time**. Provider pricing, quotas, model names and
licence terms change; a stale number in documentation would be worse than no
number.

## What is already free/local in this build

The current `ai-studio/main` build does not require a paid API for its shipped
AI features.

| Capability | Local implementation | Recurring cost |
|---|---|---|
| Silence, filler and duplicate detection | DSP + transcript rules + audio/context verification | None |
| Arabic captions | Whisper tiny/base/small on CPU after one-time model download | None after download |
| Face tracking / smart reframe | YuNet on CPU after one-time model download | None after download |
| Director, Shorts, pacing, scene and continuity proposals | Deterministic rules and measured signals | None |
| SFX | Procedurally synthesised original SFX/ambience | None |
| Audio cleanup and ducking | Local DSP and editable effect parameters | None |
| Motion graphics, infographics, maps | Templates, generated graphics, embedded Natural Earth data | None |
| Thumbnails | Existing-frame selection + Arabic text compositing | None |
| Multi-format, variants, assets, inspector, preflight | Local project operations | None |

One-time downloads still have practical costs: bandwidth, disk space and CPU
time. Whisper model files are approximately 146 MiB (tiny), 279 MiB (base) or
925 MiB (small); YuNet is approximately 227 KiB. Their licences are recorded
in the model catalogues and shown before download.

## Decided and shipped: free-first provider layer (2026-12-09)

The user approved connecting free APIs (Google AI Studio, Groq, OpenRouter,
local Ollama) with his own key. Shipped as the provider layer in
[`ai-providers.md`](ai-providers.md): LLM director (§2), vision scene analysis
(§1/§22), embeddings routing (§16 groundwork). Nothing paid runs: providers
are whatever the user configured, estimates precede sends, free-tier training
use requires explicit acknowledgement, and quota exhaustion fails over or
falls back to local rules. The sections below remain for capabilities still
not shipped (generation, fact-checking, isolation, etc.) and for the paid-tier
decision if free quotas ever stop being enough.

## External or GPU-backed capabilities not shipped

### §2 — LLM AI Director

- **Missing capability:** choosing edits by story meaning, emotional intent,
  argument structure and visual/narrative relationships beyond deterministic
  transcript rules.
- **Would need:** an LLM provider API, or a sufficiently capable local LLM and
  hardware to run it at acceptable speed/quality. Inputs would likely include
  transcript, scene report, timing, markers and possibly sampled frames.
- **Cost basis:** check provider at decision time. Cost would scale with input
  and output tokens and, for multimodal models, frames/images.
- **Already shipped:** rule-based `director.propose` with evidence quotes,
  confidence caps and explicit accept/reject.
- **Decision needed:** provider/model, data-sharing consent, per-video budget,
  Arabic/Egyptian quality test, and whether suggestions remain proposals only.
  They should: an LLM must not bypass Assisted mode or speech-deletion gates.

### §1 — Semantic scene understanding

- **Missing capability:** emotion, story importance, dramatic context, visual
  description and meaning-level scene relationships.
- **Would need:** vision-language model API or local VLM/GPU. Inputs would
  include sampled frames and transcript segments.
- **Cost basis:** check provider at decision time; usually scales with frames,
  resolution, tokens and number of scenes.
- **Already shipped:** measured `scene.analyze` report with shot type heuristics,
  speech, loudness, motion, brightness/colours and flags. `emotion` is null.
- **Decision needed:** provider/model, frame-sampling policy, privacy terms,
  Arabic output quality and per-video budget.

### §11 — AI visual generation

- **Missing capability:** generating new images or video scenes from prompts,
  with style/character consistency across shots.
- **Would need:** image/video generation API, or local diffusion/video model
  with suitable GPU and storage. Inputs would include prompts and possibly
  reference images.
- **Cost basis:** check provider at decision time; typically per image, per
  second of video, resolution, duration and retries.
- **Already shipped:** image/graphic clips, Arabic templates, infographics,
  maps, parallax over existing layers and camera automation. No generated
  scene is faked.
- **Decision needed:** provider/model, commercial licence, content policy,
  consistency workflow, modesty/hijab requirements for people, and approval for
  each generation batch. Generated re-enactment must never be presented as real
  footage.

### §12 — AI B-roll generation or stock search

- **Missing capability:** finding or generating matching B-roll for each spoken
  sentence or story beat.
- **Would need:** stock-media API/licences, generation API, or a local media
  library with semantic indexing. Sentence-to-suggestion mapping could be local
  rules or an LLM.
- **Cost basis:** check provider at decision time. Stock costs may be per
  download, subscription, seat or licence tier; generation costs are per asset.
- **Already shipped:** director/pacing B-roll markers, asset manager, templates,
  maps and graphics. The editor can place and time B-roll once supplied.
- **Decision needed:** source library, commercial-use licence, attribution
  rules, download/storage policy and per-project asset budget.

### §16 — Semantic video search

- **Missing capability:** natural-language search over visual content, such as
  finding every shot of a door closing or a person entering, without relying on
  transcript text.
- **Would need:** image/video embedding model and index. A small local model may
  run on CPU for limited libraries, but quality indexing over long footage is
  realistically GPU- or API-backed.
- **Cost basis:** check provider at decision time if API-based; local cost is
  hardware time, storage for embeddings and model download.
- **Already shipped:** transcript search, metadata/search bins, scene markers
  and asset name/path search.
- **Decision needed:** local model evaluation versus API, index location,
  update policy when media changes, and privacy of embeddings.

### §18 — AI-generated thumbnail imagery

- **Missing capability:** generated or heavily composited thumbnail imagery
  beyond selecting and annotating an existing frame.
- **Would need:** image generation/editing API or local diffusion/GPU.
- **Cost basis:** check provider at decision time; per generated image/variant
  and resolution.
- **Already shipped:** local `thumbnail.propose` frame scoring, Arabic headline
  compositing, RTL-aware layouts and PNG export.
- **Decision needed:** provider/model, commercial licence, likeness/modesty
  rules, and whether generated imagery is acceptable for the channel's honesty
  standards.

### §21 — Visual fact checker

- **Missing capability:** comparing what is spoken with what is shown and
  warning when a visual contradicts or fails to support a claim.
- **Would need:** vision-language model, possibly retrieval/search for external
  facts, and careful citation handling. This is not a simple classifier.
- **Cost basis:** check provider at decision time; scales with claims, frames,
  tokens and any search/retrieval calls.
- **Already shipped:** inspector/preflight checks for technical and rule issues,
  uncertain captions, missing media and music guard. No factual verification is
  claimed.
- **Decision needed:** provider/model, source policy, citation display,
  false-positive handling and human review workflow. Output must be warnings
  with evidence, never silent corrections.

### §22 — Vision-based continuity checker

- **Missing capability:** appearance, clothing, environment, object identity,
  motion direction and generated-scene consistency checks.
- **Would need:** vision model/embeddings, API or local GPU.
- **Cost basis:** check provider at decision time; scales with sampled frames
  and comparisons.
- **Already shipped:** rule-based `continuity.check` for gaps, exposure/scale/
  loudness jumps, SFX bed gaps, caption style, uncertain captions, missing
  media and music guard.
- **Decision needed:** provider/model, sampling density, threshold calibration
  on real footage and review UI.

### §10 — Voice isolation and speaker separation

- **Missing capability:** separating narration from music/noise or separating
  overlapping speakers into clean stems.
- **Would need:** source-separation model. Local ONNX models may be CPU-feasible
  with quality tradeoffs; paid APIs may offer stronger isolation.
- **Cost basis:** check provider at decision time for APIs; local cost is model
  download, CPU/GPU time and quality testing.
- **Already shipped:** measured audio analysis, voice chain, gate/expander,
  de-esser, EQ/compression/limiting, ducking and loudness consistency. This is
  enhancement, not true isolation.
- **Decision needed:** test local models on the user's recordings first; compare
  artefacts and narrator identity before considering paid isolation. Speech must
  never be regenerated without explicit approval.

### §13 — Single-image depth parallax

- **Missing capability:** estimating depth from one flat image and synthesising
  occluded regions for convincing parallax.
- **Would need:** monocular depth model and possibly inpainting/generation.
  Local CPU may be possible for stills; quality and speed need evaluation.
- **Cost basis:** check provider at decision time if API-based; local cost is
  model download and compute.
- **Already shipped:** multi-layer parallax using existing layers/cutouts,
  camera drift, punch-ins, templates, infographics, maps and track-linked
  callouts.
- **Decision needed:** local depth model licence/quality versus API, and how
  generated/inpainted regions are labelled.

### §6 — Paid speech-to-text fallback

- **Missing capability:** potentially better Egyptian-dialect transcription
  than local Whisper, if benchmarking shows local quality is insufficient.
- **Would need:** paid STT API or a larger local model/hardware. Audio or
  extracted speech would leave the machine for an API.
- **Cost basis:** check provider at decision time; commonly per audio minute,
  with possible diarisation or punctuation add-ons.
- **Already shipped:** Whisper tiny/base/small locally, Arabic language support,
  word timings, confidence flagging and editable captions.
- **Decision needed:** first benchmark Whisper base/small on a 2–3 minute
  Egyptian narration sample with a hand-checked reference. Only if word error
  rate or correction time is unacceptable should paid STT be priced.

### §9 — External SFX libraries

- **Missing capability:** searching and downloading recorded SFX from Pixabay,
  Mixkit, Freesound or similar libraries inside the editor.
- **Would need:** API access/keys where required, per-file licence retrieval,
  commercial-use filtering, attribution storage and download management.
- **Cost basis:** check provider at decision time. Some assets may be free to
  download but restricted for commercial use, redistribution or standalone
  resale; “free” must be verified per file.
- **Already shipped:** procedural original SFX/ambience synthesis, scene-bed
  proposals, ducking and echo. No third-party samples are bundled.
- **Decision needed:** library choice, API-key handling, licence display before
  download, provenance storage in the asset manager and whether a curated
  licence-verified local pack is safer.

### §14/§18 — Larger vision models

- **Missing capability:** stronger person/object tracking, expression/blink
  analysis, segmentation and thumbnail subject understanding beyond YuNet boxes.
- **Would need:** larger local vision models, GPU acceleration or vision APIs.
- **Cost basis:** check provider at decision time for APIs; local cost is model
  size, compute and calibration.
- **Already shipped:** YuNet anonymous face detection, tracking/crop-path
  engine, smart reframe, frame scoring and continuity heuristics.
- **Decision needed:** measurable failure cases from real footage before adding
  heavier models. Face identification remains out of scope.

### §27 — Cloud render or GPU encode services

- **Missing capability:** remote rendering for machines that cannot export at
  acceptable speed.
- **Would need:** cloud render service or provider GPU infrastructure, upload
  of project/media, and download of rendered output.
- **Cost basis:** check provider at decision time; typically compute time,
  storage and data transfer.
- **Already shipped:** local export presets, queue, progress/cancel/retry and
  preflight. Hardware encode depends on platform support.
- **Decision needed:** only if local Windows export is too slow on real projects;
  privacy and upload size are major constraints.

## API requirements if a provider is approved

A future provider integration must include:

1. **Credential handling:** secure storage, never project files or logs.
2. **Data manifest:** exact files/frames/text sent for each job.
3. **Cost preview:** estimated cost before the job and actual cost after, if
   the provider reports it.
4. **Approval gate:** per-project and per-batch approval; no silent retries
   that multiply cost.
5. **Licence record:** provider terms and per-asset licence stored with the
   asset.
6. **Provenance labels:** generated, stock, synthesised, user-provided and
   unknown must remain distinct.
7. **Offline fallback:** local features continue to work when the provider is
   unavailable.
8. **Proposal discipline:** external results enter as proposals with evidence
   and confidence; they do not bypass Assisted mode, no-music rules or
   speech-deletion gates.
9. **Deletion/retention:** documented provider retention and a way to avoid
   sending sensitive footage.
10. **Failure honesty:** provider errors, quota limits and partial results are
    shown as such, never replaced with placeholder success.

## Recommended decision order

1. Use the local build on real videos and record concrete failures.
2. Benchmark Whisper on Egyptian narration before pricing STT.
3. Evaluate local voice-isolation and depth models before paid APIs.
4. Price LLM/vision only for a named workflow with a per-video budget.
5. Treat generation and stock libraries as licensing decisions, not only
   quality decisions.
6. Keep every external result reviewable, undoable and labelled by provenance.
