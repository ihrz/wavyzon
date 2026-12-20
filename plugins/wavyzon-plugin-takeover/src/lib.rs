//! # wavyzon-plugin-takeover
//!
//! Wavyzon resumes playback after a restart on its own: when a client enabled
//! resuming, the node rejoins the voice channel and plays the track from where
//! it was. Without this plugin that only works after a **graceful** shutdown
//! (`WAVYZON_STATE_FILE` is written while stopping). A crash, a `kill -9`, an
//! out-of-memory kill or a power cut lose everything.
//!
//! Takeover writes a checkpoint of the resumable sessions every few seconds
//! (same content as the state file: the track, its position, pause, volume,
//! filters, the track's user data, bitrate and the voice server) and restores
//! it when the node starts again, whatever stopped it. Every player rejoins its
//! voice channel and plays from its last checkpointed position (at most one
//! interval behind); the client then resumes its session as usual.
//!
//! - Only sessions whose client enabled resuming are kept, and only for their
//!   resume window (`timeout`), counted from the last checkpoint.
//! - With `WAVYZON_STATE_FILE` set too, the state file is restored first and
//!   takeover skips the sessions it brought back.
//! - The checkpoint holds session ids and voice tokens: it is written
//!   owner-only (`0600`, in the plugin's `0700` data directory), atomically.
//!
//! On by default (cargo feature `plugin-takeover`). Settings, all optional,
//! from `WAVYZON_PLUGIN_TAKEOVER_<KEY>`:
//!
//! | Variable | Default | Meaning |
//! | --- | --- | --- |
//! | `ENABLED` | `true` | `false` registers nothing (graceful-only resume, as without the plugin) |
//! | `INTERVAL_MS` | `5000` | Checkpoint interval (250–300 000): the most playback a crash can rewind |
//!
//! `GET /v1/plugins/takeover/` shows what it did (checkpoints, failures, the
//! last restore).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use tokio::sync::watch;
use wavyzon_plugin::axum::{Json, Router, routing::get};
use wavyzon_plugin::serde_json::{Value, json};
use wavyzon_plugin::{
    API_VERSION, NodeState, Plugin, PluginContext, PluginError, PluginManifest, Registry, RestoreSummary, StateKeeper,
    async_trait,
};

/// The plugin's name: route prefix and `WAVYZON_PLUGIN_TAKEOVER_*`.
pub const NAME: &str = "takeover";
/// The checkpoint, in the plugin's data directory.
pub const CHECKPOINT: &str = "checkpoint.json";

const DEFAULT_INTERVAL: Duration = Duration::from_millis(5000);
const MIN_INTERVAL: Duration = Duration::from_millis(250);
const MAX_INTERVAL: Duration = Duration::from_secs(300);
/// A checkpoint larger than this is not read (bounded, like every read).
const MAX_CHECKPOINT_BYTES: u64 = 16 * 1024 * 1024;

/// The plugin's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub enabled: bool,
    pub interval: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            interval: DEFAULT_INTERVAL,
        }
    }
}

impl Settings {
    /// Read the settings from `lookup` (keys in lowercase, without the
    /// `WAVYZON_PLUGIN_TAKEOVER_` prefix).
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, PluginError> {
        let mut s = Self::default();
        if let Some(v) = lookup("enabled") {
            // the node's three-way flag rule: anything else keeps the default
            match v.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" | "on" => s.enabled = true,
                "0" | "false" | "no" | "off" => s.enabled = false,
                _ => {}
            }
        }
        if let Some(v) = lookup("interval_ms") {
            let ms: u64 = v.trim().parse().map_err(|_| {
                PluginError::Config(format!("WAVYZON_PLUGIN_TAKEOVER_INTERVAL_MS={v:?} is not a number"))
            })?;
            s.interval = Duration::from_millis(ms).clamp(MIN_INTERVAL, MAX_INTERVAL);
        }
        Ok(s)
    }
}

