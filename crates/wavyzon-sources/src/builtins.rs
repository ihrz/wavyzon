//! Construction of the built-in sources from a [`SourcesConfig`].

use std::sync::Arc;

use wavyzon_plugin::Source;

use crate::applemusic::AppleMusic;
use crate::audiocache::{CacheError, Store};
use crate::config::SourcesConfig;
use crate::deezer::Deezer;
use crate::http_source::HttpSource;
use crate::httpx::{HttpClient, HttpError, HttpOptions};
use crate::local::LocalSource;
use crate::resolver::{Sources, SourcesBuilder};
use crate::soundcloud::SoundCloud;
use crate::spotify::Spotify;

/// Why [`Sources::builder`] failed.
#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    #[error("{source_name} http client: {error}")]
    Http {
        source_name: &'static str,
        error: HttpError,
    },
    #[error("audio cache: {0}")]
    AudioCache(#[from] CacheError),
    #[error("local source root: {0}")]
    LocalRoot(std::io::Error),
    #[error("deezer: {0}")]
    Deezer(#[from] crate::deezer::SetupError),
}

fn client(name: &'static str, proxy: &Option<String>) -> Result<Arc<HttpClient>, BuildError> {
    HttpClient::new(name, HttpOptions::with_proxy(proxy.clone()))
        .map(Arc::new)
        .map_err(|error| BuildError::Http {
            source_name: name,
            error,
        })
}

impl Sources {
    /// A builder with every enabled built-in source constructed from `cfg`
    /// (and the disk audio cache opened). Add plugin sources with
    /// [`SourcesBuilder::plugin`], then call [`SourcesBuilder::build`].
    pub fn builder(cfg: &SourcesConfig) -> Result<SourcesBuilder, BuildError> {
        let mut b = SourcesBuilder::bare(cfg.search_order.clone(), cfg.playback_order.clone())
            .prefetch_on_load(cfg.prefetch_on_load);
        if cfg.soundcloud.enabled {
            let sc = SoundCloud::new(
                client(crate::soundcloud::NAME, &cfg.soundcloud.proxy)?,
                cfg.soundcloud.client_id.clone(),
                cfg.soundcloud.endpoints.clone(),
            );
            b = b.builtin(Arc::new(sc));
        }
        if cfg.lyrics.enabled {
            let lyrics = crate::lyrics::LyricsClient::new(
                client(crate::lyrics::NAME, &cfg.lyrics.proxy)?,
                cfg.lyrics.api_url.clone(),
                b.metrics_handle(),
            );
            b = b.lyrics(Arc::new(lyrics));
        }
        if cfg.lrclib.enabled {
            let opts = HttpOptions {
                // LRCLIB asks every client to identify itself.
                user_agent: crate::lrclib::user_agent(),
                ..HttpOptions::with_proxy(cfg.lrclib.proxy.clone())
            };
            let http = HttpClient::new(crate::lrclib::NAME, opts).map_err(|error| BuildError::Http {
                source_name: crate::lrclib::NAME,
                error,
            })?;
            let lrclib =
                crate::lrclib::LrclibClient::new(Arc::new(http), cfg.lrclib.api_url.clone(), b.metrics_handle());
            b = b.lrclib(Arc::new(lrclib));
        }
        b = b.lyrics_order(cfg.lyrics_order.clone());
        if cfg.deezer.enabled {
            let setup = crate::deezer::Setup {
                arls: cfg.deezer.arl.clone(),
                rotation: cfg.deezer.arl_rotation.clone(),
                master_key: Some(cfg.deezer.master_key.clone()).filter(|k| !k.is_empty()),
                high_quality: cfg.deezer.high_quality,
            };
            let dz = Deezer::new(
                client(crate::deezer::NAME, &cfg.deezer.proxy)?,
                cfg.deezer.endpoints.clone(),
                setup,
                b.metrics_handle(),
            )?;
            b = b.builtin(Arc::new(dz));
        }
        if cfg.spotify.enabled {
            let sp = Spotify::new(
                client(crate::spotify::NAME, &cfg.spotify.proxy)?,
                &cfg.spotify.client_id,
                &cfg.spotify.client_secret,
                cfg.spotify.endpoints.clone(),
            );
            b = b.builtin(Arc::new(sp));
        }
        if cfg.apple_music.enabled {
            let am = AppleMusic::new(
                client(crate::applemusic::NAME, &cfg.apple_music.proxy)?,
                cfg.apple_music.token.clone(),
                &cfg.apple_music.storefront,
                cfg.apple_music.endpoints.clone(),
            );
            b = b.builtin(Arc::new(am));
        }
        if let Some(root) = &cfg.local.root {
            let local = LocalSource::new(root).map_err(BuildError::LocalRoot)?;
            tracing::info!(root = %local.root().display(), "local source enabled");
            b = b.builtin(Arc::new(local));
        }
        if cfg.http.enabled {
            let http = HttpSource::new(&cfg.http).map_err(|error| BuildError::Http {
                source_name: crate::http_source::NAME,
                error,
            })?;
            b = b.catch_all(Arc::new(http) as Arc<dyn Source>);
        }
        if let Some(dir) = &cfg.audio_cache_dir {
            // `None` = unlimited: a u64::MAX byte cap the cache can never reach,
            // so `Store` never evicts (`WAVYZON_AUDIO_CACHE_GB=-1`).
            let limit = cfg.audio_cache_gb.map_or(u64::MAX, |gb| gb.clamp(1, 1000) << 30);
            let store = Store::open(dir, limit, b.metrics_handle())?;
            b = b.audio_cache(Arc::new(store));
        }
        for w in cfg.warnings() {
            tracing::warn!("{w}");
        }
        Ok(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[tokio::test]
    async fn builds_every_builtin() {
        let d = TempDir::new();
        let cfg = SourcesConfig {
            audio_cache_dir: Some(d.path().join("cache")),
            local: crate::config::LocalConfig {
                root: Some(d.path().to_path_buf()),
            },
            ..Default::default()
        };
        let s = Sources::builder(&cfg).unwrap().build();
        assert_eq!(
            s.names(),
            ["soundcloud", "deezer", "spotify", "applemusic", "local", "http"]
        );
        assert_eq!(s.playback_names(), ["soundcloud"], "deezer is metadata-only here");
        assert!(s.audio_cache().is_some());
        let bad = SourcesConfig {
            local: crate::config::LocalConfig {
                root: Some(d.path().join("missing")),
            },
            ..Default::default()
        };
        assert!(matches!(Sources::builder(&bad), Err(BuildError::LocalRoot(_))));
    }

    #[tokio::test]
    async fn deezer_streams_when_the_credentials_are_set() {
        let cfg = SourcesConfig {
            deezer: crate::config::DeezerConfig {
                arl: vec!["an-arl".into()],
                master_key: "0123456789abcdef".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let s = Sources::builder(&cfg).unwrap().build();
        assert_eq!(
            s.playback_names(),
            ["deezer", "soundcloud"],
            "Deezer plays its own tracks first"
        );
        assert!(s.source("deezer").unwrap().playable().is_some());
    }

    #[tokio::test]
    async fn a_bad_rotation_or_master_key_fails_the_build() {
        let rotation = SourcesConfig {
            deezer: crate::config::DeezerConfig {
                arl_rotation: "sticky".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(matches!(Sources::builder(&rotation), Err(BuildError::Deezer(_))));
        let key = SourcesConfig {
            deezer: crate::config::DeezerConfig {
                master_key: "short".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(matches!(Sources::builder(&key), Err(BuildError::Deezer(_))));
    }
}
