//! Users, their tokens and rights, magic links, blocked IPs and the fail2ban
//! counters. Users and blocks live in memory (the request path), the `.db`
//! file is written on every change and read at start.
use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use hmac::{Hmac, Mac};
use parking_lot::{Mutex, RwLock};
use rand::RngCore;
use sha2::{Digest, Sha256};

use crate::rule::{Action, Rule};
use crate::store::{BlockRow, Store, UserRow};

pub fn unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Constant-time comparison (only the length leaks).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// What a user's token may reach (`WAVYZON_*` routes grouped by use).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Scopes(u8);

impl Scopes {
    /// WebSockets, sessions and their players (play music).
    pub const PLAYERS: Scopes = Scopes(1);
    /// Search and decode tracks, lyrics, analysis, plugin routes.
    pub const TRACKS: Scopes = Scopes(2);
    /// Node info, stats, clock, plugin list, metrics.
    pub const NODE: Scopes = Scopes(4);
    /// The peer cache routes (`/v1/cache/*`).
    pub const CACHE: Scopes = Scopes(8);
    pub const ALL: Scopes = Scopes(15);
    /// A new user's rights: what a music bot needs.
    pub const DEFAULT: Scopes = Scopes(1 | 2 | 4);
    const NAMES: [(&'static str, Scopes); 4] = [
        ("players", Self::PLAYERS),
        ("tracks", Self::TRACKS),
        ("node", Self::NODE),
        ("cache", Self::CACHE),
    ];

    pub fn contains(self, other: Scopes) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn names(self) -> Vec<&'static str> {
        Self::NAMES
            .iter()
            .filter(|(_, s)| self.contains(*s))
            .map(|(n, _)| *n)
            .collect()
    }

    /// From names; an unknown name is an error (the admin center shows it).
    pub fn parse<'a>(names: impl IntoIterator<Item = &'a str>) -> Result<Self, String> {
        let mut out = Scopes(0);
        for n in names.into_iter().map(str::trim).filter(|n| !n.is_empty()) {
            let s = Self::NAMES
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(n))
                .map(|(_, s)| *s)
                .ok_or_else(|| format!("unknown scope {n:?} (players, tracks, node, cache)"))?;
            out = Scopes(out.0 | s.0);
        }
        Ok(out)
    }

    /// The right a route needs.
    pub fn for_path(path: &str) -> Scopes {
        let exact = |p: &str| path == p;
        if path.starts_with("/v1/sessions") || path.starts_with("/v4/sessions") || path.ends_with("/websocket") {
            Self::PLAYERS
        } else if path.starts_with("/v1/cache/") {
            Self::CACHE
        } else if [
            "/v1/info",
            "/v1/stats",
            "/v1/clock",
            "/v1/plugins",
            "/metrics",
            "/version",
            "/v4/info",
            "/v4/stats",
        ]
        .into_iter()
        .any(exact)
        {
            Self::NODE
        } else {
            Self::TRACKS
        }
    }
}

/// A user, as kept in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub scopes: Scopes,
    pub created_at: i64,
    pub updated_at: i64,
}

/// A blocked IP, for the admin center.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockView {
    /// Hex of the HMAC index: the handle to unblock it.
    pub id: String,
    /// The IP, or `null` when it can't be decrypted any more (key changed).
    pub ip: Option<String>,
    pub action: &'static str,
    pub at: i64,
    /// When an `IGNORE` ends (ms); absent for a block, which is for good.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<i64>,
}

/// Tokens of a new user / a rotation / a claimed link: shown once.
pub const TOKEN_PREFIX: &str = "wz_";
/// How long a magic link stays valid.
pub const LINK_TTL_MS: i64 = 24 * 3_600 * 1_000;
/// IPs whose failures are tracked at once; past it new IPs aren't (logged).
const MAX_TRACKED_IPS: usize = 50_000;
const MAX_USERS: usize = 1_000;
pub const NAME_MAX: usize = 64;

/// The AES-256 key that seals blocked IPs and the HMAC key that indexes them.
pub struct Keys {
    seal: Aes256Gcm,
    index: Vec<u8>,
}

