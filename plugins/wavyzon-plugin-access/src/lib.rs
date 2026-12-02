//! # wavyzon-plugin-access
//!
//! User accounts for a Wavyzon node, as a plugin: each user has its own token
//! (made by the node, `wz_` + 40 hex) and rights, its sessions and players are
//! its own, an admin center manages them (`/v4/admin-center`), and fail2ban
//! blocks IPs after failed authentications.
//!
//! Settings (`WAVYZON_PLUGIN_ACCESS_*`), off when both of the first two are
//! unset:
//! - `ADMIN_TOKEN`: turns the admin center on (16 characters at least).
//! - `FAIL2BAN`: `<tries>:<window>:<action>`, e.g. `3:20d:BLOCK` (see [`rule`]).
//! - `TRUSTED_PROXIES`: reverse proxies in front of the node (`cloudflare`,
//!   CIDRs): the client is then the address they forward (see [`proxy`]).
//! - `DB`: the `.db` file, default `$WAVYZON_DATA_DIR/plugins/access/access.db`.
//!
//! Only presented credentials count as failures: a request without any
//! `Authorization` (a browser's favicon, a crawler) is refused, not counted.
//!
//! `WAVYZON_PASSWORD` keeps working as the node's main account. Blocked IPs are
//! stored sealed with AES-256-GCM (key file `ip.key`, owner-only, next to the
//! database) and found through an HMAC index.
pub mod access;
pub mod admin;
pub mod proxy;
pub mod rule;
pub mod store;

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use wavyzon_plugin::{
    API_VERSION, Gate, GateRequest, GateVerdict, Plugin, PluginContext, PluginError, PluginManifest, Registry,
    SessionsHandle, async_trait,
};

use access::{Access, Keys, Scopes, TOKEN_PREFIX};
use proxy::Proxies;
use rule::{Action, Rule};
use wavyzon_plugin::axum::http::HeaderMap;

/// What the gate and the admin routes share.
pub struct Shared {
    pub access: Access,
    pub proxies: Proxies,
    sessions: OnceLock<Arc<dyn SessionsHandle>>,
}

impl Shared {
    pub fn new(access: Access, proxies: Proxies) -> Self {
        Self {
            access,
            proxies,
            sessions: OnceLock::new(),
        }
    }

    /// The client of a request from `peer` (see [`Proxies::client`]).
    pub fn client(&self, peer: Option<IpAddr>, headers: &HeaderMap) -> Option<IpAddr> {
        self.proxies.client(peer, headers)
    }

    /// A failed authentication, counted only when credentials were presented.
    fn fail(&self, client: Option<IpAddr>, authorization: &[u8]) {
        if !authorization.is_empty() {
            self.access.fail(client);
        }
    }

    /// `owner → (sessions, players)` (empty before the node attached).
    pub fn counts(&self) -> HashMap<String, (usize, usize)> {
        self.sessions.get().map(|s| s.counts()).unwrap_or_default()
    }

    pub fn close_owner(&self, owner: &str) {
        if let Some(s) = self.sessions.get() {
            let n = s.close_owner(owner);
            if n > 0 {
                tracing::info!(sessions = n, "access: closed the sessions of a user");
            }
        }
    }
}

impl Gate for Shared {
    fn accept(&self, ip: IpAddr) -> bool {
        // A trusted proxy carries everyone: its clients are judged per request.
        self.proxies.trusts(ip) || self.access.blocked(ip) != Some(Action::IgnoreBlock)
    }

