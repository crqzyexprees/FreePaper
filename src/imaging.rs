use std::path::Path;

use anyhow::{Context, Result};
use slint::{Rgb8Pixel, SharedPixelBuffer};

/// Decode an image file and shrink it to fit within `max` px on its longest side.
/// CPU-heavy: call from `spawn_blocking`, never from the UI thread.
/// `SharedPixelBuffer` is `Send`; turn it into a `slint::Image` on the UI thread.
pub fn load_scaled(path: &Path, max: u32) -> Result<SharedPixelBuffer<Rgb8Pixel>> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let img = image::load_from_memory(&bytes)
        .with_context(|| format!("decoding {}", path.display()))?;
    let img = if img.width() > max || img.height() > max {
        img.thumbnail(max, max)
    } else {
        img
    };
    let rgb = img.to_rgb8();
    Ok(SharedPixelBuffer::clone_from_slice(rgb.as_raw(), rgb.width(), rgb.height()))
}
