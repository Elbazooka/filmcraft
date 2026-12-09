# Face tracking & smart reframing (spec §14)

Status: foundation slices F1+F2 landed (`crates/vision`); the engine command, dialog and
Shorts wiring are slices F3–F5 and are **not** in the app yet. Nothing here changes a
project today.

## What exists

- **Detector** (`filmcraft-vision`, feature `face-tracking`): YuNet face detection
  (OpenCV Zoo, MIT-licensed weights, 232 KB ONNX) running on the CPU in pure Rust via
  tract. The model is downloaded on first use into `<data dir>/models/yunet-face/`
  after the user confirms size/source/licence, SHA-256 verified, never bundled —
  the same store pattern as the Whisper models. Detection only: anonymous boxes +
  5 landmarks + confidence. No identification, no embeddings, ever.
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
