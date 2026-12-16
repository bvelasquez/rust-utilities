//! Versioned SQLite migrations for `tmd.db` and `auth.db`.
//!
//! On-disk `schema_version` is stored as text so existing `"1"` files still
//! parse. A missing version with existing tables is treated as v1. Newer
//! versions than this binary are refused.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context};
use rusqlite::{params, Connection, OptionalExtension};

use crate::events::now_ms;

pub const META_SCHEMA: &str = "schema_version";

/// Current `tmd.db` schema. v1 is the original JSON cache; v2 stamps an
/// integer version and ensures the outbox state index exists.
pub const STORE_SCHEMA_VERSION: i64 = 2;

/// Current `auth.db` schema. v1 is devices + pairing codes, including the
/// `scopes` column that used to be added by a one-off ALTER.
pub const AUTH_SCHEMA_VERSION: i64 = 1;

const STORE_V1_SQL: &str = "
CREATE TABLE IF NOT EXISTS meta (
    k TEXT PRIMARY KEY,
    v TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS chats (
    guid TEXT PRIMARY KEY,
    json TEXT NOT NULL,
    last_activity_ms INTEGER NOT NULL,
    kind TEXT NOT NULL,
    direct_handle TEXT
);
CREATE TABLE IF NOT EXISTS messages (
    guid TEXT PRIMARY KEY,
    chat_guid TEXT NOT NULL,
    sent_ms INTEGER NOT NULL,
    json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_messages_chat ON messages(chat_guid, sent_ms, guid);
CREATE TABLE IF NOT EXISTS events (
    seq INTEGER PRIMARY KEY,
    ts_ms INTEGER NOT NULL,
    json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS outbox (
    client_id TEXT PRIMARY KEY,
    json TEXT NOT NULL,
    state TEXT NOT NULL,
    created_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS contact_marks (
    handle TEXT PRIMARY KEY,
    status TEXT NOT NULL,
    updated_ms INTEGER NOT NULL
);
";

pub fn parse_schema_version(raw: &str) -> Option<i64> {
    raw.trim().parse().ok()
}

pub fn read_schema_version(conn: &Connection) -> anyhow::Result<Option<i64>> {
    if !table_exists(conn, "meta")? {
        return Ok(None);
    }
    let raw: Option<String> = conn
        .query_row(
            "SELECT v FROM meta WHERE k = ?1",
            params![META_SCHEMA],
            |r| r.get(0),
        )
        .optional()
        .context("read schema_version")?;
    match raw {
        Some(v) => parse_schema_version(&v)
            .map(Some)
            .ok_or_else(|| anyhow!("schema_version {v:?} is not an integer")),
        None => Ok(None),
    }
}

pub fn stamp_schema_version(conn: &Connection, version: i64) -> anyhow::Result<()> {
    conn.execute(
        "INSERT INTO meta (k, v) VALUES (?1, ?2)
         ON CONFLICT(k) DO UPDATE SET v = excluded.v",
        params![META_SCHEMA, version.to_string()],
    )?;
    Ok(())
}

fn table_exists(conn: &Connection, name: &str) -> anyhow::Result<bool> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            params![name],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

fn column_exists(conn: &Connection, table: &str, column: &str) -> anyhow::Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let names = stmt.query_map([], |r| r.get::<_, String>(1))?;
    for name in names {
        if name? == column {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Copy `db`, `-wal`, and `-shm` into `data_dir/backups/` before a mutating migrate.
pub fn backup_sqlite(data_dir: &Path, db_name: &str) -> anyhow::Result<PathBuf> {
    let src = data_dir.join(db_name);
    if !src.exists() {
        return Ok(src);
    }
    let backups = data_dir.join("backups");
    std::fs::create_dir_all(&backups)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&backups, std::fs::Permissions::from_mode(0o700));
    }
    let stamp = now_ms();
    let dest = backups.join(format!("{db_name}.{stamp}.bak"));
    std::fs::copy(&src, &dest).with_context(|| format!("backup {}", src.display()))?;
    for suffix in ["-wal", "-shm"] {
        let side = data_dir.join(format!("{db_name}{suffix}"));
        if side.exists() {
            let _ = std::fs::copy(
                &side,
                backups.join(format!("{db_name}{suffix}.{stamp}.bak")),
            );
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o600));
    }
    Ok(dest)
}

fn checkpoint(conn: &Connection) {
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
}

/// Migrate `tmd.db` to [`STORE_SCHEMA_VERSION`].
pub fn migrate_store(conn: &Connection, data_dir: Option<&Path>) -> anyhow::Result<()> {
    conn.execute_batch("CREATE TABLE IF NOT EXISTS meta (k TEXT PRIMARY KEY, v TEXT NOT NULL);")?;
    let mut version = match read_schema_version(conn)? {
        Some(v) => v,
        None if table_exists(conn, "chats")? => 1,
        None => 0,
    };
    if version > STORE_SCHEMA_VERSION {
        return Err(anyhow!(
            "tmd.db schema version {version} is newer than this binary ({STORE_SCHEMA_VERSION}); upgrade tmd"
        ));
    }
    if version == STORE_SCHEMA_VERSION {
        // Keep CREATE IF NOT EXISTS so a stamped file still self-heals missing indexes.
        conn.execute_batch(STORE_V1_SQL)?;
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_outbox_state ON outbox(state, created_ms);",
        )?;
        stamp_schema_version(conn, STORE_SCHEMA_VERSION)?;
        return Ok(());
    }
    if version > 0 {
        if let Some(dir) = data_dir {
            checkpoint(conn);
            backup_sqlite(dir, "tmd.db")?;
        }
    }
    let tx = conn.unchecked_transaction()?;
    if version < 1 {
        tx.execute_batch(STORE_V1_SQL)?;
        version = 1;
    } else {
        tx.execute_batch(STORE_V1_SQL)?;
    }
    if version < 2 {
        tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_outbox_state ON outbox(state, created_ms);",
        )?;
        version = 2;
    }
    stamp_schema_version(&tx, version)?;
    tx.commit()?;
    Ok(())
}

const AUTH_V1_SQL: &str = "
CREATE TABLE IF NOT EXISTS meta (
    k TEXT PRIMARY KEY,
    v TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS devices (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    created_ms INTEGER NOT NULL,
    last_seen_ms INTEGER,
    scopes TEXT
);
CREATE TABLE IF NOT EXISTS pairing_codes (
    code_hash TEXT PRIMARY KEY,
    created_ms INTEGER NOT NULL,
    expires_ms INTEGER NOT NULL,
    used INTEGER NOT NULL DEFAULT 0
);
";

/// Migrate `auth.db` to [`AUTH_SCHEMA_VERSION`]. Never drops devices or token hashes.
pub fn migrate_auth(conn: &Connection, data_dir: Option<&Path>) -> anyhow::Result<()> {
    conn.execute_batch("CREATE TABLE IF NOT EXISTS meta (k TEXT PRIMARY KEY, v TEXT NOT NULL);")?;
    let version = match read_schema_version(conn)? {
        Some(v) => v,
        None if table_exists(conn, "devices")? => 0,
        None => 0,
    };
    if version > AUTH_SCHEMA_VERSION {
        return Err(anyhow!(
            "auth.db schema version {version} is newer than this binary ({AUTH_SCHEMA_VERSION}); upgrade tmd"
        ));
    }
    if version == AUTH_SCHEMA_VERSION {
        conn.execute_batch(AUTH_V1_SQL)?;
        ensure_devices_scopes(conn)?;
        stamp_schema_version(conn, AUTH_SCHEMA_VERSION)?;
        return Ok(());
    }
    if table_exists(conn, "devices")? {
        if let Some(dir) = data_dir {
            checkpoint(conn);
            backup_sqlite(dir, "auth.db")?;
        }
    }
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(AUTH_V1_SQL)?;
    ensure_devices_scopes(&tx)?;
    stamp_schema_version(&tx, AUTH_SCHEMA_VERSION)?;
    tx.commit()?;
    Ok(())
}

fn ensure_devices_scopes(conn: &Connection) -> anyhow::Result<()> {
    if table_exists(conn, "devices")? && !column_exists(conn, "devices", "scopes")? {
        conn.execute("ALTER TABLE devices ADD COLUMN scopes TEXT", [])?;
    }
    Ok(())
}

/// Read on-disk schema version without migrating. Used by doctor.
pub fn peek_schema_version(path: &Path) -> anyhow::Result<Option<i64>> {
    if !path.exists() {
        return Ok(None);
    }
    let conn = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    read_schema_version(&conn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use tempfile::tempdir;

    #[test]
    fn store_fresh_reaches_current() {
        let conn = Connection::open_in_memory().unwrap();
        migrate_store(&conn, None).unwrap();
        assert_eq!(
            read_schema_version(&conn).unwrap(),
            Some(STORE_SCHEMA_VERSION)
        );
    }

    #[test]
    fn store_opens_legacy_string_v1_and_migrates() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("tmd.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(STORE_V1_SQL).unwrap();
            conn.execute("INSERT INTO meta (k, v) VALUES ('schema_version', '1')", [])
                .unwrap();
            conn.execute(
                "INSERT INTO chats (guid, json, last_activity_ms, kind) VALUES ('c', '{}', 1, 'direct')",
                [],
            )
            .unwrap();
        }
        let conn = Connection::open(&path).unwrap();
        migrate_store(&conn, Some(dir.path())).unwrap();
        assert_eq!(
            read_schema_version(&conn).unwrap(),
            Some(STORE_SCHEMA_VERSION)
        );
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM chats", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
        let backups: Vec<_> = std::fs::read_dir(dir.path().join("backups"))
            .unwrap()
            .flatten()
            .collect();
        assert!(!backups.is_empty(), "v1 migrate must write a backup");
    }

    #[test]
    fn store_missing_version_with_tables_is_v1() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(STORE_V1_SQL).unwrap();
        migrate_store(&conn, None).unwrap();
        assert_eq!(
            read_schema_version(&conn).unwrap(),
            Some(STORE_SCHEMA_VERSION)
        );
    }

    #[test]
    fn store_refuses_newer() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(STORE_V1_SQL).unwrap();
        stamp_schema_version(&conn, STORE_SCHEMA_VERSION + 5).unwrap();
        let err = migrate_store(&conn, None).unwrap_err().to_string();
        assert!(err.contains("newer than this binary"), "{err}");
    }

    #[test]
    fn auth_adds_scopes_and_keeps_devices() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("auth.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE meta (k TEXT PRIMARY KEY, v TEXT NOT NULL);
                 CREATE TABLE devices (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    token_hash TEXT NOT NULL UNIQUE,
                    created_ms INTEGER NOT NULL,
                    last_seen_ms INTEGER
                 );
                 CREATE TABLE pairing_codes (
                    code_hash TEXT PRIMARY KEY,
                    created_ms INTEGER NOT NULL,
                    expires_ms INTEGER NOT NULL,
                    used INTEGER NOT NULL DEFAULT 0
                 );
                 INSERT INTO devices (id, name, token_hash, created_ms)
                 VALUES ('d1', 'phone', 'abc', 1);",
            )
            .unwrap();
        }
        let conn = Connection::open(&path).unwrap();
        migrate_auth(&conn, Some(dir.path())).unwrap();
        assert_eq!(
            read_schema_version(&conn).unwrap(),
            Some(AUTH_SCHEMA_VERSION)
        );
        let hash: String = conn
            .query_row("SELECT token_hash FROM devices WHERE id = 'd1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(hash, "abc");
        assert!(column_exists(&conn, "devices", "scopes").unwrap());
    }
}
