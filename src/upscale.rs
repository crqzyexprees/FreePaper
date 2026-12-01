//! AI upscaling: redrawing a small wallpaper at 2× or 4× its size with a
//! program that runs on the graphics chip (waifu2x-ncnn-vulkan, MIT).
//!
//! FreePaper does not ship it. The person presses Install; the one release
//! named here is downloaded from its maker's GitHub page, checked against the
//! checksum GitHub publishes for it, and unpacked into FreePaper's own data
//! folder. A copy the person installed themselves (on `PATH`) is used as is.
//! Nothing here runs unless the person turns AI upscaling on for a wallpaper.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

pub const NAME: &str = "waifu2x";
pub const PAGE: &str = "https://github.com/nihui/waifu2x-ncnn-vulkan";
const BINARY: &str = "waifu2x-ncnn-vulkan";
/// The pictures it was trained on: drawn art, which most wallpapers here are.
const MODEL: &str = "models-cunet";
const URL: &str = "https://github.com/nihui/waifu2x-ncnn-vulkan/releases/download/20250915/waifu2x-ncnn-vulkan-20250915-linux.zip";
pub const DOWNLOAD_BYTES: u64 = 36_658_685;
const SHA256: &str = "848e0fba55657d34da90b775b8139e9806dc754798b029f95e106ba8850a731f";
/// A clip longer than this many frames is refused: it would take hours.
pub const MAX_FRAMES: usize = 1800;

/// An upscaler ready to run.
#[derive(Debug, Clone, PartialEq)]
pub struct Engine {
    pub binary: PathBuf,
    /// its models folder
    pub models: PathBuf,
}

/// Where FreePaper keeps the copy it installed.
pub fn home(data: &Path) -> PathBuf {
    data.join("upscaler")
}

/// The program inside an unpacked release (it sits in a folder named after the release).
fn find_in(dir: &Path) -> Option<Engine> {
    let mut stack = vec![(dir.to_path_buf(), 0)];
    while let Some((at, depth)) = stack.pop() {
        for entry in std::fs::read_dir(&at).ok()?.flatten() {
            let path = entry.path();
            let plain = path.symlink_metadata().is_ok_and(|m| m.is_file());
            if plain && path.file_name().is_some_and(|n| n == BINARY) && at.join(MODEL).is_dir() {
                return Some(Engine { binary: path, models: at.join(MODEL) });
            }
            if path.is_dir() && depth < 2 {
                stack.push((path, depth + 1));
            }
        }
    }
    None
}

/// The upscaler FreePaper installed, else one the person installed themselves.
pub fn find(data: &Path) -> Option<Engine> {
    find_in(&home(data)).or_else(|| {
        std::env::var_os("PATH").and_then(|paths| {
            std::env::split_paths(&paths).map(|dir| dir.join(BINARY)).find(|p| p.is_file()).and_then(|binary| {
                // a packaged copy keeps its models next to the program or under share/
                let beside = binary.parent()?.join(MODEL);
                let shared = binary.parent()?.parent()?.join("share").join(BINARY).join(MODEL);
                [beside, shared].into_iter().find(|m| m.is_dir()).map(|models| Engine { binary: binary.clone(), models })
            })
        })
    })
}

