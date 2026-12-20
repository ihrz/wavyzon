//! State keepers: plugins that keep the node's resumable sessions somewhere
//! and bring them back after a restart, a crash included.
//!
//! The node already writes `WAVYZON_STATE_FILE` on a *graceful* shutdown. A
//! state keeper is asked for more: it is handed a [`NodeState`] once, can take
//! a snapshot of the resumable sessions whenever it likes (a checkpoint every
//! few seconds, say) and restores the last one when the node starts again.
use std::sync::Arc;

use async_trait::async_trait;

/// What a restore brought back.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RestoreSummary {
    /// Sessions recreated.
    pub sessions: usize,
    /// Players recreated (each rejoins its voice channel and resumes its track).
    pub players: usize,
    /// Sessions left out: their resume window had passed, or a session with
    /// the same id exists already (restored from the node's state file).
    pub skipped: usize,
    /// How old the snapshot was, in milliseconds.
    pub age_ms: u64,
}

/// The node's resumable state, as a [`StateKeeper`] reads and restores it.
///
/// Only sessions whose client enabled resuming are in a snapshot, with their
/// players: track, position, pause, volume, filters, the track's user data,
/// bitrate and the voice server they were connected to.
#[async_trait]
pub trait NodeState: Send + Sync + 'static {
    /// The resumable sessions and players as JSON, in the layout of the node's
    /// state file, or `None` when no session is resumable. Cheap enough to
    /// call every second; never blocks on I/O.
    fn snapshot(&self) -> Option<Vec<u8>>;

    /// Recreate the sessions of `raw` (a [`NodeState::snapshot`]): each player
    /// rejoins its voice channel and plays its track from the saved position.
    /// Sessions whose resume window has passed since the snapshot, or whose id
    /// exists already, are skipped.
    async fn restore(&self, raw: &[u8]) -> Result<RestoreSummary, String>;

    /// `false` once the node is gone: stop checkpointing (an empty snapshot
    /// then means "no node", not "nothing to resume").
    fn alive(&self) -> bool {
        true
    }
}

/// A plugin that keeps the node's state across restarts (see the module docs).
#[async_trait]
pub trait StateKeeper: Send + Sync + 'static {
    /// Called once at startup, after the node restored its own state file and
    /// before it listens: restore here, then keep `state` (start checkpoints).
    async fn start(&self, state: Arc<dyn NodeState>);

    /// Called on graceful shutdown while the sessions still exist, before the
    /// node closes them (and before [`crate::Plugin::shutdown`]).
    async fn before_shutdown(&self) {}
}
