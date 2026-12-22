//! Applying wallpapers through Plasma's scripting API over D-Bus
//! (the same call `qdbus-qt6 org.kde.plasmashell /PlasmaShell evaluateScript` makes).
//! Works on Wayland because plasmashell does the actual work.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

/// Set while testing: nothing is sent to Plasma, so the real desktop can't change.
/// (`XDG_*_HOME` sandboxes don't isolate Plasma — it is one desktop per session.)
pub const DRY_RUN_ENV: &str = "FREEPAPER_DRY_RUN";

/// How a wallpaper whose shape differs from the screen's is shown.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Framing {
    /// fills the screen; Plasma cuts the middle out
    #[default]
    Fill,
    /// the whole picture, with the rest of the screen filled in around it
    Whole,
    /// fills the screen with a part the person chose: `at` is how far along the
    /// spare direction the part sits (0 = top or left, 1 = bottom or right),
    /// `screen` the screen's height ÷ width
    Crop { at: f32, screen: f32 },
}

/// Everything the person chose about how a wallpaper is shown.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Shown {
    pub framing: Framing,
    /// quarter turns clockwise
    pub turn: u8,
    /// enlarge a smaller wallpaper to this screen size (width, height) with a
    /// sharper scaler than the desktop's own
    pub upscale: Option<(u32, u32)>,
    /// redraw it bigger with the AI upscaler first
    pub ai: Option<Ai>,
    /// for a copy saved for a phone or tablet: the exact size (width, height) it
    /// comes out at, if it has the pixels or `upscale` says to enlarge it
    pub exact: Option<(u32, u32)>,
}

/// AI upscaling the person asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct Ai {
    pub engine: crate::upscale::Engine,
    /// 2 or 4 times the size
    pub by: u8,
    /// the screen's size: a result bigger than the screen is brought back down to it
    pub screen: Option<(u32, u32)>,
}

impl Shown {
    /// A copy of the file has to be made (the desktop can't do it by itself).
    fn remakes(&self) -> bool {
        !self.turn.is_multiple_of(4) || self.upscale.is_some() || self.ai.is_some() || matches!(self.framing, Framing::Crop { .. })
    }

    /// The size a `w`×`h` result is scaled to in the end. `None` = left as it is.
    fn final_size(&self, w: u32, h: u32) -> Option<(u32, u32)> {
        if let Some(exact) = self.exact {
            return exact_size(w, h, exact, self.upscale.is_some());
        }
        let cover = self.framing != Framing::Whole;
        // only the AI upscaler makes something bigger than was asked for
        let shrink = self.ai.as_ref().and_then(|ai| ai.screen).and_then(|screen| shrunk(w, h, screen, cover));
        shrink.or_else(|| self.upscale.and_then(|screen| upscaled(w, h, screen, cover)))
    }
}

/// The size of a copy for a device with an `exact` screen: that size, unless
/// the part is smaller and wasn't to be enlarged (`None` = keep its own pixels).
pub fn exact_size(w: u32, h: u32, exact: (u32, u32), enlarge: bool) -> Option<(u32, u32)> {
    // cutting rounds to even numbers, which can cost a pixel or two
    let enough = w + 2 >= exact.0 && h + 2 >= exact.1;
    ((enough || enlarge) && (w, h) != exact).then_some(exact)
}

/// The size a `w`×`h` wallpaper is enlarged to for a screen: filling it
/// (`cover`) or fitting inside it. `None` = it is big enough already.
pub fn upscaled(w: u32, h: u32, screen: (u32, u32), cover: bool) -> Option<(u32, u32)> {
    let (fx, fy) = (screen.0 as f32 / w.max(1) as f32, screen.1 as f32 / h.max(1) as f32);
    let by = if cover { fx.max(fy) } else { fx.min(fy) };
    (by > 1.05).then(|| (((w as f32 * by).round() as u32) & !1, ((h as f32 * by).round() as u32) & !1))
}

/// The size a wallpaper that is bigger than the screen is brought down to. `None` = it is not.
pub fn shrunk(w: u32, h: u32, screen: (u32, u32), cover: bool) -> Option<(u32, u32)> {
    let (fx, fy) = (screen.0 as f32 / w.max(1) as f32, screen.1 as f32 / h.max(1) as f32);
    let by = if cover { fx.max(fy) } else { fx.min(fy) };
    (by < 0.95).then(|| ((((w as f32 * by).round() as u32) & !1).max(2), (((h as f32 * by).round() as u32) & !1).max(2)))
}

impl Framing {
    /// Plasma's fill mode number (the same for pictures and the video plugin).
    fn fill_mode(self) -> u8 {
        if self == Framing::Whole { 1 } else { 2 }
    }
}