impl Keys {
    /// Read the plugin's key file, or create it (64 random bytes, owner-only).
    /// A file of another length is refused rather than replaced: that would
    /// make every blocked IP unreadable.
    pub fn load_or_create(path: &Path) -> std::io::Result<Self> {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut b = vec![0u8; 64];
                rand::rng().fill_bytes(&mut b);
                write_private(path, &b)?;
                b
            }
            Err(e) => return Err(e),
        };
        if bytes.len() != 64 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{} must hold 64 bytes, it holds {}", path.display(), bytes.len()),
            ));
        }
        Ok(Keys {
            seal: Aes256Gcm::new_from_slice(&bytes[..32]).expect("32 bytes"),
            index: bytes[32..].to_vec(),
        })
    }

    /// Keys from a passphrase (tests).
    pub fn derive(secret: &str) -> Self {
        let d = |label: &str| {
            Sha256::new()
                .chain_update(label)
                .chain_update([0])
                .chain_update(secret)
                .finalize()
        };
        Keys {
            seal: Aes256Gcm::new(&d("wavyzon access ip seal v1")),
            index: d("wavyzon access ip index v1").to_vec(),
        }
    }

    fn index(&self, ip: IpAddr) -> [u8; 32] {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&self.index).expect("any key length");
        mac.update(ip.to_string().as_bytes());
        mac.finalize().into_bytes().into()
    }

    fn seal(&self, ip: IpAddr) -> Vec<u8> {
        let mut nonce = [0u8; 12];
        rand::rng().fill_bytes(&mut nonce);
        let mut out = nonce.to_vec();
        out.extend(
            self.seal
                .encrypt(Nonce::from_slice(&nonce), ip.to_string().as_bytes())
                .expect("AES-GCM encryption of a few bytes"),
        );
        out
    }

    fn open(&self, sealed: &[u8]) -> Option<String> {
        let (nonce, body) = sealed.split_at_checked(12)?;
        let plain = self.seal.decrypt(Nonce::from_slice(nonce), body).ok()?;
        String::from_utf8(plain).ok()
    }
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(bytes)
}

#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, bytes)
}

pub fn hash(secret: &str) -> [u8; 32] {
    Sha256::digest(secret.as_bytes()).into()
}

fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    rand::rng().fill_bytes(&mut b);
    hex::encode(b)
}

/// A fresh token: `wz_` + 40 hex characters (160 random bits).
pub fn new_token() -> String {
    format!("{TOKEN_PREFIX}{}", random_hex(20))
}

#[derive(Default)]
struct Users {
    by_token: HashMap<[u8; 32], Arc<User>>,
    rows: HashMap<String, UserRow>,
}

impl Users {
    fn load(rows: Vec<UserRow>) -> Self {
        let mut u = Users::default();
        for r in rows {
            u.put(r);
        }
        u
    }

    fn put(&mut self, r: UserRow) {
        if let Some(old) = self.rows.get(&r.id) {
            self.by_token.remove(&old.token_hash);
        }
        let user = Arc::new(User {
            id: r.id.clone(),
            name: r.name.clone(),
            enabled: r.enabled,
            scopes: Scopes::parse(r.scopes.split(',')).unwrap_or_default(),
            created_at: r.created_at,
            updated_at: r.updated_at,
        });
        self.by_token.insert(r.token_hash, user);
        self.rows.insert(r.id.clone(), r);
    }

    fn remove(&mut self, id: &str) -> Option<UserRow> {
        let r = self.rows.remove(id)?;
        self.by_token.remove(&r.token_hash);
        Some(r)
    }
}

/// Why an admin change was refused (the admin center shows the message).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccessError {
    BadRequest(String),
    NotFound,
    Conflict(String),
    Storage(String),
}

impl From<rusqlite::Error> for AccessError {
    fn from(e: rusqlite::Error) -> Self {
        AccessError::Storage(e.to_string())
    }
}

pub type AccessResult<T> = Result<T, AccessError>;

/// Users, blocks and the fail2ban counters of a node.
pub struct Access {
    admin_token: String,
    rule: Option<Rule>,
    keys: Keys,
    store: Option<Mutex<Store>>,
    users: RwLock<Users>,
    blocks: RwLock<HashMap<[u8; 32], Action>>,
    failures: Mutex<HashMap<[u8; 32], VecDeque<i64>>>,
    /// `IGNORE`d IPs: index -> (IP, since, until), in memory only.
    ignored: Mutex<HashMap<[u8; 32], (IpAddr, i64, i64)>>,
}

impl Access {
    /// Open the `.db` file and the key file.
    pub fn open(admin_token: &str, rule: Option<Rule>, keys: Keys, db: &Path) -> rusqlite::Result<Self> {
        Ok(Self::with_store(
            admin_token.to_string(),
            rule,
            keys,
            Some(Store::open(db)?),
        ))
    }

