//! Gates: plugins that decide who a request is (user accounts, IP blocks…).
//!
//! The node asks every gate, in plugin order, before checking its own
//! `WAVYZON_PASSWORD`. A gate that authenticates a request names an `owner`:
//! the sessions that owner opens, and their players, answer it only (anyone
//! else gets `404 unknown session`, as for a session that doesn't exist). The
//! node's password is the owner `""`. A node without gates behaves as before.
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;

use axum::http::HeaderMap;

/// The client's address, attached by the node to every request (the plugin
/// routes can read it as an `axum::Extension<ClientIp>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientIp(pub IpAddr);

/// A request as a gate sees it.
#[derive(Debug, Clone, Copy)]
pub struct GateRequest<'a> {
    /// The TCP peer: behind a reverse proxy, the proxy's address (a gate
    /// that trusts it reads the client's from `headers`). `None` when the
    /// node could not tell (tests that skip the server loop).
    pub ip: Option<IpAddr>,
    pub path: &'a str,
    /// The raw `Authorization` header (empty when absent).
    pub authorization: &'a [u8],
    /// Every header of the request (`X-Forwarded-For`, `CF-Connecting-IP`…).
    pub headers: &'a HeaderMap,
}

/// A gate's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateVerdict {
    /// Not this gate's business: the next gate, then the node's password.
    Pass,
    /// Reaches its route without any credentials (a public page).
    Public,
    /// Authenticated as `owner` (never empty).
    Allow { owner: String },
    /// Refused, with this status (`401`, `403`…) and message.
    Deny { status: u16, message: String },
    /// Refused without an answer: the connection carrying the request is
    /// closed (a client blocked behind a reverse proxy, whose own connection
    /// [`Gate::accept`] cannot refuse without cutting off the proxy).
    Drop,
}

/// The node's sessions, as a gate may count and close them.
pub trait SessionsHandle: Send + Sync + 'static {
    /// `owner → (sessions, players)`; `""` is the node password's.
    fn counts(&self) -> HashMap<String, (usize, usize)>;
    /// Close every session of `owner` (its players stop). Returns how many.
    fn close_owner(&self, owner: &str) -> usize;
}

/// Decides who a request is. Every method runs on the request path: keep
/// them quick and never block on I/O longer than a local database write.
pub trait Gate: Send + Sync + 'static {
    /// A connection from `ip` was accepted: `false` closes it at once, before
    /// a single byte is read or written.
    fn accept(&self, _ip: IpAddr) -> bool {
        true
    }

    /// Asked for every request before the node's password; the first answer
    /// other than [`GateVerdict::Pass`] wins.
    fn check(&self, request: &GateRequest<'_>) -> GateVerdict;

    /// A request failed the node's own authentication (no gate took it and
    /// the password was wrong, or missing).
    fn failed(&self, _request: &GateRequest<'_>) {}

    /// The node's sessions, given once before the server listens.
    fn attach(&self, _sessions: Arc<dyn SessionsHandle>) {}
}