async fn evaluate(script: String) -> Result<String> {
    if std::env::var_os(DRY_RUN_ENV).is_some() {
        eprintln!("[dry run] not sent to Plasma:\n{script}");
        return Ok(String::new());
    }
    send(script).await
}

/// "2560x1440,2880x1800" → the biggest screen's (width, height).
pub fn parse_screens(text: &str) -> Option<(u32, u32)> {
    text.split(',')
        .filter_map(|s| {
            let (w, h) = s.trim().split_once('x')?;
            let (w, h): (u32, u32) = (w.parse().ok()?, h.parse().ok()?);
            (w > 0 && h > 0).then_some((w, h))
        })
        .max_by_key(|&(w, h)| w as u64 * h as u64)
}

/// The size of the biggest screen, as Plasma lays it out. Only reads, so it runs in a dry run too.
pub async fn screen_size() -> Option<(u32, u32)> {
    let script = "print(desktops().map(d => { const g = screenGeometry(d.screen); return g.width + 'x' + g.height; }).join(','))";
    parse_screens(&send(script.to_string()).await.ok()?)
}

/// The biggest screen-shaped box inside a `w`×`h` picture, slid `at` (0–1) along
/// the direction with room to spare: (x, y, width, height), all even numbers.
pub fn crop_box(w: u32, h: u32, screen: f32, at: f32) -> (u32, u32, u32, u32) {
    let even = |n: f32| (n.round() as u32) & !1;
    let at = at.clamp(0.0, 1.0);
    if h as f32 / w.max(1) as f32 > screen {
        let ch = even(w as f32 * screen).clamp(2, h.max(2));
        let spare = h.saturating_sub(ch);
        (0, even(spare as f32 * at).min(spare), w & !1, ch)
    } else {
        let cw = even(h as f32 / screen.max(0.01)).clamp(2, w.max(2));
        let spare = w.saturating_sub(cw);
        (even(spare as f32 * at).min(spare), 0, cw, h & !1)
    }
}

async fn send(script: String) -> Result<String> {
    let conn = zbus::Connection::session().await.context("connecting to session D-Bus")?;
    let reply = conn
        .call_method(
            Some("org.kde.plasmashell"),
            "/PlasmaShell",
            Some("org.kde.PlasmaShell"),
            "evaluateScript",
            &(script,),
        )
        .await
        .context("plasmashell evaluateScript failed (is Plasma running?)")?;
    Ok(reply.body().deserialize::<String>().unwrap_or_default())
}

/// The Plasma script that sets `path` as the image wallpaper on every desktop/monitor.
pub fn image_script(path: &Path, framing: Framing) -> String {
    let uri = format!("file://{}", path.display());
    // JSON string encoding is valid JS string syntax, so the path can't break the script.
    let uri = serde_json::to_string(&uri).expect("string serialises");
    format!(
        r#"const uri = {uri};
for (const d of desktops()) {{
    d.wallpaperPlugin = "org.kde.image";
    d.currentConfigGroup = ["Wallpaper", "org.kde.image", "General"];
    d.writeConfig("Image", uri);
    d.writeConfig("FillMode", {fill});{blur}
}}"#,
        fill = framing.fill_mode(),
        // the whole picture: its own blurred copy fills the rest, not a flat colour
        blur = if framing == Framing::Whole { "\n    d.writeConfig(\"Blur\", true);" } else { "" },
    )
}

/// The video wallpaper plugin FreePaper knows how to drive (Plasma has none built in).
pub const VIDEO_PLUGIN: &str = "luisbocanegra.smart.video.wallpaper.reborn";
pub const VIDEO_PLUGIN_NAME: &str = "Smart Video Wallpaper Reborn";
pub const VIDEO_PLUGIN_URL: &str = "https://github.com/luisbocanegra/plasma-smart-video-wallpaper-reborn#installing";

/// Is the video wallpaper plugin installed (for this user or system-wide)?
pub fn video_plugin_installed() -> bool {
    let mut roots = vec![PathBuf::from("/usr/share"), PathBuf::from("/usr/local/share")];
    roots.extend(dirs::data_dir());
    roots.iter().any(|r| r.join("plasma/wallpapers").join(VIDEO_PLUGIN).is_dir())
}

