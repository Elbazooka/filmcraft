//! Spike/benchmark tool: run YuNet on a binary PPM (P6) image.
//!
//! Usage: `cargo run -p filmcraft-vision --features face-tracking --example detect -- \
//!         <model.onnx> <image.ppm> [input_size] [runs]`
//!
//! Prints detected faces (frame coordinates) and per-run inference timing.

use std::time::Instant;

use filmcraft_vision::FaceDetector;
use filmcraft_vision::yunet::{YuNetConfig, YuNetDetector};

fn read_ppm(path: &str) -> (Vec<u8>, u32, u32) {
    let bytes = std::fs::read(path).expect("read ppm");
    // Minimal P6 parser: magic, width, height, maxval, single whitespace, raster.
    let mut tokens = Vec::new();
    let mut i = 0;
    while tokens.len() < 4 {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes[i] == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        let start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        tokens.push(std::str::from_utf8(&bytes[start..i]).expect("ppm header utf8").to_string());
    }
    i += 1; // single whitespace after maxval
    assert_eq!(tokens[0], "P6", "only binary PPM supported");
    let w: u32 = tokens[1].parse().expect("width");
    let h: u32 = tokens[2].parse().expect("height");
    assert_eq!(tokens[3], "255", "only maxval 255 supported");
    (bytes[i..i + (w * h * 3) as usize].to_vec(), w, h)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let model = args.get(1).expect("usage: detect <model.onnx> <image.ppm> [input_size] [runs]");
    let image = args.get(2).expect("usage: detect <model.onnx> <image.ppm> [input_size] [runs]");
    let input_size: u32 = args.get(3).map(|s| s.parse().expect("input_size")).unwrap_or(640);
    let runs: usize = args.get(4).map(|s| s.parse().expect("runs")).unwrap_or(20);

    let (rgb, w, h) = read_ppm(image);
    let config = YuNetConfig { input_size, ..YuNetConfig::default() };
    let mut detector = YuNetDetector::from_path(std::path::Path::new(model), config).expect("load model");

    let mut times = Vec::new();
    let mut faces = Vec::new();
    for run in 0..=runs {
        let t0 = Instant::now();
        faces = detector.detect(&rgb, w, h).expect("detect");
        let dt = t0.elapsed().as_secs_f64() * 1000.0;
        if run > 0 {
            times.push(dt); // first run includes plan compilation
        } else {
            println!("first run (incl. plan compile): {dt:.1} ms");
        }
    }
    times.sort_by(|a, b| a.total_cmp(b));
    let median = times[times.len() / 2];
    println!(
        "image {w}x{h}, input_size {input_size}: {} face(s), median {median:.1} ms/run over {runs} runs (min {:.1}, max {:.1})",
        faces.len(),
        times[0],
        times[times.len() - 1]
    );
    for f in &faces {
        println!(
            "  face x={:.1} y={:.1} w={:.1} h={:.1} conf={:.3} landmarks={:?}",
            f.x,
            f.y,
            f.w,
            f.h,
            f.confidence,
            f.landmarks.map(|(x, y)| (x.round(), y.round()))
        );
    }
}