    fn check(&self, r: &GateRequest<'_>) -> GateVerdict {
        let client = self.client(r.ip, r.headers);
        match client.and_then(|ip| self.access.blocked(ip)) {
            Some(Action::Block) => return deny(403, "this address is blocked"),
            // IGNORE, or IGNORE_BLOCK behind a proxy: this request's connection only.
            Some(Action::Ignore | Action::IgnoreBlock) => return GateVerdict::Drop,
            None => {}
        }
        if self.access.admin_enabled() {
            if admin::is_public(r.path) {
                return GateVerdict::Public;
            }
            if admin::is_admin(r.path) {
                if self.access.is_admin(r.authorization) {
                    return GateVerdict::Public;
                }
                self.fail(client, r.authorization);
                return deny(401, "missing or wrong admin token");
            }
        }
        if !r.authorization.starts_with(TOKEN_PREFIX.as_bytes()) {
            return GateVerdict::Pass;
        }
        // An unknown `wz_` token goes on to the node's password, which fails
        // and reports it here (`failed`): one place counts every failure.
        let Some(user) = self.access.user_by_token(r.authorization) else {
            return GateVerdict::Pass;
        };
        if !user.enabled {
            return deny(403, "this account is turned off");
        }
        let need = Scopes::for_path(r.path);
        if !user.scopes.contains(need) {
            return deny(403, &format!("this token has no {} access", need.names().join(",")));
        }
        GateVerdict::Allow { owner: user.id.clone() }
    }

    fn failed(&self, r: &GateRequest<'_>) {
        self.fail(self.client(r.ip, r.headers), r.authorization);
    }

    fn attach(&self, sessions: Arc<dyn SessionsHandle>) {
        let _ = self.sessions.set(sessions);
    }
}

fn deny(status: u16, message: &str) -> GateVerdict {
    GateVerdict::Deny {
        status,
        message: message.to_string(),
    }
}

/// The plugin's name (`WAVYZON_PLUGINS`, `WAVYZON_PLUGIN_ACCESS_*`).
pub const NAME: &str = "access";

/// The access plugin.
#[derive(Default)]
pub struct AccessPlugin {
    /// Settings given in code (tests): the process environment is then never read.
    settings: Option<HashMap<String, String>>,
}

impl AccessPlugin {
    /// With these settings (keys as `admin_token`, `fail2ban`, `db`) instead of
    /// `WAVYZON_PLUGIN_ACCESS_*`.
    pub fn with_settings(settings: HashMap<String, String>) -> Self {
        Self {
            settings: Some(settings),
        }
    }

    fn setting<'a>(&'a self, ctx: &'a PluginContext, key: &str) -> Option<&'a str> {
        match &self.settings {
            Some(s) => s.get(key).map(String::as_str),
            None => ctx.setting(key),
        }
    }
}

pub fn plugin() -> Arc<dyn Plugin> {
    Arc::new(AccessPlugin::default())
}

/// Shortest admin token accepted.
pub const ADMIN_TOKEN_MIN: usize = 16;