/// The Plasma script that plays `path` as a looping video wallpaper on every desktop.
pub fn video_script(path: &Path, framing: Framing) -> String {
    let uri = format!("file://{}", path.display());
    // The plugin stores its playlist as a JSON string.
    let list = serde_json::json!([{ "filename": uri, "enabled": true }]).to_string();
    let list = serde_json::to_string(&list).expect("string serialises");
    format!(
        r#"const videos = {list};
for (const d of desktops()) {{
    d.wallpaperPlugin = "{VIDEO_PLUGIN}";
    d.currentConfigGroup = ["Wallpaper", "{VIDEO_PLUGIN}", "General"];
    d.writeConfig("VideoUrls", videos);
    d.writeConfig("MuteMode", 5); // 5 = always muted: a wallpaper shouldn't make sound
    d.writeConfig("FillMode", {fill});
}}"#,
        fill = framing.fill_mode(),
    )
}

/// Below this many frames a second a GIF looks like a slideshow on the desktop.
const SMOOTH_BELOW_FPS: f64 = 30.0;
const SMOOTH_FPS: u32 = 60;

/// "50/7" → 7.14
pub fn parse_rate(text: &str) -> Option<f64> {
    let (n, d) = text.trim().split_once('/')?;
    let (n, d): (f64, f64) = (n.parse().ok()?, d.parse().ok()?);
    (d > 0.0 && n > 0.0).then_some(n / d)
}

/// How many frames a second the file plays at, if ffprobe can tell.
async fn frame_rate(file: &Path) -> Option<f64> {
    let out = tokio::process::Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=avg_frame_rate", "-of", "csv=p=0"])
        .arg(file)
        .output()
        .await
        .ok()?;
    parse_rate(&String::from_utf8_lossy(&out.stdout))
}

/// The ffmpeg picture filters for the conversion. Slow GIFs get in-between
/// frames (each one a blend of its neighbours) up to 60 a second, so motion
/// fades instead of jumping. Real motion estimation looks better but takes
/// about twenty minutes a GIF.
pub fn gif_filters(fps: Option<f64>) -> String {
    // even dimensions + yuv420p so every player accepts it
    let even = "scale=trunc(iw/2)*2:trunc(ih/2)*2";
    match fps {
        Some(f) if f < SMOOTH_BELOW_FPS => format!("minterpolate=fps={SMOOTH_FPS}:mi_mode=blend,{even}"),
        _ => even.to_string(),
    }
}

/// Plasma's video plugin can't play GIFs, so turn one into an mp4 next to it (once).
async fn gif_to_mp4(gif: &Path) -> Result<PathBuf> {
    let mp4 = gif.with_extension("gif.mp4");
    let filters = gif_filters(frame_rate(gif).await);
    if tokio::fs::try_exists(&mp4).await.unwrap_or(false) {
        // a conversion made before smoothing existed is done again
        let stale = filters.contains("minterpolate") && frame_rate(&mp4).await.is_some_and(|f| f < SMOOTH_BELOW_FPS);
        if !stale {
            return Ok(mp4);
        }
    }
    encode(gif, &filters, &mp4).await?;
    Ok(mp4)
}

/// Write `input` through ffmpeg's picture `filters` to the mp4 `out` (no sound).
async fn encode(input: &Path, filters: &str, out: &Path) -> Result<()> {
    encode_from(&[], input, filters, out).await
}

/// The same, with ffmpeg options for reading the input (a numbered run of pictures, say).
async fn encode_from(reading: &[&str], input: &Path, filters: &str, out: &Path) -> Result<()> {
    let tmp = out.with_extension("tmp.mp4");
    // Formats the graphics chip can decode, best first; ffmpeg's own default for
    // .mp4 can be old MPEG-4, which plays on the CPU only. `None` = that default.
    let mut last_error = String::new();
    for codec in [Some("libx264"), Some("libopenh264"), Some("libvpx-vp9"), None] {
        let mut cmd = tokio::process::Command::new("ffmpeg");
        cmd.args(["-y", "-loglevel", "error"]).args(reading).arg("-i").arg(input);
        if let Some(codec) = codec {
            cmd.args(["-c:v", codec]);
        }
        cmd.args(["-an", "-movflags", "+faststart", "-pix_fmt", "yuv420p", "-vf", filters]).arg(&tmp);
        let done = cmd.output().await.context("running ffmpeg (needed to convert or crop a GIF or video)")?;
        if done.status.success() {
            last_error.clear();
            break;
        }
        last_error = String::from_utf8_lossy(&done.stderr).trim().to_string();
    }
    if !last_error.is_empty() {
        let _ = tokio::fs::remove_file(&tmp).await;
        bail!("ffmpeg couldn't convert the file: {last_error}");
    }
    tokio::fs::rename(&tmp, out).await?;
    Ok(())
}

