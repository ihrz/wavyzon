//! [`SourcesConfig`]: everything needed to build the built-in sources.
//!
//! Field docs name the environment variable each one mirrors; the server
//! fills the struct (or calls [`SourcesConfig::from_lookup`]).

use std::path::PathBuf;
use std::time::Duration;

use crate::http_source::HttpSourceConfig;

/// Default of `WAVYZON_LYRICS_ORDER`.
pub const DEFAULT_LYRICS_ORDER: &str = "lrclib,lyricsovh,genius";

fn list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Comma-separated values, trimmed but *not* lowercased: ARLs are
/// case-sensitive secrets.
fn secrets(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Deezer catalog and streaming.
#[derive(Debug, Clone)]
pub struct DeezerConfig {
    /// `DEEZER_ENABLED` (default `true`).
    pub enabled: bool,
    /// `DEEZER_ARL`: one or several account ARLs (comma-separated). Without
    /// one the source is metadata only.
    pub arl: Vec<String>,
    /// `DEEZER_ARL_ROTATION` (`failover`, `round-robin`, `random`; anything
    /// else fails the build so a typo cannot silently change behaviour).
    pub arl_rotation: String,
    /// `DEEZER_MASTER_KEY`: the 16-byte Blowfish master key of the `stripe`
    /// cipher. Without it nothing can be decrypted, so nothing plays.
    pub master_key: String,
    /// `DEEZER_HIGH_QUALITY` (default `true`): ask for `MP3_128` before
    /// falling back to `MP3_64`.
    pub high_quality: bool,
    /// `DEEZER_PROXY`.
    pub proxy: Option<String>,
    /// Endpoints (tests); defaults to the real Deezer services.
    pub endpoints: crate::deezer::Endpoints,
}

impl Default for DeezerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            arl: Vec::new(),
            arl_rotation: String::new(),
            master_key: String::new(),
            high_quality: true,
            proxy: None,
            endpoints: crate::deezer::Endpoints::default(),
        }
    }
}

/// Spotify Web API (metadata only).
#[derive(Debug, Clone)]
pub struct SpotifyConfig {
    /// `SPOTIFY_ENABLED` (default `true`). Without credentials the source
    /// stays registered but answers with a `fault` failure.
    pub enabled: bool,
    /// `SPOTIFY_CLIENT_ID`.
    pub client_id: String,
    /// `SPOTIFY_CLIENT_SECRET`.
    pub client_secret: String,
    /// `SPOTIFY_PROXY`.
    pub proxy: Option<String>,
    pub endpoints: crate::spotify::Endpoints,
}

impl Default for SpotifyConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            client_id: String::new(),
            client_secret: String::new(),
            proxy: None,
            endpoints: Default::default(),
        }
    }
}

/// Apple Music catalog (metadata only).
#[derive(Debug, Clone)]
pub struct AppleMusicConfig {
    /// `APPLE_MUSIC_ENABLED` (default `true`).
    pub enabled: bool,
    /// `APPLE_MUSIC_TOKEN`: fixed developer token; scraped when unset.
    pub token: Option<String>,
    /// `APPLE_MUSIC_STOREFRONT` (default `us`).
    pub storefront: String,
    /// `APPLE_MUSIC_PROXY`.
    pub proxy: Option<String>,
    pub endpoints: crate::applemusic::Endpoints,
}

impl Default for AppleMusicConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            token: None,
            storefront: "us".into(),
            proxy: None,
            endpoints: Default::default(),
        }
    }
}

/// SoundCloud (playable).
#[derive(Debug, Clone)]
pub struct SoundCloudConfig {
    /// `SOUNDCLOUD_ENABLED` (default `true`).
    pub enabled: bool,
    /// `SOUNDCLOUD_CLIENT_ID`: fixed client id; scraped when unset.
    pub client_id: Option<String>,
    /// `SOUNDCLOUD_PROXY`.
    pub proxy: Option<String>,
    pub endpoints: crate::soundcloud::Endpoints,
}

impl Default for SoundCloudConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            client_id: None,
            proxy: None,
            endpoints: Default::default(),
        }
    }
}

