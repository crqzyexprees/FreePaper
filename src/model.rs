use serde::{Deserialize, Serialize};

/// A wallpaper from any source, normalised to one shape.
/// Stored as JSON in the favorites/history tables, so keep fields additive.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Item {
    /// Globally unique, prefixed with the source: e.g. `wallhaven-yjzykg`.
    pub id: String,
    pub source: String,
    /// Human-facing page for the wallpaper.
    pub page_url: String,
    /// Full-resolution file.
    pub full_url: String,
    pub thumb_url: String,
    pub width: u32,
    pub height: u32,
    pub file_size: u64,
    #[serde(default)]
    pub category: String,
    /// Attribution shown in the preview, e.g. "Photo by Jane on Unsplash".
    #[serde(default)]
    pub credit: String,
    /// Unsplash asks apps to hit this endpoint when a photo is downloaded.
    #[serde(default)]
    pub download_ping: Option<String>,
    /// Medium-size image (~1280–1920px) for hover peeks; empty → use `full_url`.
    #[serde(default)]
    pub preview_url: String,
}

impl Item {
    /// What the hover peek downloads: a medium image when the site offers one.
    pub fn peek_url(&self) -> &str {
        if self.preview_url.is_empty() { &self.full_url } else { &self.preview_url }
    }

    pub fn label(&self) -> String {
        let mut s = if self.width > 0 {
            format!("{}×{}", self.width, self.height)
        } else {
            String::new()
        };
        if self.file_size > 0 {
            s.push_str(&format!(" · {}", human_size(self.file_size)));
        }
        format!("{s} · {}", self.source).trim_start_matches(" · ").to_string()
    }

    pub fn info(&self) -> String {
        let mut parts = vec![format!("{}×{}", self.width, self.height)];
        if self.file_size > 0 {
            parts.push(human_size(self.file_size));
        }
        parts.push(self.source.clone());
        if !self.category.is_empty() {
            parts.push(self.category.clone());
        }
        parts.join("  ·  ")
    }
}

/// File extension from a URL path, defaulting to `jpg`.
pub fn url_ext(url: &str) -> &str {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let last = path.rsplit('/').next().unwrap_or(path);
    match last.rsplit_once('.') {
        Some((_, ext)) if !ext.is_empty() && ext.len() <= 5 => ext,
        _ => "jpg",
    }
}

pub fn human_size(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    if bytes == 0 {
        "?".into()
    } else if (bytes as f64) < MB {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{:.1} MB", bytes as f64 / MB)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ext_from_url() {
        assert_eq!(url_ext("https://w.wallhaven.cc/full/yj/wallhaven-yjzykg.jpg"), "jpg");
        assert_eq!(url_ext("https://x/y/z.png?size=2"), "png");
        assert_eq!(url_ext("https://x/y/noext"), "jpg");
    }

    #[test]
    fn sizes() {
        assert_eq!(human_size(0), "?");
        assert_eq!(human_size(2048), "2 KB");
        assert_eq!(human_size(1868697), "1.8 MB");
    }
}
