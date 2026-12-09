//! Vision analysis for FilmCraft's smart reframing (spec §14).
//!
//! - [`FaceDetector`]: the trait every face detector implements. It takes one packed-RGB frame
//!   and returns anonymous face boxes with 5 landmarks and a confidence. **Detection only** —
//!   no identification, no embeddings, no naming people, ever.
//! - [`models`]: the catalogue of downloadable vision models (source URL pinned to a revision,
//!   SHA-256, size, licence), where they live in the per-user data directory, and (feature
//!   `download`) the verified downloader. Weights are **never** bundled or committed; this
//!   mirrors the `filmcraft-speech` model store.
//! - [`yunet`] (feature `face-tracking`): YuNet face detection in pure Rust on tract (ONNX).
//!   The anchor decoding and NMS are pure functions in [`decode`], testable without the model.
//! - [`track`]: the pure tracking + crop-path engine — IoU association with birth/death
//!   hysteresis, One-Euro smoothing, dead-zone hold, velocity/acceleration caps, shot-cut
//!   resets, composition rules (eye-line, headroom, look-room, keep-out bands) and keyframe
//!   decimation with per-segment confidence. Pure functions over detection samples, so it is
//!   fully unit-testable headless.
//!
//! Face tracking runs on the user's own real footage and outputs only boxes and keyframes.
//! It must never feed generation of imagery that violates the project's modesty rule.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]

pub mod decode;
pub mod models;
pub mod track;
#[cfg(feature = "face-tracking")]
pub mod yunet;

use serde::Serialize;

/// One detected face in frame pixel coordinates (origin top-left).
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct FaceBox {
    /// Left edge, pixels.
    pub x: f32,
    /// Top edge, pixels.
    pub y: f32,
    /// Width, pixels.
    pub w: f32,
    /// Height, pixels.
    pub h: f32,
    /// Five landmarks in pixels: right eye, left eye, nose tip, right mouth corner,
    /// left mouth corner (YuNet order; "right" is the subject's right).
    pub landmarks: [(f32, f32); 5],
    /// Detection confidence in `0.0..=1.0`. Never presented as certainty.
    pub confidence: f32,
}

impl FaceBox {
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    pub fn area(&self) -> f32 {
        (self.w.max(0.0)) * (self.h.max(0.0))
    }

    /// Intersection-over-union with another box; 0 when disjoint or degenerate.
    pub fn iou(&self, other: &FaceBox) -> f32 {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = (self.x + self.w).min(other.x + other.w);
        let y1 = (self.y + self.h).min(other.y + other.h);
        let inter = (x1 - x0).max(0.0) * (y1 - y0).max(0.0);
        let union = self.area() + other.area() - inter;
        if union <= 0.0 { 0.0 } else { inter / union }
    }
}

/// Errors from vision analysis and the model store.
#[derive(Debug, thiserror::Error)]
pub enum VisionError {
    #[error("invalid frame: {0}")]
    InvalidFrame(String),
    #[error("model error: {0}")]
    Model(String),
    #[error("download failed: {0}")]
    Download(String),
    #[error("cancelled")]
    Cancelled,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// A face detector over single frames.
///
/// Implementations must be deterministic for a given frame and must not retain frame data
/// between calls beyond reusable scratch buffers.
pub trait FaceDetector {
    /// Detect faces in one packed-RGB frame (`rgb.len() == width * height * 3`, row-major,
    /// no padding). Boxes are in frame pixel coordinates, sorted by confidence descending.
    fn detect(&mut self, rgb: &[u8], width: u32, height: u32) -> Result<Vec<FaceBox>, VisionError>;
}

/// Whether this build can run face detection (feature `face-tracking`).
pub const fn available() -> bool {
    cfg!(feature = "face-tracking")
}

/// Load the detector for catalogue model `id` from `models_dir` (feature `face-tracking`).
/// The model must already be installed (see [`models::installed`]); weights are never bundled.
pub fn load(models_dir: &std::path::Path, id: &str) -> Result<Box<dyn FaceDetector + Send>, VisionError> {
    let m = models::find(id).ok_or_else(|| VisionError::Model(format!("unknown vision model \"{id}\"")))?;
    if !models::installed(models_dir, m) {
        return Err(VisionError::Model(format!("model \"{id}\" is not downloaded yet")));
    }
    #[cfg(feature = "face-tracking")]
    {
        let path = models::model_file(models_dir, m).ok_or_else(|| VisionError::Model(format!("model \"{id}\" has no single model file")))?;
        Ok(Box::new(yunet::YuNetDetector::from_path(&path, yunet::YuNetConfig::default())?))
    }
    #[cfg(not(feature = "face-tracking"))]
    {
        Err(VisionError::Model("built without the `face-tracking` feature".into()))
    }
}

/// Validate a packed-RGB frame buffer.
pub(crate) fn check_frame(rgb: &[u8], width: u32, height: u32) -> Result<(), VisionError> {
    if width == 0 || height == 0 {
        return Err(VisionError::InvalidFrame(format!("zero dimension {width}x{height}")));
    }
    let expected = width as usize * height as usize * 3;
    if rgb.len() != expected {
        return Err(VisionError::InvalidFrame(format!("expected {expected} RGB bytes for {width}x{height}, got {}", rgb.len())));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(x: f32, y: f32, w: f32, h: f32) -> FaceBox {
        FaceBox { x, y, w, h, landmarks: [(0.0, 0.0); 5], confidence: 0.9 }
    }

    #[test]
    fn iou_relations() {
        let a = face(0.0, 0.0, 100.0, 100.0);
        assert!((a.iou(&a) - 1.0).abs() < 1e-6);
        assert_eq!(a.iou(&face(200.0, 0.0, 100.0, 100.0)), 0.0);
        let half = a.iou(&face(50.0, 0.0, 100.0, 100.0));
        assert!(half > 0.3 && half < 0.4, "{half}");
    }

    #[test]
    fn frame_validation() {
        assert!(check_frame(&[0u8; 12], 2, 2).is_ok());
        assert!(check_frame(&[0u8; 11], 2, 2).is_err());
        assert!(check_frame(&[], 0, 2).is_err());
    }
}
