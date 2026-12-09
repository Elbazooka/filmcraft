//! Pure YuNet post-processing: anchor decoding, non-maximum suppression and frame
//! preprocessing geometry. No inference runtime here, so all of it is unit-testable
//! without the model file.
//!
//! YuNet (OpenCV Zoo, `face_detection_yunet_2023mar`) is an anchor-free detector with
//! three feature strides (8, 16, 32). For each stride it emits four tensors over the
//! feature map, row-major: `cls` (1 channel), `obj` (1), `bbox` (4: centre offsets and
//! log size, in stride units) and `kps` (10: five landmark offsets, in stride units).
//! The graph already applies sigmoid to `cls`/`obj`; the detection score is
//! `sqrt(cls * obj)`, matching OpenCV's `FaceDetectorYN` reference implementation.

use crate::FaceBox;

/// Feature strides YuNet emits, in output order.
pub const STRIDES: [u32; 3] = [8, 16, 32];

/// Raw per-stride outputs for one frame, borrowed from the inference runtime.
pub struct StrideOutputs<'a> {
    pub stride: u32,
    /// Feature-map width in cells (`input_width / stride`).
    pub cols: u32,
    /// Feature-map height in cells (`input_height / stride`).
    pub rows: u32,
    /// Classification scores, `rows * cols` values in `0..=1`.
    pub cls: &'a [f32],
    /// Objectness scores, `rows * cols` values in `0..=1`.
    pub obj: &'a [f32],
    /// Box regressions, `rows * cols * 4` values.
    pub bbox: &'a [f32],
    /// Landmark regressions, `rows * cols * 10` values.
    pub kps: &'a [f32],
}

/// Decode all stride outputs into candidate boxes in *model-input* pixel coordinates,
/// keeping those at or above `score_threshold`, sorted by confidence descending.
/// Malformed tensor lengths yield no candidates from that stride rather than panicking:
/// a corrupt model must fail closed (no faces), never crash the editor.
pub fn decode_candidates(outputs: &[StrideOutputs], score_threshold: f32) -> Vec<FaceBox> {
    let mut out = Vec::new();
    for o in outputs {
        let cells = (o.cols as usize).checked_mul(o.rows as usize).unwrap_or(0);
        if o.stride == 0 || cells == 0 || o.cls.len() < cells || o.obj.len() < cells || o.bbox.len() < cells * 4 || o.kps.len() < cells * 10 {
            continue;
        }
        let s = o.stride as f32;
        for idx in 0..cells {
            let score = (o.cls[idx].clamp(0.0, 1.0) * o.obj[idx].clamp(0.0, 1.0)).sqrt();
            if !score.is_finite() || score < score_threshold {
                continue;
            }
            let col = (idx as u32 % o.cols) as f32;
            let row = (idx as u32 / o.cols) as f32;
            let b = &o.bbox[idx * 4..idx * 4 + 4];
            let cx = (col + b[0]) * s;
            let cy = (row + b[1]) * s;
            // Clamp the log-size so a corrupt tensor cannot produce absurd boxes.
            let w = b[2].clamp(-4.0, 8.0).exp() * s;
            let h = b[3].clamp(-4.0, 8.0).exp() * s;
            if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
                continue;
            }
            let k = &o.kps[idx * 10..idx * 10 + 10];
            let mut landmarks = [(0.0f32, 0.0f32); 5];
            for (i, lm) in landmarks.iter_mut().enumerate() {
                *lm = ((col + k[i * 2]) * s, (row + k[i * 2 + 1]) * s);
            }
            out.push(FaceBox { x: cx - w / 2.0, y: cy - h / 2.0, w, h, landmarks, confidence: score });
        }
    }
    out.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
    out
}

/// Greedy non-maximum suppression: keep the most confident box, drop every later box
/// whose IoU with a kept box exceeds `iou_threshold`. Input must be confidence-sorted
/// (as [`decode_candidates`] returns); output keeps that order, capped at `max_faces`.
pub fn nms(candidates: Vec<FaceBox>, iou_threshold: f32, max_faces: usize) -> Vec<FaceBox> {
    let mut kept: Vec<FaceBox> = Vec::new();
    for cand in candidates {
        if kept.len() >= max_faces {
            break;
        }
        if kept.iter().all(|k| k.iou(&cand) <= iou_threshold) {
            kept.push(cand);
        }
    }
    kept
}

/// Geometry mapping a source frame to the model input.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InputGeometry {
    /// Source → resized scale factor (never above 1: we do not upscale).
    pub scale: f32,
    /// Resized width before padding.
    pub resized_w: u32,
    /// Resized height before padding.
    pub resized_h: u32,
    /// Model input width (resized width padded up to a multiple of 32).
    pub input_w: u32,
    /// Model input height (resized height padded up to a multiple of 32).
    pub input_h: u32,
}

