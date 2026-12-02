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
//! - `DB`: the `.db` file, default `$WAVYZON_DATA_DIR/plugins/access/access.db`.
//!
//! `WAVYZON_PASSWORD` keeps working as the node's main account. Blocked IPs are
//! stored sealed with AES-256-GCM (key file `ip.key`, owner-only, next to the
//! database) and found through an HMAC index.
pub mod access;
pub mod admin;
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
use rule::{Action, Rule};

/// What the gate and the admin routes share.
pub struct Shared {
    pub access: Access,
    sessions: OnceLock<Arc<dyn SessionsHandle>>,
}

impl Shared {
    pub fn new(access: Access) -> Self {
        Self {
            access,
            sessions: OnceLock::new(),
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
        self.access.blocked(ip) != Some(Action::IgnoreBlock)
    }

    fn check(&self, r: &GateRequest<'_>) -> GateVerdict {
        if r.ip.is_some_and(|ip| self.access.blocked(ip).is_some()) {
            return deny(403, "this address is blocked");
        }
        if self.access.admin_enabled() {
            if admin::is_public(r.path) {
                return GateVerdict::Public;
            }
            if admin::is_admin(r.path) {
                if self.access.is_admin(r.authorization) {
                    return GateVerdict::Public;
                }
                self.access.fail(r.ip);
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

    fn failed(&self, ip: Option<IpAddr>) {
        self.access.fail(ip);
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
        let db = self
            .setting(ctx, "db")
            .map(PathBuf::from)
            .unwrap_or_else(|| ctx.data_dir.join("access.db"));
        let keys = Keys::load_or_create(&ctx.data_dir.join("ip.key"))
            .map_err(|e| PluginError::Other(format!("access: the key file: {e}")))?;
        let access = Access::open(&admin_token, rule, keys, &db)
            .map_err(|e| PluginError::Other(format!("access: {}: {e}", db.display())))?;
        let shared = Arc::new(Shared::new(access));
        reg.gate(shared.clone());
        if shared.access.admin_enabled() {
            reg.root_routes(admin::routes(shared.clone()));
        }
        tracing::info!(
            admin_center = shared.access.admin_enabled(),
            fail2ban = ?rule.map(|r| r.to_string()),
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

    fn gate(rule: Option<&str>) -> Shared {
        Shared::new(Access::with_store(
            ADMIN.into(),
            rule.map(|r| Rule::parse(r).unwrap()),
            Keys::derive("test"),
            Some(Store::memory().unwrap()),
        ))
    }

    fn ask<'a>(path: &'a str, auth: &'a [u8]) -> GateRequest<'a> {
        GateRequest {
            ip: IP,
            path,
            authorization: auth,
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
        g.failed(IP);
        assert!(!g.accept(IP.unwrap()));
    }

    #[test]
    fn without_an_admin_token_the_admin_routes_are_not_its_business() {
        let g = Shared::new(Access::with_store(
            String::new(),
            Some(Rule::parse("3:1d:BLOCK").unwrap()),
            Keys::derive("test"),
            Some(Store::memory().unwrap()),
        ));
        assert_eq!(g.check(&ask("/v4/admin/overview", b"x")), GateVerdict::Pass);
        assert_eq!(g.check(&ask("/v4/admin-center", b"")), GateVerdict::Pass);
    }
}