/// The plugin. [`plugin`] reads its settings from the environment at
/// registration; [`TakeoverPlugin::with_settings`] takes them in code (tests).
pub struct TakeoverPlugin {
    settings: Option<Settings>,
    keeper: Arc<Keeper>,
}

/// The plugin, settings from `WAVYZON_PLUGIN_TAKEOVER_*`.
pub fn plugin() -> Arc<dyn Plugin> {
    Arc::new(TakeoverPlugin {
        settings: None,
        keeper: Arc::new(Keeper::default()),
    })
}

impl TakeoverPlugin {
    pub fn with_settings(settings: Settings) -> Self {
        Self {
            settings: Some(settings),
            keeper: Arc::new(Keeper::default()),
        }
    }
}

#[async_trait]
impl Plugin for TakeoverPlugin {
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            name: NAME,
            version: env!("CARGO_PKG_VERSION"),
            description: "Checkpoints the resumable sessions: a restart, even after a crash, rejoins voice and resumes the music",
            api_version: API_VERSION,
        }
    }

    async fn register(&self, ctx: &PluginContext, reg: &mut Registry) -> Result<(), PluginError> {
        let settings = match &self.settings {
            Some(s) => s.clone(),
            None => Settings::from_lookup(|k| ctx.setting(k).map(str::to_string))?,
        };
        if !settings.enabled {
            tracing::info!(
                "takeover is off (WAVYZON_PLUGIN_TAKEOVER_ENABLED=false): sessions resume after a graceful shutdown only"
            );
            return Ok(());
        }
        self.keeper
            .shared
            .configure(ctx.data_dir.join(CHECKPOINT), settings.interval);
        reg.state_keeper(self.keeper.clone());
        let shared = self.keeper.shared.clone();
        reg.routes(Router::new().route("/", get(move || async move { Json(shared.stats()) })));
        Ok(())
    }

    async fn shutdown(&self) {
        self.keeper.stop();
    }
}

/// Restores the checkpoint at start, then keeps it current.
#[derive(Default)]
struct Keeper {
    shared: Arc<Shared>,
    stop: Mutex<Option<watch::Sender<bool>>>,
}

/// What the checkpoint task and the stats route share.
#[derive(Default)]
struct Shared {
    path: Mutex<PathBuf>,
    interval: Mutex<Duration>,
    state: Mutex<Option<Arc<dyn NodeState>>>,
    checkpoints: AtomicU64,
    failures: AtomicU64,
    last_checkpoint_ms: AtomicU64,
    last_bytes: AtomicU64,
    restored: Mutex<Option<RestoreSummary>>,
    last_error: Mutex<Option<String>>,
}

impl Keeper {
    fn stop(&self) {
        if let Some(tx) = self.stop.lock().take() {
            let _ = tx.send(true);
        }
    }
}

impl Shared {
    fn configure(&self, path: PathBuf, interval: Duration) {
        *self.path.lock() = path;
        *self.interval.lock() = interval;
    }