async fn run(cmd: &mut tokio::process::Command) -> Result<String> {
    let name = cmd.as_std().get_program().to_string_lossy().into_owned();
    let out = cmd.output().await.with_context(|| format!("running {name}"))?;
    if !out.status.success() {
        bail!("{name} failed: {}", String::from_utf8_lossy(&out.stderr).trim().lines().last().unwrap_or_default());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Download, check and unpack the upscaler. `scratch` holds the download meanwhile.
pub async fn install(http: &reqwest::Client, data: &Path, scratch: &Path) -> Result<Engine> {
    tokio::fs::create_dir_all(scratch).await?;
    let zip = scratch.join("upscaler.zip");
    let _ = tokio::fs::remove_file(&zip).await;
    let fetched = async {
        crate::net::download(http, URL, &zip, |_| {}).await.context("downloading the upscaler")?;
        // only the exact file this version of FreePaper was written for is ever run
        let sum = run(tokio::process::Command::new("sha256sum").arg(&zip)).await?;
        if sum.split_whitespace().next() != Some(SHA256) {
            bail!("the download is not the file FreePaper expected (checksum differs) — nothing was installed");
        }
        let listing = run(tokio::process::Command::new("unzip").arg("-Z1").arg(&zip)).await?;
        crate::packs::check_entries(&listing)?;
        let staging = data.join("upscaler.new");
        let _ = tokio::fs::remove_dir_all(&staging).await;
        tokio::fs::create_dir_all(&staging).await?;
        run(tokio::process::Command::new("unzip").arg("-q").arg("-o").arg(&zip).arg("-d").arg(&staging)).await?;
        let checked = staging.clone();
        tokio::task::spawn_blocking(move || crate::packs::scrub(&checked)).await??;
        let Some(found) = find_in(&staging) else {
            let _ = tokio::fs::remove_dir_all(&staging).await;
            bail!("the download did not hold the upscaler — nothing was installed");
        };
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&found.binary, std::fs::Permissions::from_mode(0o755)).await?;
        }
        let _ = tokio::fs::remove_dir_all(home(data)).await;
        tokio::fs::rename(&staging, home(data)).await?;
        find_in(&home(data)).context("the upscaler was unpacked but can't be found")
    }
    .await;
    let _ = tokio::fs::remove_file(&zip).await;
    fetched
}

/// Delete the copy FreePaper installed (never one the person installed themselves).
pub fn remove(data: &Path) -> Result<()> {
    match std::fs::remove_dir_all(home(data)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).context("removing the upscaler"),
    }
}

/// The scale the program is asked for: it knows 2 and 4.
pub fn scale(asked: u8) -> u8 {
    if asked >= 4 { 4 } else { 2 }
}

/// What to run to upscale `from` into `to` (two pictures, or two folders of PNGs).
pub fn command(engine: &Engine, from: &Path, to: &Path, by: u8) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(&engine.binary);
    cmd.arg("-i").arg(from).arg("-o").arg(to);
    cmd.args(["-n", "0", "-s", &scale(by).to_string(), "-f", "png", "-m"]).arg(&engine.models);
    cmd.kill_on_drop(true);
    cmd
}

/// Upscale one picture (or every PNG in a folder) into `to`.
pub async fn enlarge(engine: &Engine, from: &Path, to: &Path, by: u8) -> Result<()> {
    run(&mut command(engine, from, to, by))
        .await
        .map(|_| ())
        .context("AI upscaling didn't work (it needs a graphics chip with Vulkan)")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_is_found_only_with_its_models() {
        let data = std::env::temp_dir().join(format!("freepaper-upscale-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let release = home(&data).join("waifu2x-ncnn-vulkan-20250915-linux");
        std::fs::create_dir_all(&release).unwrap();
        std::fs::write(release.join(BINARY), b"x").unwrap();
        assert_eq!(find_in(&home(&data)), None); // no models beside it
        std::fs::create_dir_all(release.join(MODEL)).unwrap();
        let engine = find_in(&home(&data)).unwrap();
        assert_eq!((engine.binary.clone(), engine.models.clone()), (release.join(BINARY), release.join(MODEL)));

        let cmd = command(&engine, Path::new("/in.png"), Path::new("/out.png"), 3);
        let args: Vec<_> = cmd.as_std().get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args[..10], ["-i", "/in.png", "-o", "/out.png", "-n", "0", "-s", "2", "-f", "png"]);
        assert_eq!((scale(4), scale(8), scale(1)), (4, 4, 2));

        remove(&data).unwrap();
        remove(&data).unwrap(); // already gone is fine
        assert_eq!(find_in(&home(&data)), None);
        assert!(URL.starts_with("https://github.com/nihui/") && SHA256.len() == 64);
        let _ = std::fs::remove_dir_all(&data);
    }
}