/// The last "crop=w:h:x:y" ffmpeg's cropdetect printed: the part of the frame
/// that is not black bars.
pub fn parse_cropdetect(log: &str) -> Option<(u32, u32, u32, u32)> {
    let found = log.rsplit("crop=").next().filter(|_| log.contains("crop="))?;
    let mut n = found.split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty()).map(|p| p.parse::<u32>().ok());
    let (w, h, x, y) = (n.next()??, n.next()??, n.next()??, n.next()??);
    (w >= 16 && h >= 16).then_some((x, y, w, h))
}

/// The picture inside a GIF or video, without black bars a site baked into it: (x, y, width, height).
async fn video_content(file: &Path) -> Result<(u32, u32, u32, u32)> {
    let probe = tokio::process::Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height", "-of", "csv=p=0:s=x"])
        .arg(file)
        .output()
        .await
        .context("running ffprobe")?;
    let text = String::from_utf8_lossy(&probe.stdout);
    let (w, h) = text.trim().lines().next().and_then(|l| l.split_once('x')).context("couldn't read the file's size")?;
    let (w, h): (u32, u32) = (w.trim().parse()?, h.trim().parse()?);
    let detect = tokio::process::Command::new("ffmpeg")
        .args(["-v", "info", "-nostdin", "-t", "4", "-i"])
        .arg(file)
        .args(["-vf", "cropdetect=24:2:0", "-an", "-f", "null", "-"])
        .output()
        .await;
    let bars = detect.ok().and_then(|o| parse_cropdetect(&String::from_utf8_lossy(&o.stderr)));
    Ok(match bars {
        // only real bars: a dark edge of a few pixels is part of the picture
        Some((x, y, cw, ch)) if cw <= w && ch <= h && (cw * 100 < w * 96 || ch * 100 < h * 96) => (x, y, cw, ch),
        _ => (0, 0, w, h),
    })
}

/// ffmpeg's picture filter for `turn` quarter turns clockwise ("" for none).
pub fn turn_filter(turn: u8) -> &'static str {
    match turn % 4 {
        1 => "transpose=1",
        2 => "hflip,vflip",
        3 => "transpose=2",
        _ => "",
    }
}

/// Make the file the desktop will show: `path` turned `turn` quarter turns
/// clockwise and, with `part` = (at, screen), cut down to the chosen
/// screen-shaped part. It goes into `crops`, which is emptied of older ones
/// first: only the one on the desktop is needed.
async fn shaped_file(path: &Path, shown: &Shown, crops: &Path) -> Result<PathBuf> {
    let turn = shown.turn % 4;
    let part = match shown.framing {
        Framing::Crop { at, screen } => Some((at, screen)),
        _ => None,
    };
    let cover = shown.framing != Framing::Whole;
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("wallpaper");
    let cut = part.map(|(at, screen)| format!("-{:03}-{:04}", (at.clamp(0.0, 1.0) * 100.0).round() as u32, (screen * 1000.0).round() as u32));
    let big = shown.upscale.map(|(w, h)| format!("-u{w}x{h}{}", if cover { "" } else { "f" }));
    let ai = shown.ai.as_ref().map(|ai| format!("-ai{}", crate::upscale::scale(ai.by)));
    let name = format!("{stem}-t{turn}{}{}{}", cut.unwrap_or_default(), big.unwrap_or_default(), ai.unwrap_or_default());
    let out = crops.join(format!("{name}.{}", made_ext(&ext)));
    tokio::fs::create_dir_all(crops).await?;
    if let Ok(mut old) = tokio::fs::read_dir(crops).await {
        while let Ok(Some(entry)) = old.next_entry().await {
            let path = entry.path();
            if path.is_dir() {
                let _ = tokio::fs::remove_dir_all(&path).await;
            } else if path != out {
                let _ = tokio::fs::remove_file(&path).await;
            }
        }
    }
    if tokio::fs::try_exists(&out).await.unwrap_or(false) {
        return Ok(out);
    }
    // pictures in and out of the AI upscaler pass through here
    let work = crops.join(".work");
    let made = make_shaped(path, shown, &ext, &work, &out).await;
    let _ = tokio::fs::remove_dir_all(&work).await;
    made.map(|()| out)
}

/// What a remade file is: videos and GIFs become mp4, PNG stays, the rest JPEG.
fn made_ext(ext: &str) -> &'static str {
    if crate::model::is_animated_ext(ext) {
        "mp4"
    } else if ext == "png" {
        "png"
    } else {
        "jpg"
    }
}

async fn make_shaped(path: &Path, shown: &Shown, ext: &str, work: &Path, out: &Path) -> Result<()> {
    let turn = shown.turn % 4;
    let part = match shown.framing {
        Framing::Crop { at, screen } => Some((at, screen)),
        _ => None,
    };
    if crate::model::is_animated_ext(ext) {
        shaped_video(path, shown, turn, part, ext, work, out).await
    } else {
        shaped_picture(path, shown, turn, part, work, out).await
    }
}

