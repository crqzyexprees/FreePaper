//! Per-device settings: which sources are on, API keys, Reddit login, auto-change.
//! Stored at ~/.config/FreePaper/config.json with 0600 permissions, since it
//! holds API keys and a Reddit refresh token.

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::sources::{Auth, Creds, SourceKind, reddit};

pub const DEFAULT_SUBREDDITS: &str = "wallpaper, wallpapers, WidescreenWallpaper, ImaginaryLandscapes";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Config {
    /// Source id → enabled. Missing means enabled.
    #[serde(default)]
    pub enabled: BTreeMap<String, bool>,
    /// Source id → API key.
    #[serde(default)]
    pub keys: BTreeMap<String, String>,
    #[serde(default)]
    pub reddit: RedditConfig,
    #[serde(default)]
    pub auto: AutoConfig,
    /// Opt-in to NSFW results where a site supports it (18+).
    #[serde(default)]
    pub show_nsfw: bool,
    /// Grid columns; 0 = fit to window width.
    #[serde(default)]
    pub columns: u32,
    /// Theme id from `theme::THEMES`.
    #[serde(default = "default_theme")]
    pub theme: String,
}

fn default_theme() -> String {
    crate::theme::DEFAULT.to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RedditConfig {
    #[serde(default)]
    pub client_id: String,
    #[serde(default = "default_subreddits")]
    pub subreddits: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
}

fn default_subreddits() -> String {
    DEFAULT_SUBREDDITS.into()
}

impl Default for RedditConfig {
    fn default() -> Self {
        RedditConfig { client_id: String::new(), subreddits: default_subreddits(), refresh_token: None, username: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Pool {
    #[default]
    Favorites,
    Downloads,
    /// Fresh wallpapers from the selected sites.
    Sources,
}

impl Pool {
    /// Must match the pool ComboBox in `ui/app.slint`.
    pub const ALL: [Pool; 3] = [Pool::Favorites, Pool::Downloads, Pool::Sources];
}

/// Must match the interval ComboBox in `ui/app.slint`.
pub const INTERVALS_MIN: [u32; 6] = [15, 30, 60, 180, 720, 1440];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutoConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_interval")]
    pub interval_minutes: u32,
    #[serde(default)]
    pub pool: Pool,
}

fn default_interval() -> u32 {
    60
}

impl Default for AutoConfig {
    fn default() -> Self {
        AutoConfig { enabled: false, interval_minutes: default_interval(), pool: Pool::default() }
    }
}

impl Config {
    /// Missing or unreadable config falls back to defaults (and says why).
    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(s) => serde_json::from_str(&s).unwrap_or_else(|e| {
                eprintln!("ignoring malformed {}: {e}", path.display());
                Config::default()
            }),
            Err(_) => Config::default(),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let tmp = path.with_extension("json.tmp");
        {
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp)
                .with_context(|| format!("writing {}", tmp.display()))?;
            f.write_all(serde_json::to_string_pretty(self)?.as_bytes())?;
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn is_enabled(&self, kind: SourceKind) -> bool {
        self.enabled.get(kind.id()).copied().unwrap_or(true)
    }

    pub fn key(&self, kind: SourceKind) -> Option<String> {
        self.keys.get(kind.id()).map(|k| k.trim().to_string()).filter(|k| !k.is_empty())
    }

    /// Has whatever credentials the source needs.
    pub fn is_ready(&self, kind: SourceKind) -> bool {
        match kind.auth() {
            Auth::None => true,
            Auth::ApiKey => self.key(kind).is_some(),
            Auth::RedditLogin => self.reddit_logged_in(),
        }
    }

    pub fn reddit_logged_in(&self) -> bool {
        !self.reddit.client_id.trim().is_empty() && self.reddit.refresh_token.is_some()
    }

    pub fn reddit_session(&self) -> Option<reddit::Session> {
        let token = self.reddit.refresh_token.clone()?;
        let client_id = self.reddit.client_id.trim().to_string();
        if client_id.is_empty() {
            return None;
        }
        Some(reddit::Session::new(client_id, token, reddit::parse_subreddits(&self.reddit.subreddits)))
    }

    /// Sources that are switched on and have credentials, in display order.
    pub fn active_sources(&self) -> Vec<SourceKind> {
        SourceKind::ALL.into_iter().filter(|&k| self.is_enabled(k) && self.is_ready(k)).collect()
    }

    pub fn creds(&self, kind: SourceKind, reddit: Option<&reddit::Session>) -> Creds {
        Creds { key: self.key(kind), reddit: if kind == SourceKind::Reddit { reddit.cloned() } else { None } }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_readiness() {
        let mut c = Config::default();
        assert!(c.is_enabled(SourceKind::Pexels));
        assert!(!c.is_ready(SourceKind::Pexels));
        assert!(c.is_ready(SourceKind::Wallhaven));
        c.keys.insert("pexels".into(), "  k  ".into());
        assert_eq!(c.key(SourceKind::Pexels).as_deref(), Some("k"));
        assert!(c.active_sources().contains(&SourceKind::Pexels));
        assert!(!c.active_sources().contains(&SourceKind::Reddit));
    }

    #[test]
    fn save_load_roundtrip_with_private_perms() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("FreePaper-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let mut c = Config::default();
        c.keys.insert("unsplash".into(), "secret".into());
        c.auto.pool = Pool::Sources;
        c.save(&path).unwrap();
        assert_eq!(Config::load(&path), c);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn old_config_without_new_fields_loads() {
        let c: Config = serde_json::from_str(r#"{"keys":{"pexels":"x"}}"#).unwrap();
        assert_eq!(c.reddit.subreddits, DEFAULT_SUBREDDITS);
        assert_eq!(c.auto.interval_minutes, 60);
    }
}
