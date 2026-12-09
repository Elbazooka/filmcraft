# Face tracking & smart reframing (spec §14)

Status: slices F1–F4 landed — detector + crop-path engine (`crates/vision`), the
`clip.smartReframe` engine command with background job and preview, and the Clip ▸ Smart
Reframe… dialog. Shorts/multi-format wiring and inspector checks are slice F5, not yet done.

## What exists

- **Detector** (`filmcraft-vision`, feature `face-tracking`): YuNet face detection
  (OpenCV Zoo, MIT-licensed weights, 232 KB ONNX) running on the CPU in pure Rust via
  tract. The model is downloaded on first use into `<data dir>/models/yunet-face/`
  after the user confirms size/source/licence, SHA-256 verified, never bundled —
  the same store pattern as the Whisper models. Detection only: anonymous boxes +
  5 landmarks + confidence. No identification, no embeddings, ever.
- **Engine command** (`clip.smartReframe`, feature `face-tracking`): samples the original
  media at ~640 px wide, 4 samples/second in a cancellable background job; `dryRun` preview
  reports tracks with screen-time, proposed keyframes, per-segment confidence and warnings
  (including unsatisfiable keep-out bands) and changes nothing. Subject: auto per shot, an
  explicit track id from a preview, or group framing; target aspect 9:16 / 1:1 / 4:5 / 16:9.
  Applying writes Motion Position keyframes + a static Scale (constant crop size), fitted
  inside the sequence frame, as one undo step; a clip that changed during analysis is refused.
  `vision.models` / `vision.downloadModel` mirror the speech-model commands; the dialog asks
  before downloading (size + MIT licence shown). Hosts/tests can inject a detector factory on
  the session instead of the model.
- **Tracking / crop-path engine** (`vision::track`, pure functions): IoU association
  with velocity prediction and birth/death hysteresis; subject selection (auto =
  largest × longest-present × most-central, resolved per shot segment; explicit track;
  group framing); composition (eye-line, headroom, look-room from landmarks,
  caption/platform keep-out bands with warnings when they cannot be satisfied);
  smoothing (One-Euro → dead-zone hold → velocity/acceleration caps, instant reset at
  shot cuts); decimation to editable keyframes; per-segment confidence with reasons.

## Measured on the development device (4-core EPYC, dev profile)

| Frame | Input size | Median detect |
|---|---|---|
| 512×512 | 640 (no upscale) | 64.5 ms |
| 512×512 | 320 | 25.0 ms |
| 548×342 | 640 | 46.3 ms |
| 548×342 | 320 | 14.4 ms |
| 960×400 (2 faces) | 640 | 43.0 ms |
| 640×480 (blank) | 640 | 71.7 ms, 0 faces |

At 4 samples/second that is roughly 6–17 s of single-core compute per minute of video
at input 640, less at 320; analysis is a background job with progress, and detection
parallelises across cores. Release builds are faster than these dev-profile numbers.

## Honest limits

- Profile/back-of-head, heavy occlusion, faces under ~10 px at input scale and very
  low light drop out: the crop holds and the segment is flagged low-confidence.
- Crowds can swap anonymous track identities; subject choice + per-segment confidence
  + manual keyframe editing are the mitigations.
- Crop size is constant per proposal (no animated zoom yet); the path is position-only.
- Face tracking runs on the user's own real footage and outputs boxes/keyframes only.
  It must never feed generation of imagery that violates the project's modesty rule.