/// Save a copy of `path` cut the way the person chose as `folder`/`name`.<ext>,
/// for use elsewhere: nothing is sent to Plasma, and the cut-out on the desktop
/// (in its own folder, see `shaped_file`) is left alone.
pub async fn save_shaped(path: &Path, shown: &Shown, folder: &Path, name: &str) -> Result<PathBuf> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    let out = folder.join(format!("{name}.{}", made_ext(&ext)));
    if tokio::fs::try_exists(&out).await.unwrap_or(false) {
        return Ok(out); // the very same cut was saved before
    }
    // made in a hidden folder first, so a half-written file never looks finished
    let work = folder.join(".work");
    tokio::fs::create_dir_all(&work).await?;
    let half = work.join(format!("made.{}", made_ext(&ext)));
    let mut made = make_shaped(path, shown, &ext, &work, &half).await;
    if made.is_ok() {
        made = tokio::fs::rename(&half, &out).await.map_err(Into::into);
    }
    let _ = tokio::fs::remove_dir_all(&work).await;
    made.map(|()| out)
}

#[allow(clippy::too_many_arguments)]
async fn shaped_video(
    path: &Path,
    shown: &Shown,
    turn: u8,
    part: Option<(f32, f32)>,
    ext: &str,
    work: &Path,
    out: &Path,
) -> Result<()> {
    // black bars a site baked in go first, then the turn, then the chosen part
    let (cx, cy, cw, ch) = video_content(path).await?;
    let mut filters = vec![format!("crop={cw}:{ch}:{cx}:{cy}")];
    if turn != 0 {
        filters.push(turn_filter(turn).to_string());
    }
    let (tw, th) = if turn % 2 == 1 { (ch, cw) } else { (cw, ch) };
    let (mut fw, mut fh) = (tw, th);
    if let Some((at, screen)) = part {
        let (x, y, w, h) = crop_box(tw, th, screen, at);
        filters.push(format!("crop={w}:{h}:{x}:{y}"));
        (fw, fh) = (w, h);
    }
    let Some(ai) = &shown.ai else {
        if let Some((w, h)) = shown.final_size(fw, fh) {
            filters.push(format!("scale={w}:{h}:flags=lanczos"));
        }
        // even sizes, and smoothing for a slow GIF
        filters.push(gif_filters(if ext == "gif" { frame_rate(path).await } else { None }));
        return encode(path, &filters.join(","), out).await;
    };
    // every frame becomes a picture, is redrawn bigger, and the pictures become a video again
    let (frames, bigger) = (work.join("in"), work.join("out"));
    tokio::fs::create_dir_all(&frames).await?;
    tokio::fs::create_dir_all(&bigger).await?;
    let split = tokio::process::Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-an", "-vf", &filters.join(","), "-frames:v", &(crate::upscale::MAX_FRAMES + 1).to_string()])
        .arg(frames.join("%06d.png"))
        .output()
        .await
        .context("running ffmpeg")?;
    if !split.status.success() {
        bail!("ffmpeg couldn't read the frames: {}", String::from_utf8_lossy(&split.stderr).trim());
    }
    let count = std::fs::read_dir(&frames).map(|d| d.count()).unwrap_or(0);
    if count > crate::upscale::MAX_FRAMES {
        bail!("this clip is too long for AI upscaling (more than {} frames) — use “Enlarge” instead", crate::upscale::MAX_FRAMES);
    }
    crate::upscale::enlarge(&ai.engine, &frames, &bigger, ai.by).await?;
    let by = crate::upscale::scale(ai.by) as u32;
    let (bw, bh) = (fw * by, fh * by);
    let mut last = Vec::new();
    if let Some((w, h)) = shown.final_size(bw, bh) {
        last.push(format!("scale={w}:{h}:flags=lanczos"));
    }
    last.push(gif_filters(None));
    let rate = format!("{:.3}", frame_rate(path).await.unwrap_or(30.0));
    encode_from(&["-framerate", &rate], &bigger.join("%06d.png"), &last.join(","), out).await
}

