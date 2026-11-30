//! Applying wallpapers through Plasma's scripting API over D-Bus
//! (the same call `qdbus-qt6 org.kde.plasmashell /PlasmaShell evaluateScript` makes).
//! Works on Wayland because plasmashell does the actual work.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

/// Set while testing: nothing is sent to Plasma, so the real desktop can't change.
/// (`XDG_*_HOME` sandboxes don't isolate Plasma — it is one desktop per session.)
pub const DRY_RUN_ENV: &str = "FREEPAPER_DRY_RUN";

async fn evaluate(script: String) -> Result<String> {
    if std::env::var_os(DRY_RUN_ENV).is_some() {
        eprintln!("[dry run] not sent to Plasma:\n{script}");
        return Ok(String::new());
    }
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
pub fn image_script(path: &Path) -> String {
    let uri = format!("file://{}", path.display());
    // JSON string encoding is valid JS string syntax, so the path can't break the script.
    let uri = serde_json::to_string(&uri).expect("string serialises");
    format!(
        r#"const uri = {uri};
for (const d of desktops()) {{
    d.wallpaperPlugin = "org.kde.image";
    d.currentConfigGroup = ["Wallpaper", "org.kde.image", "General"];
    d.writeConfig("Image", uri);
}}"#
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
pub fn video_script(path: &Path) -> String {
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
}}"#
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
    let tmp = gif.with_extension("gif.tmp.mp4");
    // Formats the graphics chip can decode, best first; ffmpeg's own default for
    // .mp4 can be old MPEG-4, which plays on the CPU only. `None` = that default.
    let mut last_error = String::new();
    for codec in [Some("libx264"), Some("libopenh264"), Some("libvpx-vp9"), None] {
        let mut cmd = tokio::process::Command::new("ffmpeg");
        cmd.args(["-y", "-loglevel", "error", "-i"]).arg(gif);
        if let Some(codec) = codec {
            cmd.args(["-c:v", codec]);
        }
        cmd.args(["-movflags", "+faststart", "-pix_fmt", "yuv420p", "-vf", &filters]).arg(&tmp);
        let out = cmd.output().await.context("running ffmpeg (needed to use a GIF as a wallpaper)")?;
        if out.status.success() {
            last_error.clear();
            break;
        }
        last_error = String::from_utf8_lossy(&out.stderr).trim().to_string();
    }
    if !last_error.is_empty() {
        let _ = tokio::fs::remove_file(&tmp).await;
        bail!("ffmpeg couldn't convert the GIF: {last_error}");
    }
    tokio::fs::rename(&tmp, &mp4).await?;
    Ok(mp4)
}

/// Set a picture, GIF or video file as the wallpaper on all screens.
pub async fn apply(path: &Path) -> Result<()> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
    if !crate::model::is_animated_ext(ext) {
        return evaluate(image_script(path)).await.map(|_| ());
    }
    if !video_plugin_installed() {
        bail!("animated wallpapers need the “{VIDEO_PLUGIN_NAME}” Plasma plugin — see Settings");
    }
    let video = if ext.eq_ignore_ascii_case("gif") { gif_to_mp4(path).await? } else { path.to_path_buf() };
    evaluate(video_script(&video)).await.map(|_| ())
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
    fn video_script_embeds_playlist_json() {
        let s = video_script(Path::new("/home/u/a \"b\".mp4"));
        assert!(s.contains(r#"d.writeConfig("MuteMode", 5);"#), "{s}");
        assert!(s.contains(VIDEO_PLUGIN));
        // a JSON list, encoded once more as a JS string literal
        assert!(s.contains(r#"[{\"enabled\":true,\"filename\":\"file:///home/u/a \\\"b\\\".mp4\"}]"#), "{s}");
    }

    #[test]
    fn script_escapes_path() {
        let s = image_script(Path::new("/home/u/Pictures/a \"b\".jpg"));
        assert!(s.contains(r#"const uri = "file:///home/u/Pictures/a \"b\".jpg";"#), "{s}");
        assert!(s.contains("org.kde.image"));
    }
}

#[cfg(test)]
mod live_tests {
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