    /// The same, on a store already open (tests: [`Store::memory`]); `None`
    /// does nothing at all.
    pub fn with_store(admin_token: String, rule: Option<Rule>, keys: Keys, store: Option<Store>) -> Self {
        let (users, blocks, failures) = match &store {
            None => Default::default(),
            Some(s) => {
                let users = s.users().unwrap_or_else(|e| {
                    tracing::error!(error = %e, "access: could not read the users");
                    Vec::new()
                });
                let blocks: HashMap<_, _> = s
                    .blocks()
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|b| Action::parse(&b.action).map(|a| (b.ip_index, a)))
                    .collect();
                let mut failures: HashMap<[u8; 32], VecDeque<i64>> = HashMap::new();
                if let Some(r) = rule {
                    let since = unix_ms() - r.window.as_millis() as i64;
                    for (ip, at) in s.failures(since).unwrap_or_default() {
                        failures.entry(ip).or_default().push_back(at);
                    }
                }
                (Users::load(users), blocks, failures)
            }
        };
        Self {
            admin_token,
            rule,
            keys,
            store: store.map(Mutex::new),
            users: RwLock::new(users),
            blocks: RwLock::new(blocks),
            failures: Mutex::new(failures),
            ignored: Mutex::new(HashMap::new()),
        }
    }

    /// Whether the admin center is on.
    pub fn admin_enabled(&self) -> bool {
        !self.admin_token.is_empty() && self.store.is_some()
    }

    pub fn rule(&self) -> Option<Rule> {
        self.rule
    }

    pub fn is_admin(&self, authorization: &[u8]) -> bool {
        self.admin_enabled() && constant_time_eq(authorization, self.admin_token.as_bytes())
    }

    /// The user of a token (enabled or not: the caller says why it's refused).
    pub fn user_by_token(&self, token: &[u8]) -> Option<Arc<User>> {
        if !token.starts_with(TOKEN_PREFIX.as_bytes()) {
            return None;
        }
        let h: [u8; 32] = Sha256::digest(token).into();
        self.users.read().by_token.get(&h).cloned()
    }

    pub fn users(&self) -> Vec<User> {
        let users = self.users.read();
        let mut out: Vec<User> = users.by_token.values().map(|u| (**u).clone()).collect();
        out.sort_by_key(|u| u.created_at);
        out
    }

    fn store(&self) -> AccessResult<parking_lot::MutexGuard<'_, Store>> {
        self.store
            .as_ref()
            .map(Mutex::lock)
            .ok_or_else(|| AccessError::BadRequest("the admin center is off".into()))
    }

    fn clean_name(name: &str) -> AccessResult<String> {
        let n = name.trim();
        if n.is_empty() || n.chars().count() > NAME_MAX || n.chars().any(char::is_control) {
            return Err(AccessError::BadRequest(format!(
                "a name is 1 to {NAME_MAX} characters, no control characters"
            )));
        }
        Ok(n.to_string())
    }

    fn name_taken(&self, name: &str, except: Option<&str>) -> bool {
        self.users
            .read()
            .rows
            .values()
            .any(|r| r.name.eq_ignore_ascii_case(name) && Some(r.id.as_str()) != except)
    }

    /// A new user and its token (the only time the token is shown).
    pub fn create_user(&self, name: &str, scopes: Scopes) -> AccessResult<(User, String)> {
        let name = Self::clean_name(name)?;
        if self.users.read().rows.len() >= MAX_USERS {
            return Err(AccessError::Conflict(format!("at most {MAX_USERS} users")));
        }
        if self.name_taken(&name, None) {
            return Err(AccessError::Conflict(format!("a user is already named {name:?}")));
        }
        let token = new_token();
        let now = unix_ms();
        let row = UserRow {
            id: random_hex(8),
            name,
            token_hash: hash(&token),
            enabled: true,
            scopes: scopes.names().join(","),
            created_at: now,
            updated_at: now,
        };
        self.store()?.insert_user(&row)?;
        let id = row.id.clone();
        self.users.write().put(row);
        Ok((self.user(&id).expect("just added"), token))
    }

    pub fn user(&self, id: &str) -> Option<User> {
        let users = self.users.read();
        let row = users.rows.get(id)?;
        users.by_token.get(&row.token_hash).map(|u| (**u).clone())
    }

    /// Change a user's name, rights or state; `None` leaves it as is.
    pub fn update_user(
        &self,
        id: &str,
        name: Option<&str>,
        enabled: Option<bool>,
        scopes: Option<Scopes>,
    ) -> AccessResult<User> {
        let mut row = self.users.read().rows.get(id).cloned().ok_or(AccessError::NotFound)?;
        if let Some(n) = name {
            let n = Self::clean_name(n)?;
            if self.name_taken(&n, Some(id)) {
                return Err(AccessError::Conflict(format!("a user is already named {n:?}")));
            }
            row.name = n;
        }
        if let Some(e) = enabled {
            row.enabled = e;
        }
        if let Some(s) = scopes {
            row.scopes = s.names().join(",");
        }
        row.updated_at = unix_ms();
        self.store()?.update_user(&row)?;
        self.users.write().put(row);
        Ok(self.user(id).expect("just updated"))
    }

    pub fn delete_user(&self, id: &str) -> AccessResult<()> {
        if !self.store()?.delete_user(id)? {
            return Err(AccessError::NotFound);
        }
        self.users.write().remove(id);
        Ok(())
    }

    /// A new token for a user; the old one stops working at once.
    pub fn rotate_token(&self, id: &str) -> AccessResult<String> {
        let mut row = self.users.read().rows.get(id).cloned().ok_or(AccessError::NotFound)?;
        let token = new_token();
        row.token_hash = hash(&token);
        row.updated_at = unix_ms();
        self.store()?.update_user(&row)?;
        self.users.write().put(row);
        Ok(token)
    }

    /// A one-time code giving the user a new token (`/v4/admin-center/claim/<code>`).
    pub fn magic_link(&self, id: &str) -> AccessResult<(String, i64)> {
        if !self.users.read().rows.contains_key(id) {
            return Err(AccessError::NotFound);
        }
        let code = random_hex(24);
        let expires = unix_ms() + LINK_TTL_MS;
        self.store()?.insert_link(&hash(&code), id, expires)?;
        Ok((code, expires))
    }

    /// Spend a magic link: the user's id, name and new token, or `None`
    /// (unknown, used or expired: one answer for all three).
    pub fn claim(&self, code: &str) -> AccessResult<Option<(String, String, String)>> {
        let Some(id) = self.store()?.take_link(&hash(code.trim()), unix_ms())? else {
            return Ok(None);
        };
        let token = self.rotate_token(&id)?;
        let name = self.user(&id).map(|u| u.name).unwrap_or_default();
        Ok(Some((id, name, token)))
    }

    /// How a blocked (or ignored) IP is treated, if it is.
    pub fn blocked(&self, ip: IpAddr) -> Option<Action> {
        let blocks = self.blocks.read();
        let mut ignored = self.ignored.lock();
        if blocks.is_empty() && ignored.is_empty() {
            return None;
        }
        let index = self.keys.index(ip);
        if let Some(action) = blocks.get(&index) {
            return Some(*action);
        }
        match ignored.get(&index) {
            Some((_, _, until)) if *until > unix_ms() => Some(Action::Ignore),
            Some(_) => {
                ignored.remove(&index);
                None
            }
            None => None,
        }
    }

    pub fn blocks(&self) -> Vec<BlockView> {
        let Ok(store) = self.store() else { return Vec::new() };
        store
            .blocks()
            .unwrap_or_default()
            .into_iter()
            .map(|b| BlockView {
                id: hex::encode(b.ip_index),
                ip: self.keys.open(&b.ip_sealed),
                action: Action::parse(&b.action).map(Action::as_str).unwrap_or("BLOCK"),
                at: b.at,
                until: None,
            })
            .chain(self.ignoring())
            .collect()
    }

    /// The IPs `IGNORE`d right now.
    fn ignoring(&self) -> Vec<BlockView> {
        let now = unix_ms();
        let mut ignored = self.ignored.lock();
        ignored.retain(|_, (_, _, until)| *until > now);
        ignored
            .iter()
            .map(|(index, (ip, at, until))| BlockView {
                id: hex::encode(index),
                ip: Some(ip.to_string()),
                action: Action::Ignore.as_str(),
                at: *at,
                until: Some(*until),
            })
            .collect()
    }

    /// Block an IP for good (the admin center, or fail2ban). `IGNORE` is
    /// fail2ban's alone: it lasts one window.
    pub fn block(&self, ip: IpAddr, action: Action) -> AccessResult<()> {
        let index = self.keys.index(ip);
        if action == Action::Ignore {
            let window = self.rule.map(|r| r.window.as_millis() as i64).unwrap_or(0);
            let now = unix_ms();
            self.failures.lock().remove(&index);
            if let Ok(store) = self.store() {
                store.clear_failures(&index)?;
            }
            self.ignored.lock().insert(index, (ip, now, now + window));
            return Ok(());
        }
        let row = BlockRow {
            ip_index: index,
            ip_sealed: self.keys.seal(ip),
            action: action.as_str().into(),
            at: unix_ms(),
        };
        {
            let store = self.store()?;
            store.insert_block(&row)?;
            store.clear_failures(&index)?;
        }
        self.failures.lock().remove(&index);
        self.blocks.write().insert(index, action);
        Ok(())
    }

    /// Lift a block by its id (hex of the index).
    pub fn unblock(&self, id: &str) -> AccessResult<()> {
        let index: [u8; 32] = hex::decode(id)
            .ok()
            .and_then(|v| v.try_into().ok())
            .ok_or(AccessError::NotFound)?;
        if self.ignored.lock().remove(&index).is_some() {
            return Ok(());
        }
        if !self.store()?.delete_block(&index)? {
            return Err(AccessError::NotFound);
        }
        self.blocks.write().remove(&index);
        Ok(())
    }

    /// A failed authentication from `ip`. Returns the action when this one
    /// blocked it.
    pub fn fail(&self, ip: Option<IpAddr>) -> Option<Action> {
        let (Some(rule), Some(ip)) = (self.rule, ip) else {
            return None;
        };
        let index = self.keys.index(ip);
        let now = unix_ms();
        let since = now - rule.window.as_millis() as i64;
        let count = {
            let mut failures = self.failures.lock();
            if !failures.contains_key(&index) && failures.len() >= MAX_TRACKED_IPS {
                failures.retain(|_, q| q.back().is_some_and(|at| *at >= since));
                if failures.len() >= MAX_TRACKED_IPS {
                    tracing::warn!(
                        tracked = failures.len(),
                        "fail2ban: too many IPs tracked, this failure is not counted"
                    );
                    return None;
                }
            }
            let q = failures.entry(index).or_default();
            while q.front().is_some_and(|at| *at < since) {
                q.pop_front();
            }
            q.push_back(now);
            q.len()
        };
        if let Ok(store) = self.store()
            && let Err(e) = store.insert_failure(&index, now, since)
        {
            tracing::error!(error = %e, "fail2ban: could not record a failure");
        }
        if count < rule.tries as usize {
            return None;
        }
        match self.block(ip, rule.action) {
            Ok(()) => {
                tracing::warn!(action = rule.action.as_str(), tries = count, "fail2ban: blocked an IP");
                Some(rule.action)
            }
            Err(e) => {
                tracing::error!(error = ?e, "fail2ban: could not block an IP");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    fn access(rule: Option<&str>) -> Access {
        Access::with_store(
            "admin-token-0123456789".into(),
            rule.map(|r| Rule::parse(r).unwrap()),
            Keys::derive("test"),
            Some(Store::memory().unwrap()),
        )
    }

    const IP: IpAddr = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7));

    #[test]
    fn users_get_a_token_shown_once_and_hashed() {
        let a = access(None);
        let (u, token) = a.create_user(" iHorizon ", Scopes::DEFAULT).unwrap();
        assert_eq!(u.name, "iHorizon");
        assert!(token.starts_with("wz_") && token.len() == 43);
        assert_eq!(a.user_by_token(token.as_bytes()).unwrap().id, u.id);
        assert!(
            a.user_by_token(b"wz_0000000000000000000000000000000000000000")
                .is_none()
        );
        assert_eq!(
            a.create_user("ihorizon", Scopes::DEFAULT).unwrap_err(),
            AccessError::Conflict("a user is already named \"ihorizon\"".into())
        );

        let new = a.rotate_token(&u.id).unwrap();
        assert!(a.user_by_token(token.as_bytes()).is_none());
        assert!(a.user_by_token(new.as_bytes()).is_some());
    }

    #[test]
    fn rights_and_state_are_editable() {
        let a = access(None);
        let (u, token) = a.create_user("bot", Scopes::DEFAULT).unwrap();
        let scopes = a.user_by_token(token.as_bytes()).unwrap().scopes;
        assert!(scopes.contains(Scopes::PLAYERS) && !scopes.contains(Scopes::CACHE));
        let u = a.update_user(&u.id, None, Some(false), Some(Scopes::TRACKS)).unwrap();
        assert!(!u.enabled);
        assert_eq!(u.scopes.names(), ["tracks"]);
        assert!(a.delete_user(&u.id).is_ok());
        assert!(a.user_by_token(token.as_bytes()).is_none());
        assert_eq!(a.delete_user(&u.id).unwrap_err(), AccessError::NotFound);
    }

    #[test]
    fn a_magic_link_gives_a_new_token_once() {
        let a = access(None);
        let (u, old) = a.create_user("bot", Scopes::DEFAULT).unwrap();
        let (code, _) = a.magic_link(&u.id).unwrap();
        let (id, name, token) = a.claim(&code).unwrap().unwrap();
        assert_eq!((id.as_str(), name.as_str()), (u.id.as_str(), "bot"));
        assert!(a.user_by_token(token.as_bytes()).is_some());
        assert!(a.user_by_token(old.as_bytes()).is_none());
        assert_eq!(a.claim(&code).unwrap(), None);
    }

    #[test]
    fn scopes_by_route() {
        assert_eq!(Scopes::for_path("/v4/websocket"), Scopes::PLAYERS);
        assert_eq!(Scopes::for_path("/v4/sessions/abc/players/1"), Scopes::PLAYERS);
        assert_eq!(Scopes::for_path("/v1/cache/index"), Scopes::CACHE);
        assert_eq!(Scopes::for_path("/v4/info"), Scopes::NODE);
        assert_eq!(Scopes::for_path("/metrics"), Scopes::NODE);
        assert_eq!(Scopes::for_path("/v4/loadtracks"), Scopes::TRACKS);
        assert_eq!(Scopes::for_path("/v1/plugins/example/tone"), Scopes::TRACKS);
        assert_eq!(Scopes::parse(["players", "Cache"]).unwrap(), Scopes(9));
        assert!(Scopes::parse(["admin"]).is_err());
    }

    #[test]
    fn fail2ban_blocks_at_the_last_try_sealed_and_lifted() {
        let a = access(Some("3:20d:BLOCK"));
        assert_eq!(a.fail(Some(IP)), None);
        assert_eq!(a.fail(Some(IP)), None);
        assert_eq!(a.blocked(IP), None);
        assert_eq!(a.fail(Some(IP)), Some(Action::Block));
        assert_eq!(a.blocked(IP), Some(Action::Block));
        assert_eq!(a.blocked(IpAddr::V4(Ipv4Addr::LOCALHOST)), None);

        let list = a.blocks();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].ip.as_deref(), Some("203.0.113.7"));
        a.unblock(&list[0].id).unwrap();
        assert_eq!(a.blocked(IP), None);
        // Counting starts again from zero.
        assert_eq!(a.fail(Some(IP)), None);
    }

    #[test]
    fn fail2ban_forgets_failures_older_than_the_window() {
        let a = access(Some("2:1min:IGNORE_BLOCK"));
        // An old failure, out of the window.
        a.failures
            .lock()
            .entry(a.keys.index(IP))
            .or_default()
            .push_back(unix_ms() - 120_000);
        assert_eq!(a.fail(Some(IP)), None);
        assert_eq!(a.fail(Some(IP)), Some(Action::IgnoreBlock));
    }

    #[test]
    fn the_sealed_ip_only_opens_with_the_same_secret() {
        let k = Keys::derive("one");
        let sealed = k.seal(IP);
        assert_eq!(k.open(&sealed).as_deref(), Some("203.0.113.7"));
        assert_eq!(Keys::derive("two").open(&sealed), None);
        assert_ne!(Keys::derive("one").index(IP), Keys::derive("two").index(IP));
    }

    #[test]
    fn the_key_file_is_made_once_and_kept() {
        let dir = std::env::temp_dir().join(format!("wz-access-key-{}", random_hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ip.key");
        let sealed = Keys::load_or_create(&path).unwrap().seal(IP);
        assert_eq!(
            Keys::load_or_create(&path).unwrap().open(&sealed).as_deref(),
            Some("203.0.113.7")
        );
        std::fs::write(&path, b"short").unwrap();
        assert!(Keys::load_or_create(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn without_a_store_nothing_happens() {
        let a = Access::with_store(String::new(), None, Keys::derive("x"), None);
        assert!(!a.admin_enabled());
        assert!(!a.is_admin(b""));
        assert_eq!(a.fail(Some(IP)), None);
        assert_eq!(a.blocked(IP), None);
        assert!(a.create_user("x", Scopes::ALL).is_err());
    }
}
