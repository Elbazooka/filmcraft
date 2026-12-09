//! YuNet face detection via tract (pure-Rust ONNX inference).
//!
//! The model file comes from the [`crate::models`] store (downloaded on request, SHA-256
//! verified, MIT licence) — it is never bundled. Input contract: BGR floats in `0..=255`,
//! dimensions padded to a multiple of 32 (see [`crate::decode::preprocess`]).

use std::path::Path;

use tract_onnx::prelude::*;

use crate::decode::{self, STRIDES, StrideOutputs};
use crate::{FaceBox, FaceDetector, VisionError, check_frame};

/// Detector tuning. Defaults match OpenCV's `FaceDetectorYN` reference
/// (score 0.6, NMS IoU 0.3); `input_size` is the longest side the frame is
/// scaled down to before inference (never upscaled).
#[derive(Clone, Copy, Debug)]
pub struct YuNetConfig {
    pub input_size: u32,
    pub score_threshold: f32,
    pub nms_threshold: f32,
    pub max_faces: usize,
}

impl Default for YuNetConfig {
    fn default() -> Self {
        YuNetConfig { input_size: 640, score_threshold: 0.6, nms_threshold: 0.3, max_faces: 64 }
    }
}

type Runnable = std::sync::Arc<TypedSimplePlan>;

/// YuNet detector holding one compiled tract plan per input shape seen
/// (analysis jobs decode at a fixed size, so this is normally one plan).
pub struct YuNetDetector {
    model: InferenceModel,
    config: YuNetConfig,
    plan: Option<(u32, u32, Runnable)>,
}

impl YuNetDetector {
    /// Load the YuNet ONNX model from `path` (from the model store).
    pub fn from_path(path: &Path, config: YuNetConfig) -> Result<Self, VisionError> {
        let model = tract_onnx::onnx().model_for_path(path).map_err(|e| VisionError::Model(format!("{}: {e}", path.display())))?;
        Ok(YuNetDetector { model, config, plan: None })
    }

    fn plan_for(&mut self, input_w: u32, input_h: u32) -> Result<&Runnable, VisionError> {
        let stale = self.plan.as_ref().is_none_or(|(w, h, _)| *w != input_w || *h != input_h);
        if stale {
            // The exported graph carries concrete 640x640 shape facts; clear them
            // (keeping datum types and constant values) so tract re-analyses the
            // graph at our input size instead of unifying against stale shapes.
            let mut model = self.model.clone();
            let input_node = model.input_outlets().map(|o| o.first().map(|o| o.node)).ok().flatten();
            for node in model.nodes_mut() {
                if Some(node.id) == input_node {
                    continue;
                }
                for output in &mut node.outputs {
                    output.fact.shape = Default::default();
                }
            }
            let typed = model
                .with_input_fact(0, f32::fact([1, 3, input_h as usize, input_w as usize]).into())
                .map_err(|e| VisionError::Model(format!("{e:?}")))?
                .into_optimized()
                .map_err(|e| VisionError::Model(format!("{e:?}")))?;
            let runnable = typed.into_runnable().map_err(|e| VisionError::Model(format!("{e:?}")))?;
            self.plan = Some((input_w, input_h, runnable));
        }
        match &self.plan {
            Some((_, _, plan)) => Ok(plan),
            None => Err(VisionError::Model("plan missing after build".into())),
        }
    }
}

impl FaceDetector for YuNetDetector {
    fn detect(&mut self, rgb: &[u8], width: u32, height: u32) -> Result<Vec<FaceBox>, VisionError> {
        check_frame(rgb, width, height)?;
        let geom = decode::input_geometry(width, height, self.config.input_size);
        let data = decode::preprocess(rgb, width, height, &geom);
        let tensor = Tensor::from_shape(&[1, 3, geom.input_h as usize, geom.input_w as usize], &data).map_err(|e| VisionError::Model(format!("{e:?}")))?;
        let plan = self.plan_for(geom.input_w, geom.input_h)?;
        let outputs = plan.run(tvec!(tensor.into())).map_err(|e| VisionError::Model(format!("{e:?}")))?;

        // Map the 12 graph outputs (cls/obj/bbox/kps per stride) by shape: for each stride
        // the cell count identifies the group, and within a group the channel count
        // identifies bbox (4) and kps (10); cls precedes obj in graph output order.
        let mut owned: Vec<(usize, Vec<f32>)> = Vec::new(); // (channels, values) in output order
        for out in &outputs {
            let view = out.to_plain_array_view::<f32>().map_err(|e| VisionError::Model(format!("{e:?}")))?;
            let shape = view.shape();
            let channels = *shape.last().unwrap_or(&0);
            owned.push((channels, view.iter().copied().collect()));
        }
        if owned.len() != STRIDES.len() * 4 {
            return Err(VisionError::Model(format!("expected {} YuNet outputs, got {}", STRIDES.len() * 4, owned.len())));
        }
        // Graph order is grouped by kind (cls_8, cls_16, cls_32, obj_8, ...), so output
        // index = kind * 3 + stride_index. Verify by cell counts before trusting it.
        let mut stride_outputs = Vec::new();
        for (si, &stride) in STRIDES.iter().enumerate() {
            let cols = geom.input_w / stride;
            let rows = geom.input_h / stride;
            let cells = (cols * rows) as usize;
            let pick = |kind: usize, channels: usize| -> Result<&[f32], VisionError> {
                let (ch, values) = &owned[kind * STRIDES.len() + si];
                if *ch != channels || values.len() != cells * channels {
                    return Err(VisionError::Model(format!(
                        "YuNet output layout mismatch at stride {stride}: expected {channels} channels x {cells} cells, got {ch} x {}",
                        values.len() / (*ch).max(1)
                    )));
                }
                Ok(values)
            };
            stride_outputs.push(StrideOutputs { stride, cols, rows, cls: pick(0, 1)?, obj: pick(1, 1)?, bbox: pick(2, 4)?, kps: pick(3, 10)? });
        }
        let candidates = decode::decode_candidates(&stride_outputs, self.config.score_threshold);
        let kept = decode::nms(candidates, self.config.nms_threshold, self.config.max_faces);
        Ok(kept.iter().map(|f| decode::to_frame_coords(f, &geom)).collect())
    }
}