#[async_trait]
impl Plugin for AccessPlugin {
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            name: NAME,
            version: env!("CARGO_PKG_VERSION"),
            description: "User accounts with their own tokens and rights, sandboxed sessions, an admin center and fail2ban",
            api_version: API_VERSION,
        }
    }

    async fn register(&self, ctx: &PluginContext, reg: &mut Registry) -> Result<(), PluginError> {
        let admin_token = self.setting(ctx, "admin_token").unwrap_or("").trim().to_string();
        let rule = self
            .setting(ctx, "fail2ban")
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(Rule::parse)
            .transpose()
            .map_err(|e| PluginError::Config(format!("WAVYZON_PLUGIN_ACCESS_FAIL2BAN: {e}")))?;
        if admin_token.is_empty() && rule.is_none() {
            tracing::debug!("access: no admin token and no fail2ban, nothing to do");
            return Ok(());
        }
        if !admin_token.is_empty() && admin_token.len() < ADMIN_TOKEN_MIN {
            return Err(PluginError::Config(format!(
                "WAVYZON_PLUGIN_ACCESS_ADMIN_TOKEN must be at least {ADMIN_TOKEN_MIN} characters"
            )));
        }
        let proxies = Proxies::parse(self.setting(ctx, "trusted_proxies").unwrap_or(""))
            .map_err(|e| PluginError::Config(format!("WAVYZON_PLUGIN_ACCESS_TRUSTED_PROXIES: {e}")))?;
        let db = self
            .setting(ctx, "db")
            .map(PathBuf::from)
            .unwrap_or_else(|| ctx.data_dir.join("access.db"));
        let keys = Keys::load_or_create(&ctx.data_dir.join("ip.key"))
            .map_err(|e| PluginError::Other(format!("access: the key file: {e}")))?;
        let access = Access::open(&admin_token, rule, keys, &db)
            .map_err(|e| PluginError::Other(format!("access: {}: {e}", db.display())))?;
        let shared = Arc::new(Shared::new(access, proxies));
        reg.gate(shared.clone());
        if shared.access.admin_enabled() {
            reg.root_routes(admin::routes(shared.clone()));
        }
        tracing::info!(
            admin_center = shared.access.admin_enabled(),
            fail2ban = ?rule.map(|r| r.to_string()),
            trusted_proxies = !shared.proxies.is_empty(),
            users = shared.access.users().len(),
            "access: on"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;
    use crate::store::Store;

    const IP: Option<IpAddr> = Some(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 4)));
    const ADMIN: &str = "admin-token-0123456789";
    static NO_HEADERS: std::sync::LazyLock<HeaderMap> = std::sync::LazyLock::new(HeaderMap::new);

    fn gate_behind(rule: Option<&str>, proxies: &str) -> Shared {
        Shared::new(
            Access::with_store(
                ADMIN.into(),
                rule.map(|r| Rule::parse(r).unwrap()),
                Keys::derive("test"),
                Some(Store::memory().unwrap()),
            ),
            Proxies::parse(proxies).unwrap(),
        )
    }

    fn gate(rule: Option<&str>) -> Shared {
        gate_behind(rule, "")
    }

    fn ask<'a>(path: &'a str, auth: &'a [u8]) -> GateRequest<'a> {
        GateRequest {
            ip: IP,
            path,
            authorization: auth,
            headers: &NO_HEADERS,
        }
    }

    #[test]
    fn the_password_and_other_tokens_are_the_node_s_business() {
        let g = gate(None);
        assert_eq!(g.check(&ask("/v4/loadtracks", b"node-password")), GateVerdict::Pass);
        assert_eq!(g.check(&ask("/v4/loadtracks", b"wz_unknown")), GateVerdict::Pass);
    }

    #[test]
    fn admin_pages_are_public_the_api_needs_the_admin_token() {
        let g = gate(Some("2:1d:BLOCK"));
        assert_eq!(g.check(&ask("/v4/admin-center", b"")), GateVerdict::Public);
        assert_eq!(g.check(&ask("/v4/claim/abc", b"")), GateVerdict::Public);
        assert_eq!(
            g.check(&ask("/v4/admin/overview", ADMIN.as_bytes())),
            GateVerdict::Public
        );
        assert_eq!(
            g.check(&ask("/v4/admin/overview", b"nope")),
            deny(401, "missing or wrong admin token")
        );
        // The second wrong admin token blocks the IP.
        assert_eq!(
            g.check(&ask("/v4/admin/overview", b"nope")),
            deny(401, "missing or wrong admin token")
        );
        assert_eq!(
            g.check(&ask("/v4/info", b"node-password")),
            deny(403, "this address is blocked")
        );
        assert!(
            g.accept(IP.unwrap()),
            "BLOCK answers 403, it doesn't drop the connection"
        );
    }

    #[test]
    fn a_user_token_is_its_owner_within_its_rights() {
        let g = gate(None);
        let (u, token) = g.access.create_user("bot", Scopes::DEFAULT).unwrap();
        assert_eq!(
            g.check(&ask("/v4/websocket", token.as_bytes())),
            GateVerdict::Allow { owner: u.id.clone() }
        );
        assert_eq!(
            g.check(&ask("/v1/cache/index", token.as_bytes())),
            deny(403, "this token has no cache access")
        );
        g.access.update_user(&u.id, None, Some(false), None).unwrap();
        assert_eq!(
            g.check(&ask("/v4/websocket", token.as_bytes())),
            deny(403, "this account is turned off")
        );
    }

    #[test]
    fn ignore_block_drops_at_accept() {
        let g = gate(Some("1:1h:IGNORE_BLOCK"));
        g.failed(&ask("/v4/info", b"wrong"));
        assert!(!g.accept(IP.unwrap()));
    }

    #[test]
    fn no_credentials_is_not_a_failure() {
        let g = gate(Some("1:1h:BLOCK"));
        // A browser's favicon, a crawler: refused by the node, never counted.
        g.failed(&ask("/favicon.ico", b""));
        g.check(&ask("/v4/admin/overview", b""));
        assert_eq!(g.check(&ask("/v4/info", b"node-password")), GateVerdict::Pass);
        g.failed(&ask("/v4/info", b"wrong"));
        assert_eq!(
            g.check(&ask("/v4/info", b"node-password")),
            deny(403, "this address is blocked")
        );
    }

    #[test]
    fn behind_cloudflare_the_client_is_judged_not_the_proxy() {
        let g = gate_behind(Some("1:1h:IGNORE_BLOCK"), "cloudflare");
        let edge: IpAddr = "162.158.1.1".parse().unwrap();
        let from = |client: &str| {
            let mut h = HeaderMap::new();
            h.insert("cf-connecting-ip", client.parse().unwrap());
            h
        };
        let (bad, good) = (from("203.0.113.9"), from("203.0.113.10"));
        let req = |headers: &HeaderMap, auth: &'static [u8]| {
            let r = GateRequest {
                ip: Some(edge),
                path: "/v4/info",
                authorization: auth,
                headers,
            };
            if auth == b"wrong" {
                g.failed(&r);
            }
            g.check(&r)
        };
        req(&bad, b"wrong");
        // The bad client gets no answer, the proxy and everyone else go on.
        assert_eq!(req(&bad, b"node-password"), GateVerdict::Drop);
        assert_eq!(req(&good, b"node-password"), GateVerdict::Pass);
        assert!(g.accept(edge), "a trusted proxy is never dropped at accept");
        // A proxy that forwards no client: nothing to count, nothing blocked.
        g.failed(&GateRequest {
            ip: Some(edge),
            path: "/v4/info",
            authorization: b"wrong",
            headers: &NO_HEADERS,
        });
        assert_eq!(g.access.blocks().len(), 1);
    }

    #[test]
    fn ignore_lasts_one_window_and_is_listed() {
        let g = gate(Some("2:10min:IGNORE"));
        g.failed(&ask("/v4/info", b"wrong"));
        g.failed(&ask("/v4/info", b"wrong"));
        assert_eq!(g.check(&ask("/v4/info", b"node-password")), GateVerdict::Drop);
        assert!(g.accept(IP.unwrap()), "IGNORE never refuses a connection, only answers");
        let blocks = g.access.blocks();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].action, "IGNORE");
        let until = blocks[0].until.unwrap();
        assert!((until - blocks[0].at - 600_000).abs() < 1_000, "one window: {blocks:?}");
        // Lifted by hand like a block.
        g.access.unblock(&blocks[0].id).unwrap();
        assert_eq!(g.check(&ask("/v4/info", b"node-password")), GateVerdict::Pass);
    }

    #[test]
    fn without_an_admin_token_the_admin_routes_are_not_its_business() {
        let g = Shared::new(
            Access::with_store(
                String::new(),
                Some(Rule::parse("3:1d:BLOCK").unwrap()),
                Keys::derive("test"),
                Some(Store::memory().unwrap()),
            ),
            Proxies::default(),
        );
        assert_eq!(g.check(&ask("/v4/admin/overview", b"x")), GateVerdict::Pass);
        assert_eq!(g.check(&ask("/v4/admin-center", b"")), GateVerdict::Pass);
    }
}
