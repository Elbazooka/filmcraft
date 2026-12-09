# Parallax Layers & Link Callout to Track

Clip ▸ **Parallax Layers…** and Graphics ▸ **Link Callout to Track…** are the motion
graphics Slice F of the AI Video Editing Studio (spec §13, consuming §14-style track
data). Both write ordinary, manually editable keyframes as **one undo step**, preview
before applying, and report a confidence that is never 100%. Neither touches audio —
no music, ever.

## Parallax Layers

Select 2–4 overlapping still/image layers stacked back to front (background on the
lowest video track, foreground cutout on top), preview, then apply. One shared camera
travel is generated; each layer moves at its own depth rate — the back layer at 30% of
the foreground's travel, the front layer most — with an optional slow zoom on every
layer, over the window where the layers overlap.

| Setting | Default | Meaning |
|---|---|---|
| Camera move | Pan right | Direction the camera looks; the picture moves the other way, foreground furthest. |
| Parallax strength | 50 % | Foreground travel as a share of the frame (100 % ≈ 36 % of the frame width). |
| Slow zoom | 4 % | Scale growth across the move, on top of the overscan below. |

An **opaque** layer's scale is raised until the frame stays covered at both travel
extremes (Position/Scale share one easing curve, so coverage holds between keyframes
too, as in Camera Drift) — the preview says when that reframing happens. A layer with
**transparency** (a cutout) is never force-scaled to fill: its edges are supposed to
show, and the preview warns instead. A clip that already has animated Motion
Position/Scale is refused, never overwritten.

**Honest limit:** this is layered-input parallax only. Single-image parallax needs a
monocular depth-estimation model; that is a future external/GPU decision with its cost
stated before use, and nothing here fakes depth from one flat picture. On
documentary/evidence imagery, parallax can misrepresent the scene — keep it for
illustrative/generated scenes.

Automation: `clip.parallax {clips?, direction, strength, zoomPercent, dryRun}` —
`dryRun: true` returns per-layer depth, travel, scales, positions, confidence and
warnings and changes nothing.

## Link Callout to Track

Select the clip whose mask you tracked (**masks.track**), preview, then link. The
command reads the Mask Path keyframes, takes each path's centroid, maps it from source
pixels to sequence pixels through the clip's Motion transform, smooths and decimates
the path, and then either:

- **creates** a callout — pin on the tracked point, leader line, Arabic label
  (Noto Sans Arabic, navy pill) at the label offset — following the whole tracked span, or
- **moves your selected graphic clip** along the path with delta keyframes, preserving
  the layout you placed (select it together with the source clip).

| Setting | Default | Meaning |
|---|---|---|
| Callout label | (example text) | Label of a created callout; replace the example. Ignored when moving an existing graphic clip. |
| Label offset X / Y | 160 / −120 px | Where the label sits relative to the pin. |
| Path smoothing | 50 % | Zero-phase smoothing of the tracked path; 0 follows the raw mask centroids. |

Lost-track gaps (mask keyframes more than a second apart) are flagged as segments in
the preview and lower the confidence; the callout holds its position across a gap
rather than jumping. A graphic clip whose layer positions are already animated is
refused, never overwritten; afterwards the written keyframes are ordinary layer
Position keyframes you can edit or delete by hand.

**Honest limit:** Smart Reframe face tracks cannot be linked yet — they store crop
keyframes, not a subject point. To follow a face today, mask it and track the mask;
the same link then applies. Tracking runs on your own footage only and identifies
nobody.

Automation: `graphics.trackLink {sourceClip?, calloutClip?, label?, mask?, effect?,
offsetX, offsetY, smoothing, dryRun}` — `dryRun: true` returns the span, raw/smoothed
keyframe counts, lost segments, jitter before/after, confidence and warnings and
changes nothing.
