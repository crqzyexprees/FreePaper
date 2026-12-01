//! Per-device settings: which sources are on, API keys, Reddit login, auto-change.
//! Stored at ~/.config/FreePaper/config.json with 0600 permissions, since it
//! holds API keys and a Reddit refresh token.

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::sources::custom::CustomSource;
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
    /// How much the thumbnail and preview cache may hold, in MB; 0 = the default.
    #[serde(default)]
    pub cache_limit_mb: u64,
    /// The Browse kind last used: 0 Pictures, 1 Animated, 2 Everything.
    #[serde(default)]
    pub browse_kind: u32,
    /// Grid columns; 0 = fit to window width.
    #[serde(default)]
    pub columns: u32,
    /// Theme id from `theme::THEMES`; empty until the person picks one on first launch.
    #[serde(default)]
    pub theme: String,
    /// Offer "start hidden in the tray" at login.
    #[serde(default)]
    pub start_in_tray: bool,
    /// Websites and APIs the person added themselves.
    #[serde(default)]
    pub custom_sources: Vec<CustomSource>,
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
    /// One hand-picked Collection (`AutoConfig::collection_id`).
    Collection,
    /// Anything an older version wrote (e.g. "sources"); switches the Rotation off.
    #[serde(other)]
    Unknown,
}

/// The Rotation interval is free-form within these bounds.
pub const MIN_INTERVAL_MIN: u32 = 15;
pub const MAX_INTERVAL_MIN: u32 = 24 * 60;

/// The Rotation (config key stays `auto` so older configs keep loading).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutoConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_interval")]
    pub interval_minutes: u32,
    #[serde(default)]
    pub pool: Pool,
    #[serde(default)]
    pub collection_id: Option<i64>,
    /// Paused from the tray; survives restarts.
    #[serde(default)]
    pub paused: bool,
}

impl AutoConfig {
    /// The background timer should exist.
    pub fn running(&self) -> bool {
        self.enabled && !self.paused
    }
}

fn default_interval() -> u32 {
    60
}

impl Default for AutoConfig {
    fn default() -> Self {
        AutoConfig { enabled: false, interval_minutes: default_interval(), pool: Pool::default(), collection_id: None, paused: false }
    }
}

impl Config {
    /// Missing or unreadable config falls back to defaults (and says why).
    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(s) => Self::parse(&s).unwrap_or_else(|e| {
                eprintln!("ignoring malformed {}: {e}", path.display());
                Config::default()
            }),
            Err(_) => Config::default(),
        }
    }

    /// Parse a saved config, bringing older ones up to date.
    pub fn parse(json: &str) -> Result<Self> {
        let mut cfg: Config = serde_json::from_str(json)?;
        // Saved before themes could be chosen: that person was using Rustic.
        if cfg.theme.is_empty() {
            cfg.theme = crate::theme::LEGACY_DEFAULT.to_string();
        }
        if cfg.auto.pool == Pool::Unknown || (cfg.auto.pool == Pool::Collection && cfg.auto.collection_id.is_none()) {
            cfg.auto.pool = Pool::Favorites;
            cfg.auto.enabled = false;
        }
        cfg.auto.interval_minutes = cfg.auto.interval_minutes.clamp(MIN_INTERVAL_MIN, MAX_INTERVAL_MIN);
        Ok(cfg)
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
            Auth::None if kind == SourceKind::Custom => !self.custom_sources.is_empty(),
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
        Creds {
            key: self.key(kind),
            reddit: if kind == SourceKind::Reddit { reddit.cloned() } else { None },
            custom: if kind == SourceKind::Custom { self.custom_sources.clone() } else { Vec::new() },
        }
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
        c.auto.pool = Pool::Collection;
        c.auto.collection_id = Some(3);
        c.theme = "neon".into();
        c.save(&path).unwrap();
        assert_eq!(Config::load(&path), c);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn old_config_without_new_fields_loads() {
        let c = Config::parse(r#"{"keys":{"pexels":"x"}}"#).unwrap();
        assert_eq!(c.reddit.subreddits, DEFAULT_SUBREDDITS);
        assert_eq!(c.auto.interval_minutes, 60);
        assert_eq!(c.theme, "rustic"); // existing installs keep the look they had
        assert_eq!(Config::default().theme, ""); // new installs get to choose
    }

    #[test]
    fn removed_pool_switches_rotation_off() {
        let c = Config::parse(r#"{"auto":{"enabled":true,"interval_minutes":5,"pool":"sources"}}"#).unwrap();
        assert!(!c.auto.enabled);
        assert_eq!(c.auto.pool, Pool::Favorites);
        assert_eq!(c.auto.interval_minutes, MIN_INTERVAL_MIN);
        let c = Config::parse(r#"{"auto":{"enabled":true,"pool":"collection"}}"#).unwrap();
        assert!(!c.auto.enabled);
        let c = Config::parse(r#"{"auto":{"enabled":true,"pool":"downloads","paused":true}}"#).unwrap();
        assert!(c.auto.enabled && !c.auto.running());
    }
}