/// Lyrics from lyrics.ovh (served by the node's `/v4/lyrics`).
#[derive(Debug, Clone)]
pub struct LyricsConfig {
    /// `LYRICS_ENABLED` (default `true`).
    pub enabled: bool,
    /// `LYRICS_API_URL`: the lyrics.ovh API base (default
    /// `https://api.lyrics.ovh/v1`); for a mirror or tests.
    pub api_url: String,
    /// `LYRICS_PROXY`.
    pub proxy: Option<String>,
}

impl Default for LyricsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            api_url: crate::lyrics::DEFAULT_API.into(),
            proxy: None,
        }
    }
}

/// Lyrics from LRCLIB, synced when it has them (served by the node's
/// `/v4/lyrics`).
#[derive(Debug, Clone)]
pub struct LrclibConfig {
    /// `LRCLIB_ENABLED` (default `true`).
    pub enabled: bool,
    /// `LRCLIB_API_URL` (default `https://lrclib.net/api`); for a mirror or tests.
    pub api_url: String,
    /// `LRCLIB_PROXY`.
    pub proxy: Option<String>,
}

impl Default for LrclibConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            api_url: crate::lrclib::DEFAULT_API.into(),
            proxy: None,
        }
    }
}

/// Local files.
#[derive(Debug, Clone, Default)]
pub struct LocalConfig {
    /// `WAVYZON_LOCAL_ROOT` (alias `LOCAL_SOURCE_ROOT`): the only directory served. Unset disables the
    /// source.
    pub root: Option<PathBuf>,
}

/// Configuration of every built-in source and of the resolver.
#[derive(Debug, Clone)]
pub struct SourcesConfig {
    /// `WAVYZON_SEARCH_ORDER` (default `deezer,applemusic,spotify,soundcloud`):
    /// sources queried, in order, for plain-text searches (first non-empty
    /// answer wins).
    pub search_order: Vec<String>,
    /// `WAVYZON_PLAYBACK_SOURCES` (alias `WAVYZON_PLAYBACK_ORDER`; default
    /// `deezer,soundcloud`): playable sources that metadata-only tracks are
    /// mirrored to, in order of preference. Playable plugin sources not
    /// listed are appended after these.
    pub playback_order: Vec<String>,
    /// `WAVYZON_AUDIO_CACHE_DIR`: disk cache of repeat-played tracks. Unset
    /// disables it.
    pub audio_cache_dir: Option<PathBuf>,
    /// `WAVYZON_AUDIO_CACHE_GB` (default 20, 1–1000, or `-1` = unlimited).
    /// `None` = unlimited: no size cap, so the disk cache grows until the disk
    /// is full (the operator's choice; the one opt-out of "bounded everything").
    pub audio_cache_gb: Option<u64>,
    /// `WAVYZON_PREFETCH_ON_LOAD` (default `true`): preload the first result
    /// of every `load`.
    pub prefetch_on_load: bool,
    pub deezer: DeezerConfig,
    pub spotify: SpotifyConfig,
    pub apple_music: AppleMusicConfig,
    pub soundcloud: SoundCloudConfig,
    /// `WAVYZON_HTTP_SOURCE`, `WAVYZON_HTTP_ALLOW_PRIVATE` (inverse of
    /// `block_private`), `WAVYZON_HTTP_MAX_REDIRECTS`, `WAVYZON_HTTP_TIMEOUT_MS`,
    /// `WAVYZON_HTTP_PROXY` (aliases `HTTP_SOURCE_*`).
    pub http: HttpSourceConfig,
    pub local: LocalConfig,
    pub lyrics: LyricsConfig,
    pub lrclib: LrclibConfig,
    /// `WAVYZON_LYRICS_ORDER` (default `lrclib,lyricsovh,genius`): lyrics
    /// providers asked in order, first answer wins. Names ignore case and
    /// punctuation (`lyrics.ovh` = `lyricsovh`). Enabled providers not listed
    /// are asked after the listed ones.
    pub lyrics_order: Vec<String>,
}