/// Compute the input geometry: longest side scaled down to at most `input_size`,
/// then padded (right/bottom, zeros) to a multiple of 32 as YuNet requires.
pub fn input_geometry(frame_w: u32, frame_h: u32, input_size: u32) -> InputGeometry {
    let longest = frame_w.max(frame_h).max(1) as f32;
    let scale = (input_size.max(32) as f32 / longest).min(1.0);
    let resized_w = ((frame_w as f32 * scale).round() as u32).max(1);
    let resized_h = ((frame_h as f32 * scale).round() as u32).max(1);
    let pad32 = |v: u32| v.div_ceil(32) * 32;
    InputGeometry { scale, resized_w, resized_h, input_w: pad32(resized_w), input_h: pad32(resized_h) }
}

/// Build the model input tensor: packed RGB frame → bilinear-resized, zero-padded,
/// BGR channel order, float values in `0..=255`, NCHW layout (batch 1).
/// Returns `3 * input_w * input_h` floats.
pub fn preprocess(rgb: &[u8], frame_w: u32, frame_h: u32, geom: &InputGeometry) -> Vec<f32> {
    let (iw, ih) = (geom.input_w as usize, geom.input_h as usize);
    let mut tensor = vec![0.0f32; 3 * iw * ih];
    let (fw, fh) = (frame_w as usize, frame_h as usize);
    if fw == 0 || fh == 0 || rgb.len() < fw * fh * 3 {
        return tensor;
    }
    // Bilinear sample with pixel-centre alignment, matching common resize conventions.
    let x_ratio = fw as f32 / geom.resized_w.max(1) as f32;
    let y_ratio = fh as f32 / geom.resized_h.max(1) as f32;
    for y in 0..geom.resized_h as usize {
        let src_y = ((y as f32 + 0.5) * y_ratio - 0.5).clamp(0.0, (fh - 1) as f32);
        let y0 = src_y.floor() as usize;
        let y1 = (y0 + 1).min(fh - 1);
        let wy = src_y - y0 as f32;
        for x in 0..geom.resized_w as usize {
            let src_x = ((x as f32 + 0.5) * x_ratio - 0.5).clamp(0.0, (fw - 1) as f32);
            let x0 = src_x.floor() as usize;
            let x1 = (x0 + 1).min(fw - 1);
            let wx = src_x - x0 as f32;
            for c in 0..3 {
                // Output channel c is BGR: source channel 2-c.
                let sc = 2 - c;
                let p00 = rgb[(y0 * fw + x0) * 3 + sc] as f32;
                let p01 = rgb[(y0 * fw + x1) * 3 + sc] as f32;
                let p10 = rgb[(y1 * fw + x0) * 3 + sc] as f32;
                let p11 = rgb[(y1 * fw + x1) * 3 + sc] as f32;
                let top = p00 + (p01 - p00) * wx;
                let bottom = p10 + (p11 - p10) * wx;
                tensor[c * iw * ih + y * iw + x] = top + (bottom - top) * wy;
            }
        }
    }
    tensor
}

