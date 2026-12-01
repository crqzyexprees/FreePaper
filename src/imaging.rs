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

/// The moving sample shown in the Preview: this many seconds…
const MOTION_SECONDS: u32 = 5;
/// …at this many frames a second…
pub const MOTION_FPS: u32 = 12;
/// …no wider than this.
const MOTION_WIDTH: u32 = 720;

/// The first seconds of a GIF or video as small frames, to play in the Preview.
/// `src` is a file path or an http(s) address — ffmpeg reads only as much of a
/// remote file as those seconds need, so a big video isn't downloaded to watch it.
pub async fn motion_frames(src: &str) -> Result<Vec<SharedPixelBuffer<Rgb8Pixel>>> {
    let mut cmd = tokio::process::Command::new("ffmpeg");
    cmd.args(["-v", "error", "-nostdin"]);
    if src.starts_with("http") {
        // a stalled connection gives up after 15 s
        cmd.args(["-user_agent", concat!("FreePaper/", env!("CARGO_PKG_VERSION")), "-rw_timeout", "15000000"]);
    }
    let filters = format!("fps={MOTION_FPS},scale='min({MOTION_WIDTH},iw)':-2");
    cmd.args(["-t", &MOTION_SECONDS.to_string(), "-i", src, "-an", "-vf", &filters])
        .args(["-f", "image2pipe", "-c:v", "ppm", "-"])
        .kill_on_drop(true);
    let out = tokio::time::timeout(std::time::Duration::from_secs(60), cmd.output())
        .await
        .context("the file took too long to read")?
        .context("running ffmpeg (needed to play videos and GIFs)")?;
    let frames = ppm_frames(&out.stdout);
    if frames.is_empty() {
        anyhow::bail!("no frames could be read: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(trim_bars(frames))
}

/// The part of the frames that is picture, not black: (x, y, width, height).
/// `None` when nothing but black was found.
fn content_box(frames: &[SharedPixelBuffer<Rgb8Pixel>]) -> Option<(u32, u32, u32, u32)> {
    const DARK: u8 = 28;
    let first = frames.first()?;
    let (w, h) = (first.width() as usize, first.height() as usize);
    let (mut left, mut top, mut right, mut bottom) = (w, h, 0usize, 0usize);
    // a dozen frames spread over the clip say enough
    for frame in frames.iter().step_by((frames.len() / 12).max(1)) {
        if frame.width() as usize != w || frame.height() as usize != h {
            return None;
        }
        for (y, row) in frame.as_bytes().chunks_exact(w * 3).enumerate() {
            let lit = |x: usize| row[x * 3..x * 3 + 3].iter().any(|&c| c > DARK);
            let Some(first_lit) = (0..w).find(|&x| lit(x)) else { continue };
            let last_lit = (0..w).rfind(|&x| lit(x)).unwrap_or(first_lit);
            (left, right) = (left.min(first_lit), right.max(last_lit + 1));
            (top, bottom) = (top.min(y), bottom.max(y + 1));
        }
    }
    (right > left && bottom > top).then(|| (left as u32, top as u32, (right - left) as u32, (bottom - top) as u32))
}

/// Cut away black bars that are part of the file itself (a phone wallpaper some
/// sites serve inside a wide video). Thin dark edges are left alone.
fn trim_bars(frames: Vec<SharedPixelBuffer<Rgb8Pixel>>) -> Vec<SharedPixelBuffer<Rgb8Pixel>> {
    let Some((x, y, w, h)) = content_box(&frames) else { return frames };
    let (fw, fh) = (frames[0].width(), frames[0].height());
    let real_bars = w * 100 < fw * 96 || h * 100 < fh * 96;
    if !real_bars || w < 16 || h < 16 {
        return frames;
    }
    frames
        .iter()
        .map(|frame| {
            let mut cut = SharedPixelBuffer::<Rgb8Pixel>::new(w, h);
            let rows = frame.as_bytes().chunks_exact(fw as usize * 3).skip(y as usize);
            for (to, from) in cut.make_mut_bytes().chunks_exact_mut(w as usize * 3).zip(rows) {
                to.copy_from_slice(&from[x as usize * 3..(x + w) as usize * 3]);
            }
            cut
        })
        .collect()
}

/// Split a stream of binary PPM pictures ("P6 <width> <height> 255" + RGB bytes).
fn ppm_frames(mut data: &[u8]) -> Vec<SharedPixelBuffer<Rgb8Pixel>> {
    let mut frames = Vec::new();
    while let Some((width, height, body)) = ppm_header(data) {
        let len = width as usize * height as usize * 3;
        if len == 0 || body.len() < len {
            break;
        }
        frames.push(SharedPixelBuffer::clone_from_slice(&body[..len], width, height));
        data = &body[len..];
    }
    frames
}

/// (width, height, what follows the header) of one PPM picture.
fn ppm_header(data: &[u8]) -> Option<(u32, u32, &[u8])> {
    let mut at = 0;
    let mut word = || {
        while data.get(at)?.is_ascii_whitespace() {
            at += 1;
        }
        let start = at;
        while !data.get(at)?.is_ascii_whitespace() {
            at += 1;
        }
        std::str::from_utf8(&data[start..at]).ok()
    };
    if word()? != "P6" {
        return None;
    }
    let (width, height, max) = (word()?.parse().ok()?, word()?.parse().ok()?, word()?);
    // one whitespace byte separates the header from the pixels
    (max == "255").then(|| (width, height, &data[at + 1..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baked_in_black_bars_are_cut_away() {
        // 80×20, picture only in the middle 30 columns
        let frame = |shade: u8| {
            let mut f = SharedPixelBuffer::<Rgb8Pixel>::new(80, 20);
            for (i, px) in f.make_mut_bytes().chunks_exact_mut(3).enumerate() {
                let x = i % 80;
                px.fill(if (25..55).contains(&x) { shade } else { 6 });
            }
            f
        };
        let cut = trim_bars(vec![frame(200), frame(90)]);
        assert_eq!((cut.len(), cut[0].width(), cut[0].height()), (2, 30, 20));
        assert!(cut[1].as_bytes().iter().all(|&c| c == 90));
        // no bars, or nothing but black: left as it is
        let mut full = SharedPixelBuffer::<Rgb8Pixel>::new(40, 20);
        full.make_mut_bytes().fill(120);
        assert_eq!(trim_bars(vec![full])[0].width(), 40);
        assert_eq!(trim_bars(vec![SharedPixelBuffer::<Rgb8Pixel>::new(40, 20)])[0].width(), 40);
    }

    fn picture(w: u32, h: u32, f: impl Fn(f32, f32) -> u8) -> SharedPixelBuffer<Rgb8Pixel> {
        let mut buf = SharedPixelBuffer::<Rgb8Pixel>::new(w, h);
        for (i, p) in buf.make_mut_slice().iter_mut().enumerate() {
            let v = f((i as u32 % w) as f32 / w as f32, (i as u32 / w) as f32 / h as f32);
            *p = Rgb8Pixel { r: v, g: v, b: v };
        }
        buf
    }

    #[test]
    fn ppm_stream_is_split_into_frames() {
        let mut stream = b"P6\n2 1\n255\n".to_vec();
        stream.extend([1, 2, 3, 4, 5, 6]);
        stream.extend(b"P6\n1 1\n255\n");
        stream.extend([10, 10, 10]); // 0x0a bytes right after the header
        stream.extend(b"P6\n2 2\n255\n\x01"); // cut short
        let frames = ppm_frames(&stream);
        assert_eq!(frames.len(), 2);
        assert_eq!((frames[0].width(), frames[0].height()), (2, 1));
        assert_eq!(frames[1].as_bytes(), [10, 10, 10]);
        assert!(ppm_frames(b"GIF89a").is_empty());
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