impl Default for SourcesConfig {
    fn default() -> Self {
        Self {
            search_order: list("deezer,applemusic,spotify,soundcloud"),
            playback_order: list("deezer,soundcloud"),
            audio_cache_dir: None,
            audio_cache_gb: Some(20),
            prefetch_on_load: true,
            deezer: DeezerConfig::default(),
            spotify: SpotifyConfig::default(),
            apple_music: AppleMusicConfig::default(),
            soundcloud: SoundCloudConfig::default(),
            http: HttpSourceConfig::default(),
            local: LocalConfig::default(),
            lyrics: LyricsConfig::default(),
            lrclib: LrclibConfig::default(),
            lyrics_order: list(DEFAULT_LYRICS_ORDER),
        }
    }
}

impl SourcesConfig {
    /// Read the process environment (see the field docs for names).
    pub fn from_env() -> Self {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    /// Build from any `name → value` lookup; unset or empty values keep the
    /// default.
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Self {
        let s = |k: &str| get(k).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        // `1/true/yes/on` and `0/false/no/off`; anything else keeps the
        // default, like Cadence (so a typo never silently disables a source).
        let flag = |k: &str, d: bool| match s(k).map(|v| v.to_ascii_lowercase()).as_deref() {
            Some("1" | "true" | "yes" | "on") => true,
            Some("0" | "false" | "no" | "off") => false,
            _ => d,
        };
        let mut c = Self::default();
        if let Some(v) = s("WAVYZON_SEARCH_ORDER") {
            c.search_order = list(&v);
        }
        // `WAVYZON_PLAYBACK_SOURCES` is the documented name; the others are
        // accepted as aliases (the first one set wins).
        let alias = |names: &[&str]| names.iter().find_map(|k| s(k));
        if let Some(v) = alias(&["WAVYZON_PLAYBACK_SOURCES", "WAVYZON_PLAYBACK_ORDER"]) {
            c.playback_order = list(&v);
        }
        c.audio_cache_dir = s("WAVYZON_AUDIO_CACHE_DIR").map(PathBuf::from);
        // `-1` (or any negative) means an unlimited cache: no size cap, so the
        // disk cache grows until the disk is full. Otherwise 1–1000 GB; unset or
        // not a number keeps the default. Parsed as i64 so the sign is seen
        // (`num` is u64 and would drop `-1` back to the default).
        c.audio_cache_gb = match s("WAVYZON_AUDIO_CACHE_GB").and_then(|v| v.parse::<i64>().ok()) {
            Some(n) if n < 0 => None,
            Some(n) => Some((n as u64).clamp(1, 1000)),
            None => Some(20),
        };
        c.prefetch_on_load = flag("WAVYZON_PREFETCH_ON_LOAD", true);
        c.deezer.enabled = flag("DEEZER_ENABLED", true);
        c.deezer.arl = secrets(&s("DEEZER_ARL").unwrap_or_default());
        c.deezer.arl_rotation = s("DEEZER_ARL_ROTATION").unwrap_or_default();
        c.deezer.master_key = s("DEEZER_MASTER_KEY").unwrap_or_default();
        c.deezer.high_quality = flag("DEEZER_HIGH_QUALITY", true);
        c.deezer.proxy = s("DEEZER_PROXY");
        c.spotify.enabled = flag("SPOTIFY_ENABLED", true);
        c.spotify.client_id = s("SPOTIFY_CLIENT_ID").unwrap_or_default();
        c.spotify.client_secret = s("SPOTIFY_CLIENT_SECRET").unwrap_or_default();
        c.spotify.proxy = s("SPOTIFY_PROXY");
        c.apple_music.enabled = flag("APPLE_MUSIC_ENABLED", true);
        c.apple_music.token = s("APPLE_MUSIC_TOKEN");
        c.apple_music.storefront = s("APPLE_MUSIC_STOREFRONT").unwrap_or_else(|| "us".into());
        c.apple_music.proxy = s("APPLE_MUSIC_PROXY");
        c.soundcloud.enabled = flag("SOUNDCLOUD_ENABLED", true);
        c.soundcloud.client_id = s("SOUNDCLOUD_CLIENT_ID");
        c.soundcloud.proxy = s("SOUNDCLOUD_PROXY");
        c.lyrics.enabled = flag("LYRICS_ENABLED", true);
        if let Some(url) = s("LYRICS_API_URL") {
            c.lyrics.api_url = url;
        }
        c.lyrics.proxy = s("LYRICS_PROXY");
        c.lrclib.enabled = flag("LRCLIB_ENABLED", true);
        if let Some(url) = s("LRCLIB_API_URL") {
            c.lrclib.api_url = url;
        }
        c.lrclib.proxy = s("LRCLIB_PROXY");
        if let Some(v) = s("WAVYZON_LYRICS_ORDER") {
            c.lyrics_order = list(&v);
        }
        let enabled = if s("WAVYZON_HTTP_SOURCE").is_some() {
            "WAVYZON_HTTP_SOURCE"
        } else {
            "HTTP_SOURCE_ENABLED"
        };
        c.http.enabled = flag(enabled, true);
        c.http.block_private = match s("WAVYZON_HTTP_ALLOW_PRIVATE") {
            Some(_) => !flag("WAVYZON_HTTP_ALLOW_PRIVATE", false),
            None => flag("HTTP_SOURCE_BLOCK_PRIVATE", true),
        };
        let redirects = alias(&["WAVYZON_HTTP_MAX_REDIRECTS", "HTTP_SOURCE_MAX_REDIRECTS"]);
        c.http.max_redirects = redirects.and_then(|v| v.parse().ok()).unwrap_or(5);
        let timeout = alias(&["WAVYZON_HTTP_TIMEOUT_MS", "HTTP_SOURCE_TIMEOUT_MS"]).and_then(|v| v.parse().ok());
        c.http.timeout = Duration::from_millis(timeout.unwrap_or(10_000u64).max(500));
        c.http.proxy = alias(&["WAVYZON_HTTP_PROXY", "HTTP_SOURCE_PROXY"]);
        c.local.root = alias(&["WAVYZON_LOCAL_ROOT", "LOCAL_SOURCE_ROOT"]).map(PathBuf::from);
        c
    }

    /// Human-readable warnings about the configuration (missing credentials…).
    pub fn warnings(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.deezer.enabled && self.deezer.arl.is_empty() {
            out.push("DEEZER_ARL is not set: search works, full-length playback does not".into());
        }
        if self.deezer.enabled && self.deezer.master_key.is_empty() {
            out.push("DEEZER_MASTER_KEY is not set: Deezer streams cannot be decrypted, so nothing will play".into());
        }
        if self.spotify.enabled && (self.spotify.client_id.is_empty() || self.spotify.client_secret.is_empty()) {
            out.push("SPOTIFY_CLIENT_ID/SECRET are not set: Spotify links will not resolve".into());
        }
        // A configured playback source that cannot actually play (as far as
        // this config knows; plugin sources may still cover it).
        let deezer_plays = self.deezer.enabled && !self.deezer.arl.is_empty() && !self.deezer.master_key.is_empty();
        let plays = |name: &str| match name {
            "soundcloud" => self.soundcloud.enabled,
            "deezer" => deezer_plays,
            "http" => self.http.enabled,
            "local" => self.local.root.is_some(),
            _ => true,
        };
        if !self.playback_order.iter().any(|p| plays(p)) {
            out.push("no playback source is usable: only http/local tracks and plugin sources can play".into());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn unrecognized_flags_keep_the_default() {
        let env: HashMap<&str, &str> = [("SOUNDCLOUD_ENABLED", "enable"), ("DEEZER_ENABLED", "Off")].into();
        let c = SourcesConfig::from_lookup(|k| env.get(k).map(|v| v.to_string()));
        assert!(c.soundcloud.enabled);
        assert!(!c.deezer.enabled);
    }

    #[test]
    fn defaults_and_env() {
        let d = SourcesConfig::default();
        assert_eq!(d.search_order, ["deezer", "applemusic", "spotify", "soundcloud"]);
        assert_eq!(d.playback_order, ["deezer", "soundcloud"]);
        assert_eq!(d.lyrics_order, ["lrclib", "lyricsovh", "genius"]);
        assert!(d.lrclib.enabled);
        assert!(d.http.block_private);
        let env: HashMap<&str, &str> = [
            ("WAVYZON_SEARCH_ORDER", "Deezer, soundcloud"),
            ("WAVYZON_LYRICS_ORDER", "LRCLIB, lyrics.ovh ,genius"),
            ("LRCLIB_ENABLED", "off"),
            ("WAVYZON_AUDIO_CACHE_GB", "5000"),
            ("HTTP_SOURCE_BLOCK_PRIVATE", "false"),
            ("SOUNDCLOUD_ENABLED", "0"),
            ("WAVYZON_LOCAL_ROOT", "/music"),
            ("SPOTIFY_PROXY", " "),
        ]
        .into();
        let c = SourcesConfig::from_lookup(|k| env.get(k).map(|v| v.to_string()));
        assert_eq!(c.search_order, ["deezer", "soundcloud"]);
        assert_eq!(c.lyrics_order, ["lrclib", "lyrics.ovh", "genius"]);
        assert!(!c.lrclib.enabled);
        assert_eq!(c.audio_cache_gb, Some(1000));
        assert!(!c.http.block_private);
        assert!(!c.soundcloud.enabled);
        assert_eq!(c.local.root, Some(PathBuf::from("/music")));
        assert_eq!(c.spotify.proxy, None);
        assert!(!c.warnings().is_empty());
        let documented: HashMap<&str, &str> = [
            ("WAVYZON_HTTP_ALLOW_PRIVATE", "true"),
            ("WAVYZON_HTTP_SOURCE", "off"),
            ("WAVYZON_PLAYBACK_SOURCES", "tone"),
        ]
        .into();
        let c = SourcesConfig::from_lookup(|k| documented.get(k).map(|v| v.to_string()));
        assert!(!c.http.block_private);
        assert!(!c.http.enabled);
        assert_eq!(c.playback_order, ["tone"]);
    }

    #[test]
    fn audio_cache_gb_minus_one_is_unlimited() {
        let read = |v: &str| {
            let env: HashMap<&str, &str> = [("WAVYZON_AUDIO_CACHE_GB", v)].into();
            SourcesConfig::from_lookup(|k| env.get(k).map(|s| s.to_string())).audio_cache_gb
        };
        assert_eq!(read("-1"), None, "-1 means unlimited (no cap)");
        assert_eq!(read("-42"), None, "any negative is unlimited");
        assert_eq!(read("200"), Some(200));
        assert_eq!(read("0"), Some(1), "0 is floored to 1 GB");
        assert_eq!(read("9999"), Some(1000), "capped at 1000 GB");
        assert_eq!(read("huge"), Some(20), "a non-number keeps the default");
        assert_eq!(SourcesConfig::default().audio_cache_gb, Some(20));
    }

    #[test]
    fn deezer_streaming_config() {
        let env: HashMap<&str, &str> = [
            ("DEEZER_ARL", " FirstARL , ,second-arl"),
            ("DEEZER_ARL_ROTATION", "round-robin"),
            ("DEEZER_MASTER_KEY", "0123456789abcdef"),
            ("DEEZER_HIGH_QUALITY", "false"),
        ]
        .into();
        let c = SourcesConfig::from_lookup(|k| env.get(k).map(|v| v.to_string()));
        // ARLs are secrets: trimmed, never lowercased.
        assert_eq!(c.deezer.arl, ["FirstARL", "second-arl"]);
        assert_eq!(c.deezer.arl_rotation, "round-robin");
        assert_eq!(c.deezer.master_key, "0123456789abcdef");
        assert!(!c.deezer.high_quality);
        assert!(
            !c.warnings().iter().any(|w| w.starts_with("DEEZER")),
            "{:?}",
            c.warnings()
        );
        let missing = SourcesConfig::default();
        let w = missing.warnings();
        assert!(w.iter().any(|w| w.starts_with("DEEZER_ARL")), "{w:?}");
        assert!(w.iter().any(|w| w.starts_with("DEEZER_MASTER_KEY")), "{w:?}");
    }

    #[test]
    fn warns_when_no_playback_source_can_play() {
        let env: HashMap<&str, &str> = [
            ("SOUNDCLOUD_ENABLED", "0"),
            ("DEEZER_ENABLED", "1"),
            ("DEEZER_ARL", "arl"),
        ]
        .into();
        let c = SourcesConfig::from_lookup(|k| env.get(k).map(|v| v.to_string()));
        let w = c.warnings();
        assert!(w.iter().any(|w| w.contains("playback source")), "{w:?}");
    }
}