    /// Take a snapshot and write it (or remove the checkpoint when no session
    /// is resumable). Failures are logged and counted, never fatal.
    async fn checkpoint(&self) {
        let Some(state) = self.state.lock().clone() else { return };
        if !state.alive() {
            // the node is gone: keep the last checkpoint for the next start
            return;
        }
        let path = self.path.lock().clone();
        let snapshot = state.snapshot();
        let n = snapshot.as_ref().map_or(0, |b| b.len() as u64);
        let res = tokio::task::spawn_blocking(move || match snapshot {
            Some(raw) => write_private(&path, &raw),
            None => match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            },
        })
        .await;
        match res {
            Ok(Ok(())) => {
                self.checkpoints.fetch_add(1, Ordering::Relaxed);
                self.last_checkpoint_ms.store(unix_ms(), Ordering::Relaxed);
                self.last_bytes.store(n, Ordering::Relaxed);
            }
            Ok(Err(e)) => self.fail(format!("could not write the checkpoint: {e}")),
            Err(e) => self.fail(format!("checkpoint task: {e}")),
        }
    }

    fn fail(&self, message: String) {
        self.failures.fetch_add(1, Ordering::Relaxed);
        tracing::warn!(plugin = NAME, error = %message, "takeover failed");
        *self.last_error.lock() = Some(message);
    }

    fn stats(&self) -> Value {
        let restored = self
            .restored
            .lock()
            .map(|r| json!({ "sessions": r.sessions, "players": r.players, "skipped": r.skipped, "ageMs": r.age_ms }));
        json!({
            "intervalMs": self.interval.lock().as_millis() as u64,
            "checkpoints": self.checkpoints.load(Ordering::Relaxed),
            "failures": self.failures.load(Ordering::Relaxed),
            "lastCheckpointUnixMs": self.last_checkpoint_ms.load(Ordering::Relaxed),
            "lastCheckpointBytes": self.last_bytes.load(Ordering::Relaxed),
            "lastError": self.last_error.lock().clone(),
            "restored": restored,
        })
    }
}

#[async_trait]
impl StateKeeper for Keeper {
    async fn start(&self, state: Arc<dyn NodeState>) {
        let shared = &self.shared;
        let path = shared.path.lock().clone();
        match read_bounded(&path) {
            Ok(None) => {}
            Ok(Some(raw)) => match state.restore(&raw).await {
                Ok(r) => {
                    tracing::info!(
                        sessions = r.sessions,
                        players = r.players,
                        skipped = r.skipped,
                        age_ms = r.age_ms,
                        "takeover restored the sessions of the last checkpoint"
                    );
                    *shared.restored.lock() = Some(r);
                }
                Err(e) => shared.fail(format!("could not restore the checkpoint: {e}")),
            },
            Err(e) => shared.fail(format!("could not read the checkpoint: {e}")),
        }
        *shared.state.lock() = Some(state);

        let (tx, mut rx) = watch::channel(false);
        if let Some(old) = self.stop.lock().replace(tx) {
            let _ = old.send(true);
        }
        let interval = *shared.interval.lock();
        let shared = shared.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(interval);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            tick.tick().await; // the first tick is immediate: the restore just ran
            loop {
                tokio::select! {
                    _ = tick.tick() => {
                        if shared.state.lock().as_ref().is_some_and(|s| !s.alive()) {
                            break;
                        }
                        shared.checkpoint().await;
                    }
                    _ = rx.changed() => break,
                }
            }
        });
    }

    async fn before_shutdown(&self) {
        // the sessions still exist: one last checkpoint, at the exact position
        self.stop();
        self.shared.checkpoint().await;
    }
}

/// Read `path` unless it is missing (`None`) or larger than the limit.
fn read_bounded(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if meta.len() > MAX_CHECKPOINT_BYTES {
        return Err(std::io::Error::other(format!(
            "{} bytes, more than the {MAX_CHECKPOINT_BYTES} allowed",
            meta.len()
        )));
    }
    std::fs::read(path).map(Some)
}

