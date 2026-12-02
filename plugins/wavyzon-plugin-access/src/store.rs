//! The `.db` file behind the admin center (`WAVYZON_PLUGIN_ACCESS_DB`, SQLite).
//!
//! Nothing secret is kept in clear: a user's token and a magic link's code are
//! stored as their SHA-256, a blocked IP as an AES-256-GCM box plus an HMAC
//! index (to find it without decrypting every row). The node keeps users and
//! blocks in memory; this file is read at start and written on every change.
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS users (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL UNIQUE COLLATE NOCASE,
    token_hash  BLOB NOT NULL,
    enabled     INTEGER NOT NULL DEFAULT 1,
    scopes      TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS magic_links (
    code_hash   BLOB PRIMARY KEY,
    user_id     TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expires_at  INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS blocks (
    ip_index    BLOB PRIMARY KEY,
    ip_sealed   BLOB NOT NULL,
    action      TEXT NOT NULL,
    at          INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS failures (
    ip_index    BLOB NOT NULL,
    at          INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS failures_ip ON failures(ip_index, at);
";

/// A user row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRow {
    pub id: String,
    pub name: String,
    pub token_hash: [u8; 32],
    pub enabled: bool,
    pub scopes: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// A blocked IP row (the IP sealed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockRow {
    pub ip_index: [u8; 32],
    pub ip_sealed: Vec<u8>,
    pub action: String,
    pub at: i64,
}

pub struct Store {
    db: Connection,
}

fn hash32(v: Vec<u8>) -> rusqlite::Result<[u8; 32]> {
    v.try_into()
        .map_err(|_| rusqlite::Error::InvalidColumnType(0, "32-byte hash".into(), rusqlite::types::Type::Blob))
}

impl Store {
    /// Open (or create) the file; its directory is made private (0700) like
    /// the state file's.
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            let _ = private_dir(dir);
        }
        Self::init(Connection::open(path)?)
    }

    /// An in-memory store (tests).
    pub fn memory() -> rusqlite::Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(db: Connection) -> rusqlite::Result<Self> {
        db.pragma_update(None, "foreign_keys", "ON")?;
        // A crash never leaves half a change; WAL keeps reads cheap.
        let _ = db.pragma_update(None, "journal_mode", "WAL");
        db.execute_batch(SCHEMA)?;
        Ok(Self { db })
    }

    pub fn users(&self) -> rusqlite::Result<Vec<UserRow>> {
        let mut st = self.db.prepare(
            "SELECT id, name, token_hash, enabled, scopes, created_at, updated_at FROM users ORDER BY created_at",
        )?;
        st.query_map([], |r| {
            Ok(UserRow {
                id: r.get(0)?,
                name: r.get(1)?,
                token_hash: hash32(r.get(2)?)?,
                enabled: r.get(3)?,
                scopes: r.get(4)?,
                created_at: r.get(5)?,
                updated_at: r.get(6)?,
            })
        })?
        .collect()
    }

    pub fn insert_user(&self, u: &UserRow) -> rusqlite::Result<()> {
        self.db.execute(
            "INSERT INTO users (id, name, token_hash, enabled, scopes, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![u.id, u.name, u.token_hash.as_slice(), u.enabled, u.scopes, u.created_at, u.updated_at],
        )?;
        Ok(())
    }

    /// Everything but the id and the creation date.
    pub fn update_user(&self, u: &UserRow) -> rusqlite::Result<bool> {
        let n = self.db.execute(
            "UPDATE users SET name = ?2, token_hash = ?3, enabled = ?4, scopes = ?5, updated_at = ?6 WHERE id = ?1",
            params![u.id, u.name, u.token_hash.as_slice(), u.enabled, u.scopes, u.updated_at],
        )?;
        Ok(n == 1)
    }

    pub fn delete_user(&self, id: &str) -> rusqlite::Result<bool> {
        Ok(self.db.execute("DELETE FROM users WHERE id = ?1", [id])? == 1)
    }

    pub fn insert_link(&self, code_hash: &[u8; 32], user_id: &str, expires_at: i64) -> rusqlite::Result<()> {
        self.db.execute(
            "INSERT INTO magic_links (code_hash, user_id, expires_at) VALUES (?1, ?2, ?3)",
            params![code_hash.as_slice(), user_id, expires_at],
        )?;
        Ok(())
    }

    /// The user of a link still valid at `now`, the link spent either way.
    pub fn take_link(&self, code_hash: &[u8; 32], now: i64) -> rusqlite::Result<Option<String>> {
        let user: Option<(String, i64)> = self
            .db
            .query_row(
                "DELETE FROM magic_links WHERE code_hash = ?1 RETURNING user_id, expires_at",
                [code_hash.as_slice()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        self.db
            .execute("DELETE FROM magic_links WHERE expires_at <= ?1", [now])?;
        Ok(user.filter(|(_, exp)| *exp > now).map(|(id, _)| id))
    }

    /// Links of a user still open (when its token is rotated, they stay valid).
    pub fn delete_links_of(&self, user_id: &str) -> rusqlite::Result<()> {
        self.db
            .execute("DELETE FROM magic_links WHERE user_id = ?1", [user_id])?;
        Ok(())
    }

    pub fn blocks(&self) -> rusqlite::Result<Vec<BlockRow>> {
        let mut st = self
            .db
            .prepare("SELECT ip_index, ip_sealed, action, at FROM blocks ORDER BY at")?;
        st.query_map([], |r| {
            Ok(BlockRow {
                ip_index: hash32(r.get(0)?)?,
                ip_sealed: r.get(1)?,
                action: r.get(2)?,
                at: r.get(3)?,
            })
        })?
        .collect()
    }

    pub fn insert_block(&self, b: &BlockRow) -> rusqlite::Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO blocks (ip_index, ip_sealed, action, at) VALUES (?1, ?2, ?3, ?4)",
            params![b.ip_index.as_slice(), b.ip_sealed, b.action, b.at],
        )?;
        Ok(())
    }

    pub fn delete_block(&self, ip_index: &[u8; 32]) -> rusqlite::Result<bool> {
        Ok(self
            .db
            .execute("DELETE FROM blocks WHERE ip_index = ?1", [ip_index.as_slice()])?
            == 1)
    }

    /// Failures newer than `since`, oldest first.
    pub fn failures(&self, since: i64) -> rusqlite::Result<Vec<([u8; 32], i64)>> {
        self.db.execute("DELETE FROM failures WHERE at < ?1", [since])?;
        let mut st = self.db.prepare("SELECT ip_index, at FROM failures ORDER BY at")?;
        st.query_map([], |r| Ok((hash32(r.get(0)?)?, r.get(1)?)))?.collect()
    }

    /// Record one failure, dropping that IP's failures older than `since`.
    pub fn insert_failure(&self, ip_index: &[u8; 32], at: i64, since: i64) -> rusqlite::Result<()> {
        self.db.execute(
            "DELETE FROM failures WHERE ip_index = ?1 AND at < ?2",
            params![ip_index.as_slice(), since],
        )?;
        self.db.execute(
            "INSERT INTO failures (ip_index, at) VALUES (?1, ?2)",
            params![ip_index.as_slice(), at],
        )?;
        Ok(())
    }

    pub fn clear_failures(&self, ip_index: &[u8; 32]) -> rusqlite::Result<()> {
        self.db
            .execute("DELETE FROM failures WHERE ip_index = ?1", [ip_index.as_slice()])?;
        Ok(())
    }
}

#[cfg(unix)]
fn private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

#[cfg(not(unix))]
fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(id: &str, name: &str) -> UserRow {
        UserRow {
            id: id.into(),
            name: name.into(),
            token_hash: [7; 32],
            enabled: true,
            scopes: "players,tracks".into(),
            created_at: 1,
            updated_at: 1,
        }
    }

    #[test]
    fn users_round_trip_and_names_are_unique_without_case() {
        let s = Store::memory().unwrap();
        s.insert_user(&user("a", "ihorizon")).unwrap();
        assert!(s.insert_user(&user("b", "iHorizon")).is_err());
        let mut u = s.users().unwrap().remove(0);
        u.enabled = false;
        u.token_hash = [9; 32];
        assert!(s.update_user(&u).unwrap());
        assert_eq!(s.users().unwrap(), vec![u]);
        assert!(s.delete_user("a").unwrap());
        assert!(!s.delete_user("a").unwrap());
    }

    #[test]
    fn a_magic_link_is_spent_once_and_expires() {
        let s = Store::memory().unwrap();
        s.insert_user(&user("a", "bot")).unwrap();
        s.insert_link(&[1; 32], "a", 100).unwrap();
        s.insert_link(&[2; 32], "a", 50).unwrap();
        assert_eq!(s.take_link(&[1; 32], 60).unwrap().as_deref(), Some("a"));
        assert_eq!(s.take_link(&[1; 32], 60).unwrap(), None);
        // Expired at 60: gone, and swept.
        assert_eq!(s.take_link(&[2; 32], 60).unwrap(), None);
        // Deleting the user deletes its links.
        s.insert_link(&[3; 32], "a", 100).unwrap();
        s.delete_user("a").unwrap();
        assert_eq!(s.take_link(&[3; 32], 60).unwrap(), None);
    }

    #[test]
    fn blocks_and_failures() {
        let s = Store::memory().unwrap();
        let b = BlockRow {
            ip_index: [4; 32],
            ip_sealed: vec![1, 2, 3],
            action: "BLOCK".into(),
            at: 10,
        };
        s.insert_block(&b).unwrap();
        assert_eq!(s.blocks().unwrap(), vec![b]);
        assert!(s.delete_block(&[4; 32]).unwrap());
        assert!(s.blocks().unwrap().is_empty());

        s.insert_failure(&[5; 32], 10, 0).unwrap();
        s.insert_failure(&[5; 32], 20, 0).unwrap();
        s.insert_failure(&[6; 32], 30, 0).unwrap();
        // Window from 15: the first one is dropped.
        assert_eq!(s.failures(15).unwrap(), vec![([5; 32], 20), ([6; 32], 30)]);
        s.clear_failures(&[5; 32]).unwrap();
        assert_eq!(s.failures(0).unwrap(), vec![([6; 32], 30)]);
    }
}
