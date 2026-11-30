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

/// A 64-bit fingerprint of what a picture looks like (a "difference hash"): the
/// picture is shrunk to 9×8 grey blocks and each bit says whether a block is
/// brighter than the one to its right. The same picture from two websites gives
/// (nearly) the same bits whatever its size or compression.
pub fn fingerprint(buf: &SharedPixelBuffer<Rgb8Pixel>) -> u64 {
    let (w, h) = (buf.width() as usize, buf.height() as usize);
    if w < 9 || h < 8 {
        return 0;
    }
    let px = buf.as_slice();
    let mut grey = [[0u32; 9]; 8];
    for (by, row) in grey.iter_mut().enumerate() {
        let (y0, y1) = (by * h / 8, ((by + 1) * h / 8).max(by * h / 8 + 1));
        for (bx, cell) in row.iter_mut().enumerate() {
            let (x0, x1) = (bx * w / 9, ((bx + 1) * w / 9).max(bx * w / 9 + 1));
            let (mut sum, mut n) = (0u32, 0u32);
            // every 2nd pixel is plenty for an average
            for y in (y0..y1).step_by(2) {
                for x in (x0..x1).step_by(2) {
                    let p = px[y * w + x];
                    sum += (p.r as u32 * 3 + p.g as u32 * 6 + p.b as u32) / 10;
                    n += 1;
                }
            }
            *cell = sum / n.max(1);
        }
    }
    let mut bits = 0u64;
    for row in &grey {
        for x in 0..8 {
            bits = (bits << 1) | u64::from(row[x] > row[x + 1]);
        }
    }
    bits
}

/// Do two fingerprints show the same picture? Flat pictures (plain colours,
/// simple gradients) all look alike to a fingerprint, so they never match.
pub fn same_picture(a: u64, b: u64) -> bool {
    let detailed = |p: u64| (12..=52).contains(&p.count_ones());
    detailed(a) && detailed(b) && (a ^ b).count_ones() <= 3
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(w: u32, h: u32, f: impl Fn(f32, f32) -> u8) -> SharedPixelBuffer<Rgb8Pixel> {
        let mut buf = SharedPixelBuffer::<Rgb8Pixel>::new(w, h);
        for (i, p) in buf.make_mut_slice().iter_mut().enumerate() {
            let v = f((i as u32 % w) as f32 / w as f32, (i as u32 / w) as f32 / h as f32);
            *p = Rgb8Pixel { r: v, g: v, b: v };
        }
        buf
    }

    #[test]
    fn fingerprints_match_resized_copies_only() {
        let scene = |x: f32, y: f32| (((x * 7.0).sin() * (y * 5.0).cos() + 1.0) * 120.0) as u8;
        let other = |x: f32, y: f32| (((x * 3.0 + y * 9.0).cos() + 1.0) * 120.0) as u8;
        let (big, small) = (fingerprint(&picture(640, 360, scene)), fingerprint(&picture(300, 169, scene)));
        assert!(same_picture(big, small), "{big:064b}\n{small:064b}");
        assert!(!same_picture(big, fingerprint(&picture(640, 360, other))));
        // flat pictures never count as duplicates of each other
        let flat = fingerprint(&picture(640, 360, |_, _| 20));
        assert!(!same_picture(flat, flat));
    }
}