/// Write `raw` to `path` atomically (a temporary file renamed over it),
/// owner-only on unix: the checkpoint holds session ids and voice tokens.
fn write_private(path: &Path, raw: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let res = (|| {
        let mut f = opts.open(&tmp)?;
        std::io::Write::write_all(&mut f, raw)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn settings_defaults_flags_and_clamping() {
        let s = Settings::from_lookup(|_| None).unwrap();
        assert_eq!(s, Settings::default());
        assert!(s.enabled);
        assert_eq!(s.interval, Duration::from_secs(5));
        let get = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| pairs.iter().find(|(kk, _)| *kk == k).map(|(_, v)| v.to_string())
        };
        assert!(!Settings::from_lookup(get(&[("enabled", "off")])).unwrap().enabled);
        assert!(Settings::from_lookup(get(&[("enabled", "maybe")])).unwrap().enabled);
        assert_eq!(
            Settings::from_lookup(get(&[("interval_ms", "10")])).unwrap().interval,
            MIN_INTERVAL
        );
        assert_eq!(
            Settings::from_lookup(get(&[("interval_ms", "9999999")]))
                .unwrap()
                .interval,
            MAX_INTERVAL
        );
        assert!(Settings::from_lookup(get(&[("interval_ms", "soon")])).is_err());
    }

    /// A node state that hands out a fixed snapshot and records restores.
    struct Fake {
        snapshot: Mutex<Option<Vec<u8>>>,
        restored: Mutex<Vec<Vec<u8>>>,
        calls: AtomicUsize,
    }

    impl Fake {
        fn new(snapshot: Option<&[u8]>) -> Arc<Self> {
            Arc::new(Self {
                snapshot: Mutex::new(snapshot.map(<[u8]>::to_vec)),
                restored: Mutex::new(vec![]),
                calls: AtomicUsize::new(0),
            })
        }
    }

    #[async_trait]
    impl NodeState for Fake {
        fn snapshot(&self) -> Option<Vec<u8>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.snapshot.lock().clone()
        }
        async fn restore(&self, raw: &[u8]) -> Result<RestoreSummary, String> {
            self.restored.lock().push(raw.to_vec());
            Ok(RestoreSummary {
                sessions: 1,
                players: 2,
                skipped: 0,
                age_ms: 7,
            })
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wz-takeover-{tag}-{}-{}", std::process::id(), unix_ms()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn keeper(path: &Path, interval: Duration) -> Keeper {
        let k = Keeper::default();
        k.shared.configure(path.to_path_buf(), interval);
        k
    }

    #[tokio::test]
    async fn restores_the_checkpoint_then_checkpoints_and_removes_it_when_idle() {
        let dir = temp_dir("cycle");
        let path = dir.join(CHECKPOINT);
        std::fs::write(&path, b"{\"saved\":1}").unwrap();
        let k = keeper(&path, MIN_INTERVAL);
        let fake = Fake::new(Some(b"{\"saved\":2}"));
        k.start(fake.clone()).await;
        assert_eq!(fake.restored.lock().as_slice(), &[b"{\"saved\":1}".to_vec()]);
        assert_eq!(k.shared.stats()["restored"]["players"], 2);

        // the loop writes the node's snapshot
        tokio::time::sleep(MIN_INTERVAL * 3).await;
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"saved\":2}");
        assert!(k.shared.stats()["checkpoints"].as_u64().unwrap() >= 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }

        // nothing resumable any more: the checkpoint goes away
        *fake.snapshot.lock() = None;
        tokio::time::sleep(MIN_INTERVAL * 3).await;
        assert!(!path.exists(), "an idle node leaves no checkpoint behind");

        // graceful shutdown: one last checkpoint, then the loop stops
        *fake.snapshot.lock() = Some(b"{\"saved\":3}".to_vec());
        k.before_shutdown().await;
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"saved\":3}");
        let calls = fake.calls.load(Ordering::SeqCst);
        tokio::time::sleep(MIN_INTERVAL * 3).await;
        assert_eq!(fake.calls.load(Ordering::SeqCst), calls, "the loop stopped");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_oversized_checkpoint_is_counted_not_read() {
        let dir = temp_dir("big");
        let path = dir.join(CHECKPOINT);
        let f = std::fs::File::create(&path).unwrap();
        f.set_len(MAX_CHECKPOINT_BYTES + 1).unwrap();
        let k = keeper(&path, MAX_INTERVAL);
        let fake = Fake::new(None);
        k.start(fake.clone()).await;
        assert!(fake.restored.lock().is_empty(), "never read past the limit");
        assert_eq!(k.shared.stats()["failures"], 1);
        assert!(k.shared.stats()["lastError"].as_str().unwrap().contains("allowed"));
        k.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