async fn shaped_picture(
    path: &Path,
    shown: &Shown,
    turn: u8,
    part: Option<(f32, f32)>,
    work: &Path,
    out: &Path,
) -> Result<()> {
    let save = |img: image::DynamicImage, to: &Path| -> Result<()> {
        if to.extension().is_some_and(|e| e == "png") {
            img.save(to)?;
        } else {
            let file = std::io::BufWriter::new(std::fs::File::create(to)?);
            img.to_rgb8().write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(file, 95))?;
        }
        Ok(())
    };
    let sizing = shown.clone();
    let resized = move |img: image::DynamicImage| match sizing.final_size(img.width(), img.height()) {
        Some((w, h)) => img.resize_exact(w, h, image::imageops::FilterType::Lanczos3),
        None => img,
    };
    // with AI upscaling the turned and cut picture goes to the upscaler first
    let (small, bigger) = (work.join("in.png"), work.join("out.png"));
    let first = if shown.ai.is_some() { small.clone() } else { out.to_path_buf() };
    if shown.ai.is_some() {
        tokio::fs::create_dir_all(work).await?;
    }
    let (from, direct) = (path.to_path_buf(), shown.ai.is_none());
    let resize = resized.clone();
    tokio::task::spawn_blocking(move || -> Result<()> {
        let img = image::open(&from).with_context(|| format!("this kind of picture can't be turned or cropped ({})", from.display()))?;
        let img = match turn {
            1 => img.rotate90(),
            2 => img.rotate180(),
            3 => img.rotate270(),
            _ => img,
        };
        let img = match part {
            Some((at, screen)) => {
                let (x, y, w, h) = crop_box(img.width(), img.height(), screen, at);
                img.crop_imm(x, y, w, h)
            }
            None => img,
        };
        save(if direct { resize(img) } else { img }, &first)
    })
    .await??;
    let Some(ai) = &shown.ai else { return Ok(()) };
    crate::upscale::enlarge(&ai.engine, &small, &bigger, ai.by).await?;
    let to = out.to_path_buf();
    tokio::task::spawn_blocking(move || -> Result<()> {
        let img = image::open(&bigger).context("the upscaler gave no picture back")?;
        save(resized(img), &to)
    })
    .await??;
    Ok(())
}

/// Set a picture, GIF or video file as the wallpaper on all screens.
pub async fn apply(path: &Path) -> Result<()> {
    apply_framed(path, &Shown::default(), Path::new("")).await
}