/// Map a box from model-input coordinates back to source-frame coordinates.
pub fn to_frame_coords(face: &FaceBox, geom: &InputGeometry) -> FaceBox {
    let inv = 1.0 / geom.scale;
    FaceBox {
        x: face.x * inv,
        y: face.y * inv,
        w: face.w * inv,
        h: face.h * inv,
        landmarks: face.landmarks.map(|(x, y)| (x * inv, y * inv)),
        confidence: face.confidence,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One stride-8 output over a 4x3 map with a single hot cell at (col 2, row 1).
    fn hot_stride() -> (Vec<f32>, Vec<f32>, Vec<f32>, Vec<f32>) {
        let cells = 12;
        let mut cls = vec![0.0; cells];
        let mut obj = vec![0.0; cells];
        let mut bbox = vec![0.0; cells * 4];
        let mut kps = vec![0.0; cells * 10];
        let idx = 1 * 4 + 2;
        cls[idx] = 0.81;
        obj[idx] = 1.0;
        // Centre offset (0.5, 0.25), size exp(1.0)*8 wide, exp(0.5)*8 tall.
        bbox[idx * 4..idx * 4 + 4].copy_from_slice(&[0.5, 0.25, 1.0, 0.5]);
        for i in 0..5 {
            kps[idx * 10 + i * 2] = 0.1 * i as f32;
            kps[idx * 10 + i * 2 + 1] = 0.2;
        }
        (cls, obj, bbox, kps)
    }

    #[test]
    fn decode_hot_cell() {
        let (cls, obj, bbox, kps) = hot_stride();
        let out = [StrideOutputs { stride: 8, cols: 4, rows: 3, cls: &cls, obj: &obj, bbox: &bbox, kps: &kps }];
        let faces = decode_candidates(&out, 0.6);
        assert_eq!(faces.len(), 1);
        let f = faces[0];
        // score = sqrt(0.81 * 1.0) = 0.9
        assert!((f.confidence - 0.9).abs() < 1e-6);
        // centre = ((2+0.5)*8, (1+0.25)*8) = (20, 10)
        assert!((f.center().0 - 20.0).abs() < 1e-4);
        assert!((f.center().1 - 10.0).abs() < 1e-4);
        assert!(f.w > f.h && f.w > 8.0);
        // Landmark 0 at ((2+0)*8, (1+0.2)*8) = (16, 9.6)
        assert!((f.landmarks[0].0 - 16.0).abs() < 1e-4);
        assert!((f.landmarks[0].1 - 9.6).abs() < 1e-4);
    }

    #[test]
    fn decode_below_threshold_and_malformed() {
        let (cls, obj, bbox, kps) = hot_stride();
        let out = [StrideOutputs { stride: 8, cols: 4, rows: 3, cls: &cls, obj: &obj, bbox: &bbox, kps: &kps }];
        assert!(decode_candidates(&out, 0.95).is_empty());
        // Truncated tensors: no candidates, no panic.
        let bad = [StrideOutputs { stride: 8, cols: 4, rows: 3, cls: &cls[..3], obj: &obj, bbox: &bbox, kps: &kps }];
        assert!(decode_candidates(&bad, 0.1).is_empty());
        // NaN scores never become faces.
        let mut cls_nan = cls.clone();
        cls_nan[6] = f32::NAN;
        let nan = [StrideOutputs { stride: 8, cols: 4, rows: 3, cls: &cls_nan, obj: &obj, bbox: &bbox, kps: &kps }];
        assert!(decode_candidates(&nan, 0.1).is_empty());
    }

    #[test]
    fn nms_suppresses_overlaps_keeps_distinct() {
        let mk = |x: f32, conf: f32| FaceBox { x, y: 0.0, w: 100.0, h: 100.0, landmarks: [(0.0, 0.0); 5], confidence: conf };
        let kept = nms(vec![mk(0.0, 0.95), mk(10.0, 0.9), mk(300.0, 0.8)], 0.3, 10);
        assert_eq!(kept.len(), 2);
        assert!((kept[0].confidence - 0.95).abs() < 1e-6);
        assert!((kept[1].x - 300.0).abs() < 1e-6);
        // Cap respected.
        assert_eq!(nms(vec![mk(0.0, 0.9), mk(300.0, 0.8), mk(600.0, 0.7)], 0.3, 2).len(), 2);
    }

    #[test]
    fn geometry_scales_and_pads() {
        // 1920x1080 at input 640: scale 1/3, resized 640x360, padded height to 384.
        let g = input_geometry(1920, 1080, 640);
        assert!((g.scale - 1.0 / 3.0).abs() < 1e-6);
        assert_eq!((g.resized_w, g.resized_h), (640, 360));
        assert_eq!((g.input_w, g.input_h), (640, 384));
        // Small frames are not upscaled.
        let g = input_geometry(320, 240, 640);
        assert_eq!(g.scale, 1.0);
        assert_eq!((g.input_w, g.input_h), (320, 256));
        // Odd sizes pad to multiples of 32.
        let g = input_geometry(100, 50, 640);
        assert_eq!((g.input_w % 32, g.input_h % 32), (0, 0));
    }

    #[test]
    fn preprocess_bgr_order_and_padding() {
        // 2x1 frame: red pixel, green pixel. No scaling (input 640 > frame).
        let rgb = [255u8, 0, 0, 0, 255, 0];
        let g = input_geometry(2, 1, 640);
        let t = preprocess(&rgb, 2, 1, &g);
        let plane = (g.input_w * g.input_h) as usize;
        assert_eq!(t.len(), 3 * plane);
        // B plane: both pixels have blue 0.
        assert_eq!(t[0], 0.0);
        assert_eq!(t[1], 0.0);
        // G plane: 0 then 255.
        assert_eq!(t[plane], 0.0);
        assert_eq!(t[plane + 1], 255.0);
        // R plane: 255 then 0.
        assert_eq!(t[2 * plane], 255.0);
        assert_eq!(t[2 * plane + 1], 0.0);
        // Padding region is zero.
        assert!(t[2..g.input_w as usize].iter().all(|&v| v == 0.0));
    }

    #[test]
    fn frame_coords_round_trip() {
        let g = input_geometry(1920, 1080, 640);
        let f = FaceBox { x: 30.0, y: 60.0, w: 90.0, h: 120.0, landmarks: [(60.0, 90.0); 5], confidence: 0.8 };
        let back = to_frame_coords(&f, &g);
        assert!((back.x - 90.0).abs() < 1e-3);
        assert!((back.w - 270.0).abs() < 1e-3);
        assert!((back.landmarks[0].0 - 180.0).abs() < 1e-3);
    }
}
