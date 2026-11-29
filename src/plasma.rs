//! Applying wallpapers through Plasma's scripting API over D-Bus
//! (the same call `qdbus-qt6 org.kde.plasmashell /PlasmaShell evaluateScript` makes).
//! Works on Wayland because plasmashell does the actual work.

use std::path::Path;

use anyhow::{Context, Result};

async fn evaluate(script: String) -> Result<String> {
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

/// Set a static image as the wallpaper on all screens.
pub async fn apply_image(path: &Path) -> Result<()> {
    evaluate(image_script(path)).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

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