/// The same, shown the way the person chose. A turned, cut-out or enlarged copy is made in `crops`.
pub async fn apply_framed(path: &Path, shown: &Shown, crops: &Path) -> Result<()> {
    let framing = shown.framing;
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
    let animated = crate::model::is_animated_ext(ext);
    if animated && !video_plugin_installed() {
        bail!("animated wallpapers need the “{VIDEO_PLUGIN_NAME}” Plasma plugin — see Settings");
    }
    if shown.remakes() {
        let made = shaped_file(path, shown, crops).await?;
        let script = if animated { video_script(&made, framing) } else { image_script(&made, framing) };
        return evaluate(script).await.map(|_| ());
    }
    if !animated {
        return evaluate(image_script(path, framing)).await.map(|_| ());
    }
    let video = if ext.eq_ignore_ascii_case("gif") { gif_to_mp4(path).await? } else { path.to_path_buf() };
    evaluate(video_script(&video, framing)).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_gifs_get_in_between_frames() {
        assert!((parse_rate("50/7\n").unwrap() - 7.14).abs() < 0.01);
        assert_eq!(parse_rate("0/0"), None);
        assert!(gif_filters(Some(7.14)).starts_with("minterpolate=fps=60:mi_mode=blend,scale="));
        assert!(gif_filters(Some(50.0)).starts_with("scale=") && gif_filters(None).starts_with("scale="));
    }

    #[test]
    fn a_copy_is_only_enlarged_when_asked() {
        let phone = (1080, 2400);
        assert_eq!(exact_size(1728, 3840, phone, false), Some(phone)); // brought down
        assert_eq!(exact_size(1080, 2400, phone, false), None); // is that size
        assert_eq!(exact_size(1078, 2400, phone, false), Some(phone)); // rounding
        assert_eq!(exact_size(486, 1080, phone, false), None); // too small: kept
        assert_eq!(exact_size(486, 1080, phone, true), Some(phone));
        // without `exact`, sizes are chosen as before
        let desktop = Shown { upscale: Some((2560, 1600)), ..Shown::default() };
        assert_eq!(desktop.final_size(1280, 800), Some((2560, 1600)));
        assert_eq!(Shown::default().final_size(8000, 5000), None);
    }

    #[tokio::test]
    async fn saving_a_copy_leaves_the_desktops_cut_out_alone() {
        let dir = std::env::temp_dir().join(format!("freepaper-copy-{}", std::process::id()));
        let crops = dir.join(".crops");
        std::fs::create_dir_all(&crops).unwrap();
        std::fs::write(crops.join("on-the-desktop.jpg"), b"x").unwrap();
        // left half red, right half blue
        let wide = image::RgbImage::from_fn(1600, 900, |x, _| if x < 800 { image::Rgb([200, 0, 0]) } else { image::Rgb([0, 0, 200]) });
        let file = dir.join("wide.png");
        wide.save(&file).unwrap();

        let screen = 800.0 / 360.0;
        let shown = |at| Shown { framing: Framing::Crop { at, screen }, exact: Some((360, 800)), ..Shown::default() };
        let left = save_shaped(&file, &shown(0.0), &dir.join("Phone"), "a").await.unwrap();
        let right = save_shaped(&file, &shown(1.0), &dir.join("Phone"), "b").await.unwrap();
        assert_eq!(left, dir.join("Phone/a.png"));
        let (l, r) = (image::open(&left).unwrap().to_rgb8(), image::open(&right).unwrap().to_rgb8());
        assert_eq!((l.dimensions(), r.dimensions()), ((360, 800), (360, 800)));
        assert!(l.get_pixel(180, 400)[0] > 150 && r.get_pixel(180, 400)[2] > 150);

        // a small part keeps its own pixels
        let big = Shown { framing: Framing::Crop { at: 0.5, screen }, exact: Some((1080, 2400)), ..Shown::default() };
        let small = save_shaped(&file, &big, &dir.join("Phone"), "c").await.unwrap();
        assert_eq!(image::image_dimensions(&small).unwrap().1, 900);

        assert!(crops.join("on-the-desktop.jpg").exists());
        assert!(!dir.join("Phone/.work").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_chosen_part_is_screen_shaped_and_inside_the_picture() {
        // a phone picture on a 16:10 screen: full width, a band chosen by height
        assert_eq!(crop_box(1080, 1920, 0.625, 0.0), (0, 0, 1080, 674));
        assert_eq!(crop_box(1080, 1920, 0.625, 1.0), (0, 1246, 1080, 674));
        assert_eq!(crop_box(1080, 1920, 0.625, 0.5), (0, 622, 1080, 674));
        // a very wide picture: full height, a part chosen sideways
        assert_eq!(crop_box(3440, 1440, 0.625, 1.0), (1136, 0, 2304, 1440));
        // already the screen's shape: all of it, whatever was chosen
        assert_eq!(crop_box(1920, 1200, 0.625, 0.7), (0, 0, 1920, 1200));
        assert_eq!(crop_box(304, 540, 0.625, 2.0).1 + 190, 540);

        assert_eq!(parse_screens("2560x1440,2880x1800"), Some((2880, 1800)));
        assert_eq!(parse_screens("1920x1080"), Some((1920, 1080)));
        // enlarging: to cover the screen, to fit inside it, or not at all
        assert_eq!(upscaled(304, 190, (2560, 1600), true), Some((2560, 1600)));
        assert_eq!(upscaled(540, 960, (2560, 1600), false), Some((900, 1600)));
        assert_eq!(upscaled(1080, 1920, (2560, 1600), false), None);
        assert_eq!(upscaled(3840, 2400, (2560, 1600), true), None);
        // after AI upscaling: back down to the screen when it overshot
        assert_eq!(shrunk(4320, 2700, (2880, 1800), true), Some((2880, 1800)));
        assert_eq!(shrunk(2880, 1800, (2880, 1800), true), None);
        assert_eq!(parse_screens(""), None);
        let log = "[Parsed_cropdetect_0 @ 0x1] x1:328 crop=300:540:330:0\n[Parsed_cropdetect_0 @ 0x1] t:1 crop=304:540:328:0\nframe= 60";
        assert_eq!(parse_cropdetect(log), Some((328, 0, 304, 540)));
        assert_eq!(parse_cropdetect("no bars here"), None);
    }

    #[test]
    fn video_script_embeds_playlist_json() {
        let s = video_script(Path::new("/home/u/a \"b\".mp4"), Framing::Fill);
        assert!(s.contains(r#"d.writeConfig("FillMode", 2);"#), "{s}");
        assert!(s.contains(r#"d.writeConfig("MuteMode", 5);"#), "{s}");
        assert!(s.contains(VIDEO_PLUGIN));
        // a JSON list, encoded once more as a JS string literal
        assert!(s.contains(r#"[{\"enabled\":true,\"filename\":\"file:///home/u/a \\\"b\\\".mp4\"}]"#), "{s}");
    }

    #[test]
    fn script_escapes_path() {
        let s = image_script(Path::new("/home/u/Pictures/a \"b\".jpg"), Framing::Fill);
        assert!(s.contains(r#"d.writeConfig("FillMode", 2);"#) && !s.contains("Blur"), "{s}");
        let whole = image_script(Path::new("/a.jpg"), Framing::Whole);
        assert!(whole.contains(r#"d.writeConfig("FillMode", 1);"#) && whole.contains(r#"d.writeConfig("Blur", true);"#), "{whole}");
        assert!(s.contains(r#"const uri = "file:///home/u/Pictures/a \"b\".jpg";"#), "{s}");
        assert!(s.contains("org.kde.image"));
    }
}

#[cfg(test)]
mod live_tests {
    /// Makes a wide test video with a phone-shaped picture between black bars
    /// (what DesktopHut serves), cuts a screen-shaped part out of it, and does
    /// the same for a tall still. Needs ffmpeg; touches nothing outside a temp folder.
    /// A made-up wide clip saved for a phone: an mp4 of that exact size.
    #[tokio::test]
    #[ignore]
    async fn live_copy_of_a_clip() {
        use super::{Framing, Shown, save_shaped};
        let dir = std::env::temp_dir().join(format!("freepaper-clip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("clip.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc=size=1280x720:rate=30:duration=1"])
            .arg(&clip)
            .status()
            .unwrap();
        assert!(made.success());
        let shown = Shown {
            framing: Framing::Crop { at: 0.5, screen: 640.0 / 360.0 },
            exact: Some((360, 640)),
            ..Shown::default()
        };
        let copy = save_shaped(&clip, &shown, &dir.join("Phone"), "clip").await.unwrap();
        let size = std::process::Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height", "-of", "csv=p=0:s=x"])
            .arg(&copy)
            .output()
            .unwrap();
        assert_eq!(copy, dir.join("Phone/clip.mp4"));
        assert_eq!(String::from_utf8_lossy(&size.stdout).trim(), "360x640");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    #[ignore = "runs ffmpeg"]
    async fn live_crop() {
        let shown = |turn, at: Option<f32>, upscale| super::Shown {
            framing: at.map_or(super::Framing::Fill, |at| super::Framing::Crop { at, screen: 0.625 }),
            turn,
            upscale,
            ai: None,
            exact: None,
        };
        let dir = std::env::temp_dir().join(format!("freepaper-crop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("clip.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc=size=304x540:rate=24:duration=2"])
            .args(["-vf", "pad=960:540:328:0:black", "-pix_fmt", "yuv420p"])
            .arg(&clip)
            .status()
            .unwrap();
        assert!(made.success());
        assert_eq!(super::video_content(&clip).await.unwrap(), (328, 0, 304, 540));
        let crops = dir.join(".crops");
        let part = super::shaped_file(&clip, &shown(0, Some(0.5), None), &crops).await.unwrap();
        // the part is the picture's full width and screen-shaped: the bars are gone
        let size = std::process::Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height", "-of", "csv=p=0:s=x"])
            .arg(&part)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&size.stdout).trim(), "304x190");

        let still = dir.join("tall.png");
        image::RgbImage::from_pixel(300, 600, image::Rgb([200, 30, 30])).save(&still).unwrap();
        let cut = super::shaped_file(&still, &shown(0, Some(1.0), None), &crops).await.unwrap();
        assert_eq!(image::image_dimensions(&cut).unwrap(), (300, 188));
        // a phone picture laid on its side, and the phone clip too
        let side = super::shaped_file(&still, &shown(1, None, None), &crops).await.unwrap();
        assert_eq!(image::image_dimensions(&side).unwrap(), (600, 300));
        let side = super::shaped_file(&clip, &shown(3, Some(0.5), None), &crops).await.unwrap();
        let size = std::process::Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height", "-of", "csv=p=0:s=x"])
            .arg(&side)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&size.stdout).trim(), "486x304");
        assert_eq!(super::turn_filter(6), "hflip,vflip");
        // enlarged to a 1280×800 screen: the cut-out part fills it exactly
        let big = super::shaped_file(&still, &shown(0, Some(0.5), Some((1280, 800))), &crops).await.unwrap();
        assert_eq!(image::image_dimensions(&big).unwrap(), (1280, 802));
        let big = super::shaped_file(&clip, &shown(0, Some(0.5), Some((1280, 800))), &crops).await.unwrap();
        let size = std::process::Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height", "-of", "csv=p=0:s=x"])
            .arg(&big)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&size.stdout).trim(), "1280x800");
        // only the newest cut-out is kept
        assert_eq!(std::fs::read_dir(&crops).unwrap().count(), 1);
        println!("screen size: {:?}", super::screen_size().await);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Talks to the running plasmashell with a read-only script.
    /// Run with: cargo test -- --ignored
    #[tokio::test]
    #[ignore]
    async fn dbus_roundtrip() {
        let out = super::evaluate("print(desktops().map(d => d.wallpaperPlugin).join(','))".into())
            .await
            .unwrap();
        assert!(out.contains("org.kde."), "unexpected reply: {out:?}");
    }
}
