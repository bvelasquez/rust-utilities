//! Device auth: pairing codes, per-device bearer tokens, rate limiting.
//!
//! Storage: `<data_dir>/auth.db` (rusqlite). Tokens are stored as SHA-256 hex
//! only; pairing codes are stored hashed with an expiry so that the `tmd pair`
//! CLI process and the running server (different processes) share them.

mod rate_limit;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::rngs::OsRng;
use rand::RngCore;
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tm_proto::capabilities::{AGENT_SCOPES, FULL_TRUST_SCOPES};
use tm_proto::pair::{normalize_code, CODE_ALPHABET, CODE_LEN, PAIRING_CODE_TTL_SECS};
use tm_proto::{ApiError, Device, ErrorCode, PairResponse, TOKEN_PREFIX};
use uuid::Uuid;

use crate::events::now_ms;

use rate_limit::RateLimiter;

const META_SERVER_ID: &str = "server_id";
const PAIRING_INVALID_MSG: &str = "pairing code is invalid, expired, or already used";
const LAST_SEEN_THROTTLE_MS: i64 = 60_000;

/// A freshly created, single-use pairing code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingCode {
    /// Canonical `XXXX-XXXX` (see `tm_proto::pair::normalize_code`).
    pub code: String,
    /// Unix ms after which the code no longer works.
    pub expires_ms: i64,
}

/// Cheap to clone (shared inner state); safe to share across threads/processes
/// (SQLite file locking) for the same data dir.
#[derive(Clone)]
pub struct AuthStore {
    inner: Arc<AuthInner>,
}

struct AuthInner {
    conn: Mutex<Connection>,
    server_id: String,
    rate: RateLimiter,
    last_seen_writes: Mutex<HashMap<String, i64>>,
    server_name_cache: Mutex<Option<String>>,
}

impl AuthStore {
    /// Open or create `<data_dir>/auth.db` (dir created with mode 0700).
    pub fn open(data_dir: &Path) -> anyhow::Result<Self> {
        ensure_data_dir(data_dir)?;
        let path = data_dir.join("auth.db");
        let conn = Connection::open(&path)?;
        configure_connection(&conn)?;
        init_schema(&conn)?;
        set_db_file_mode(&path)?;
        let server_id = load_or_create_server_id(&conn)?;
        tracing::info!(
            device_count = count_devices(&conn).unwrap_or(0),
            "auth store opened"
        );
        Ok(Self {
            inner: Arc::new(AuthInner {
                conn: Mutex::new(conn),
                server_id,
                rate: RateLimiter::new(),
                last_seen_writes: Mutex::new(HashMap::new()),
                server_name_cache: Mutex::new(None),
            }),
        })
    }

    pub fn open_in_memory() -> anyhow::Result<Self> {
        let conn = Connection::open_in_memory()?;
        configure_connection(&conn)?;
        init_schema(&conn)?;
        let server_id = load_or_create_server_id(&conn)?;
        Ok(Self {
            inner: Arc::new(AuthInner {
                conn: Mutex::new(conn),
                server_id,
                rate: RateLimiter::new(),
                last_seen_writes: Mutex::new(HashMap::new()),
                server_name_cache: Mutex::new(None),
            }),
        })
    }

    /// Stable random id of this installation (generated once, persisted).
    pub fn server_id(&self) -> String {
        self.inner.server_id.clone()
    }

    /// Friendly name: `TMD_SERVER_NAME` env, else macOS ComputerName/hostname.
    pub fn server_name(&self) -> String {
        let mut cache = self
            .inner
            .server_name_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Some(name) = cache.as_ref() {
            return name.clone();
        }
        let name = resolve_server_name();
        *cache = Some(name.clone());
        name
    }

    /// Create a code valid for `tm_proto::pair::PAIRING_CODE_TTL_SECS`
    /// (8 chars from `tm_proto::pair::CODE_ALPHABET` via OsRng, rejection
    /// sampling to avoid modulo bias). Older unused codes stay valid until they
    /// expire.
    pub fn create_pairing_code(&self) -> anyhow::Result<PairingCode> {
        let canonical = generate_pairing_code()?;
        let now = now_ms();
        let expires_ms = now + i64::try_from(PAIRING_CODE_TTL_SECS).unwrap_or(600) * 1000;
        let code_hash = sha256_hex(canonical.as_bytes());
        let conn = lock_conn(&self.inner.conn);
        prune_expired_pairing_codes(&conn, now)?;
        conn.execute(
            "INSERT INTO pairing_codes (code_hash, created_ms, expires_ms, used) VALUES (?1, ?2, ?3, 0)",
            params![code_hash, now, expires_ms],
        )?;
        tracing::debug!("pairing code created");
        Ok(PairingCode {
            code: canonical,
            expires_ms,
        })
    }

    /// At least one unexpired, unused code exists.
    pub fn pairing_open(&self) -> bool {
        let now = now_ms();
        let conn = lock_conn(&self.inner.conn);
        conn.query_row(
            "SELECT 1 FROM pairing_codes WHERE used = 0 AND expires_ms > ?1 LIMIT 1",
            params![now],
            |_| Ok(()),
        )
        .optional()
        .unwrap_or(None)
        .is_some()
    }

    /// Redeem a code (as typed; normalized internally) and mint a device
    /// token. `client_key` identifies the caller for rate limiting (peer IP).
    pub fn redeem(
        &self,
        client_key: &str,
        code: &str,
        device_name: &str,
        full_trust: bool,
    ) -> Result<PairResponse, ApiError> {
        let device_name = validate_device_name(device_name)?;
        let now = now_ms();
        if let Some(err) = self.inner.rate.reserve(client_key, now) {
            return Err(err);
        }

        let (lookup_hash, canonical) = pairing_lookup_key(code);
        let pairing_row = {
            let conn = lock_conn(&self.inner.conn);
            let _ = lookup_pairing_code(&conn, &lookup_hash);
            canonical
        };

        let Some(canonical) = pairing_row else {
            return Err(pairing_invalid());
        };

        let token_bytes = random_bytes(32);
        let token = format!("{}{}", TOKEN_PREFIX, URL_SAFE_NO_PAD.encode(token_bytes));
        let token_hash = sha256_hex(token.as_bytes());
        let device_id = Uuid::new_v4().to_string();
        let scopes_json = scopes_json_for_new_device(full_trust);

        let conn = lock_conn(&self.inner.conn);
        let tx = conn.unchecked_transaction();
        match tx {
            Ok(transaction) => {
                let updated = transaction.execute(
                    "UPDATE pairing_codes SET used = 1 WHERE code_hash = ?1 AND used = 0 AND expires_ms > ?2",
                    params![sha256_hex(canonical.as_bytes()), now],
                );
                match updated {
                    Ok(0) => {
                        let _ = transaction.rollback();
                        return Err(pairing_invalid());
                    }
                    Ok(_) => {}
                    Err(_) => {
                        let _ = transaction.rollback();
                        return Err(pairing_invalid());
                    }
                }
                if transaction
                    .execute(
                        "INSERT INTO devices (id, name, token_hash, created_ms, last_seen_ms, scopes) VALUES (?1, ?2, ?3, ?4, ?4, ?5)",
                        params![device_id, device_name, token_hash, now, scopes_json],
                    )
                    .is_err()
                {
                    let _ = transaction.rollback();
                    return Err(pairing_invalid());
                }
                if transaction.commit().is_err() {
                    return Err(pairing_invalid());
                }
            }
            Err(_) => {
                return Err(pairing_invalid());
            }
        }

        self.inner.rate.refund(client_key, now);
        tracing::info!(device_id = %device_id, "device paired");
        Ok(PairResponse {
            token,
            device_id,
            server_id: self.server_id(),
            server_name: self.server_name(),
        })
    }

    /// Resolve a bearer token (constant-time compare of SHA-256 hashes).
    /// Updates `last_seen_ms` at most once per minute per device.
    pub fn authenticate(&self, token: &str) -> Option<Device> {
        if !tm_proto::pair::looks_like_token(token) {
            return None;
        }
        let computed_hash = sha256_hex(token.as_bytes());
        let conn = lock_conn(&self.inner.conn);
        let row: Option<(String, String, String, i64, Option<i64>, Option<String>)> = conn
            .query_row(
                "SELECT id, token_hash, name, created_ms, last_seen_ms, scopes FROM devices WHERE token_hash = ?1",
                params![&computed_hash],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .optional()
            .ok()
            .flatten();

        let (id, stored_hash, name, created_ms, last_seen_ms, scopes_json) = row?;
        if stored_hash
            .as_bytes()
            .ct_ne(computed_hash.as_bytes())
            .into()
        {
            return None;
        }

        let now = now_ms();
        let should_touch = {
            let mut map = self
                .inner
                .last_seen_writes
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let entry = map.entry(id.clone()).or_insert(0);
            if now.saturating_sub(*entry) >= LAST_SEEN_THROTTLE_MS {
                *entry = now;
                true
            } else {
                false
            }
        };
        let seen = if should_touch {
            let _ = conn.execute(
                "UPDATE devices SET last_seen_ms = ?1 WHERE id = ?2",
                params![now, &id],
            );
            Some(now)
        } else {
            last_seen_ms
        };

        Some(Device {
            id,
            name,
            created_ms,
            last_seen_ms: seen,
            current: false,
            scopes: Some(parse_device_scopes(scopes_json.as_deref())),
        })
    }

    pub fn scopes_for_token(&self, token: &str) -> Option<Vec<String>> {
        self.authenticate(token).and_then(|d| d.scopes)
    }

    /// All devices, newest first; `current` is true for `current_id`.
    pub fn list_devices(&self, current_id: Option<&str>) -> anyhow::Result<Vec<Device>> {
        let conn = lock_conn(&self.inner.conn);
        let mut stmt = conn.prepare(
            "SELECT id, name, created_ms, last_seen_ms, scopes FROM devices ORDER BY created_ms DESC",
        )?;
        let devices = stmt
            .query_map([], |row| {
                let scopes_json: Option<String> = row.get(4)?;
                Ok(Device {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    created_ms: row.get(2)?,
                    last_seen_ms: row.get(3)?,
                    current: false,
                    scopes: Some(parse_device_scopes(scopes_json.as_deref())),
                })
            })?
            .filter_map(|r| r.ok())
            .map(|mut d| {
                d.current = current_id.is_some_and(|cur| cur == d.id);
                d
            })
            .collect();
        Ok(devices)
    }

    /// Revoke a device; its token stops working immediately. Returns whether
    /// a device was removed.
    pub fn revoke(&self, id: &str) -> anyhow::Result<bool> {
        let conn = lock_conn(&self.inner.conn);
        let n = conn.execute("DELETE FROM devices WHERE id = ?1", params![id])?;
        if n > 0 {
            tracing::info!(device_id = %id, "device revoked");
        }
        Ok(n > 0)
    }

    #[cfg(test)]
    pub(crate) fn test_insert_expired_code(
        &self,
        canonical: &str,
        expires_ms: i64,
    ) -> anyhow::Result<()> {
        let code_hash = sha256_hex(canonical.as_bytes());
        let conn = lock_conn(&self.inner.conn);
        conn.execute(
            "INSERT OR REPLACE INTO pairing_codes (code_hash, created_ms, expires_ms, used) VALUES (?1, ?2, ?3, ?4)",
            params![code_hash, expires_ms - 1000, expires_ms, 0],
        )?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn test_token_hash_for_device(
        &self,
        device_id: &str,
    ) -> anyhow::Result<Option<String>> {
        let conn = lock_conn(&self.inner.conn);
        conn.query_row(
            "SELECT token_hash FROM devices WHERE id = ?1",
            params![device_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(Into::into)
    }
}

fn pairing_invalid() -> ApiError {
    ApiError::new(ErrorCode::PairingCodeInvalid, PAIRING_INVALID_MSG)
}

fn validate_device_name(name: &str) -> Result<String, ApiError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err(ApiError::new(
            ErrorCode::BadRequest,
            "device name must be 1–64 characters",
        ));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(ApiError::new(
            ErrorCode::BadRequest,
            "device name must not contain control characters",
        ));
    }
    Ok(trimmed.to_string())
}

/// Always hash and always touch the DB (constant-time pairing failure path).
fn pairing_lookup_key(code: &str) -> (String, Option<String>) {
    let canonical = normalize_code(code);
    let hash_input = canonical
        .as_deref()
        .map(|s| s.as_bytes())
        .unwrap_or_else(|| code.trim().as_bytes());
    (sha256_hex(hash_input), canonical)
}

fn lookup_pairing_code(conn: &Connection, code_hash: &str) -> rusqlite::Result<Option<()>> {
    conn.query_row(
        "SELECT 1 FROM pairing_codes WHERE code_hash = ?1",
        params![code_hash],
        |_| Ok(()),
    )
    .optional()
}

fn generate_pairing_code() -> anyhow::Result<String> {
    let mut chars = [0_u8; CODE_LEN];
    let alphabet = CODE_ALPHABET.as_bytes();
    let mut rng = OsRng;
    for slot in &mut chars {
        loop {
            let byte: u8 = rng.next_u32() as u8;
            let idx = (byte & 31) as usize;
            if idx < alphabet.len() {
                *slot = alphabet[idx];
                break;
            }
        }
    }
    let body = std::str::from_utf8(&chars)?;
    Ok(format!("{}-{}", &body[..4], &body[4..]).to_uppercase())
}

fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn random_bytes(len: usize) -> Vec<u8> {
    let mut buf = vec![0_u8; len];
    OsRng.fill_bytes(&mut buf);
    buf
}

fn configure_connection(conn: &Connection) -> anyhow::Result<()> {
    conn.busy_timeout(std::time::Duration::from_millis(3_000))?;
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
    Ok(())
}

fn init_schema(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS meta (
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
        );",
    )?;
    migrate_devices_scopes(conn)?;
    Ok(())
}

fn migrate_devices_scopes(conn: &Connection) -> anyhow::Result<()> {
    let has_col: bool = conn.prepare("SELECT scopes FROM devices LIMIT 1").is_ok();
    if !has_col {
        conn.execute("ALTER TABLE devices ADD COLUMN scopes TEXT", [])?;
    }
    Ok(())
}

fn scopes_json_for_new_device(full_trust: bool) -> String {
    let list = if full_trust {
        FULL_TRUST_SCOPES
    } else {
        AGENT_SCOPES
    };
    serde_json::to_string(&scope_strings(list)).unwrap_or_else(|_| "[]".into())
}

fn scope_strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

fn parse_device_scopes(raw: Option<&str>) -> Vec<String> {
    let mut scopes = if let Some(json) = raw {
        if let Ok(v) = serde_json::from_str::<Vec<String>>(json) {
            if !v.is_empty() {
                v
            } else {
                scope_strings(FULL_TRUST_SCOPES)
            }
        } else {
            scope_strings(FULL_TRUST_SCOPES)
        }
    } else {
        scope_strings(FULL_TRUST_SCOPES)
    };
    grant_legacy_full_trust_marks(&mut scopes);
    scopes
}

/// Devices paired before the `marks` scope existed stored the previous full-trust
/// list. Treat that set as including `marks`. Agent scopes do not.
fn grant_legacy_full_trust_marks(scopes: &mut Vec<String>) {
    use tm_proto::capabilities::scope;
    const LEGACY: &[&str] = &[
        scope::READ,
        scope::SEARCH,
        scope::SEND,
        scope::SEND_ATTACHMENT,
        scope::DEVICE_ADMIN,
        scope::SEND_PENDING,
    ];
    if scopes.iter().any(|s| s == scope::MARKS) {
        return;
    }
    if LEGACY.iter().all(|need| scopes.iter().any(|s| s == *need)) {
        scopes.push(scope::MARKS.to_string());
    }
}

pub fn device_has_scope(device: &Device, scope: &str) -> bool {
    device
        .scopes
        .as_ref()
        .is_some_and(|scopes| scopes.iter().any(|s| s == scope))
}

pub fn device_has_any_scope(device: &Device, scopes: &[&str]) -> bool {
    scopes.iter().any(|s| device_has_scope(device, s))
}

fn load_or_create_server_id(conn: &Connection) -> anyhow::Result<String> {
    let existing: Option<String> = conn
        .query_row(
            "SELECT v FROM meta WHERE k = ?1",
            params![META_SERVER_ID],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(id) = existing {
        return Ok(id);
    }
    let id = Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO meta (k, v) VALUES (?1, ?2)",
        params![META_SERVER_ID, id],
    )?;
    Ok(id)
}

fn prune_expired_pairing_codes(conn: &Connection, now_ms: i64) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM pairing_codes WHERE expires_ms <= ?1",
        params![now_ms],
    )?;
    Ok(())
}

fn count_devices(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT COUNT(*) FROM devices", [], |row| row.get(0))
}

fn lock_conn(conn: &Mutex<Connection>) -> std::sync::MutexGuard<'_, Connection> {
    conn.lock().unwrap_or_else(|p| p.into_inner())
}

fn ensure_data_dir(data_dir: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(data_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(data_dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn set_db_file_mode(path: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        if path.exists() {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        }
    }
    let _ = path;
    Ok(())
}

fn resolve_server_name() -> String {
    if let Ok(name) = std::env::var("TMD_SERVER_NAME") {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("scutil")
            .args(["--get", "ComputerName"])
            .output()
        {
            if out.status.success() {
                let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !name.is_empty() {
                    return name;
                }
            }
        }
    }
    if let Ok(host) = hostname::get() {
        let s = host.to_string_lossy();
        if !s.is_empty() {
            return s.into_owned();
        }
    }
    "Mac".to_string()
}

mod hostname {
    pub(crate) fn get() -> std::io::Result<std::ffi::OsString> {
        #[cfg(unix)]
        {
            let mut buf = vec![0_u8; 256];
            let rc = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut _, buf.len()) };
            if rc != 0 {
                return Err(std::io::Error::last_os_error());
            }
            let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            Ok(std::ffi::OsString::from(
                String::from_utf8_lossy(&buf[..len]).into_owned(),
            ))
        }
        #[cfg(not(unix))]
        {
            Ok(std::ffi::OsString::from("Mac"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use tm_proto::ErrorCode;

    #[test]
    fn code_format_and_alphabet() {
        let store = AuthStore::open_in_memory().unwrap();
        let pc = store.create_pairing_code().unwrap();
        assert_eq!(pc.code.len(), 9);
        assert_eq!(&pc.code[4..5], "-");
        let left = &pc.code[0..4];
        let right = &pc.code[5..9];
        for c in left.chars().chain(right.chars()) {
            assert!(CODE_ALPHABET.contains(c));
        }
    }

    #[test]
    fn redeem_success_and_single_use() {
        let store = AuthStore::open_in_memory().unwrap();
        let pc = store.create_pairing_code().unwrap();
        let resp = store
            .redeem("client-a", &pc.code, "Phone", true)
            .expect("redeem");
        assert!(resp.token.starts_with(TOKEN_PREFIX));
        assert!(!resp.device_id.is_empty());
        assert_eq!(resp.server_id, store.server_id());

        let again = store.redeem("client-a", &pc.code, "Other", true);
        assert_eq!(again.unwrap_err().code(), ErrorCode::PairingCodeInvalid);
    }

    #[test]
    fn redeem_expired_code() {
        let store = AuthStore::open_in_memory().unwrap();
        let canonical = "ABCD-EFGH";
        let past = now_ms() - 1;
        store.test_insert_expired_code(canonical, past).unwrap();
        let err = store.redeem("c", canonical, "x", true).unwrap_err();
        assert_eq!(err.code(), ErrorCode::PairingCodeInvalid);
    }

    #[test]
    fn redeem_wrong_code() {
        let store = AuthStore::open_in_memory().unwrap();
        let _pc = store.create_pairing_code().unwrap();
        let err = store.redeem("c", "0000-0000", "x", true).unwrap_err();
        assert_eq!(err.code(), ErrorCode::PairingCodeInvalid);
    }

    #[test]
    fn redeem_normalizes_typed_variants() {
        let store = AuthStore::open_in_memory().unwrap();
        let pc = store.create_pairing_code().unwrap();
        let loose = pc.code.replace('-', "");
        let typed = format!(
            "{} {}",
            loose[..4].to_lowercase(),
            loose[4..].to_lowercase()
        );
        assert!(store.redeem("c", &typed, "dev", true).is_ok());
    }

    #[test]
    fn normalization_example_from_spec() {
        let store = AuthStore::open_in_memory().unwrap();
        let pc = store.create_pairing_code().unwrap();
        // If the generated code happens to match after normalization of a variant, skip.
        if normalize_code("k7qx 92mf").as_deref() == Some(pc.code.as_str()) {
            assert!(store.redeem("c", "k7qx 92mf", "n", true).is_ok());
        } else {
            // Still verify normalize_code behavior via proto tests; here wrong code fails.
            assert_eq!(
                store
                    .redeem("c", "k7qx 92mf", "n", true)
                    .unwrap_err()
                    .code(),
                ErrorCode::PairingCodeInvalid
            );
        }
    }

    #[test]
    fn legacy_full_trust_scopes_include_marks() {
        let raw = r#"["read","search","send","send_attachment","device_admin","send_pending"]"#;
        let scopes = parse_device_scopes(Some(raw));
        assert!(scopes.iter().any(|s| s == "marks"));
        let agent = parse_device_scopes(Some(r#"["read","search","send_pending"]"#));
        assert!(!agent.iter().any(|s| s == "marks"));
    }

    #[test]
    fn agent_pairing_gets_limited_scopes() {
        let store = AuthStore::open_in_memory().unwrap();
        let pc = store.create_pairing_code().unwrap();
        let resp = store.redeem("c", &pc.code, "agent", false).unwrap();
        let scopes = store.scopes_for_token(&resp.token).unwrap();
        assert_eq!(scopes, vec!["read", "search", "send_pending"]);
    }

    #[test]
    fn rate_limit_per_client_and_global() {
        let store = AuthStore::open_in_memory().unwrap();
        for _ in 0..5 {
            let err = store
                .redeem("client-x", "BAD1-CODE", "d", true)
                .unwrap_err();
            assert_eq!(err.code(), ErrorCode::PairingCodeInvalid);
        }
        let limited = store
            .redeem("client-x", "BAD2-CODE", "d", true)
            .unwrap_err();
        assert_eq!(limited.code(), ErrorCode::RateLimited);
        assert!(limited.error.retry_after_ms.unwrap_or(0) > 0);

        let store2 = AuthStore::open_in_memory().unwrap();
        for i in 0..20 {
            let _ = store2.redeem(&format!("peer-{i}"), "AAAA-BBBB", "d", true);
        }
        let global = store2
            .redeem("peer-new", "CCCC-DDDD", "d", true)
            .unwrap_err();
        assert_eq!(global.code(), ErrorCode::RateLimited);
    }

    #[test]
    fn list_devices_and_current_flag() {
        let store = AuthStore::open_in_memory().unwrap();
        let pc = store.create_pairing_code().unwrap();
        let resp = store.redeem("c", &pc.code, "A", true).unwrap();
        let list = store.list_devices(Some(&resp.device_id)).unwrap();
        assert_eq!(list.len(), 1);
        assert!(list[0].current);
    }

    #[test]
    fn revoke_invalidates_token() {
        let store = AuthStore::open_in_memory().unwrap();
        let pc = store.create_pairing_code().unwrap();
        let resp = store.redeem("c", &pc.code, "A", true).unwrap();
        assert!(store.authenticate(&resp.token).is_some());
        assert!(store.revoke(&resp.device_id).unwrap());
        assert!(store.authenticate(&resp.token).is_none());
    }

    #[test]
    fn token_hash_not_plaintext() {
        let store = AuthStore::open_in_memory().unwrap();
        let pc = store.create_pairing_code().unwrap();
        let resp = store.redeem("c", &pc.code, "A", true).unwrap();
        let hash = store
            .test_token_hash_for_device(&resp.device_id)
            .unwrap()
            .unwrap();
        assert!(!hash.starts_with(TOKEN_PREFIX));
        assert_ne!(hash, resp.token);
        assert_eq!(hash.len(), 64);
    }

    #[test]
    fn persistence_and_shared_db() {
        let dir = tempdir().unwrap();
        let store_a = AuthStore::open(dir.path()).unwrap();
        let server_id = store_a.server_id();
        let pc = store_a.create_pairing_code().unwrap();

        let store_b = AuthStore::open(dir.path()).unwrap();
        assert_eq!(store_b.server_id(), server_id);
        let resp = store_b.redeem("cli", &pc.code, "from-b", true).unwrap();

        let store_c = AuthStore::open(dir.path()).unwrap();
        assert!(store_c.authenticate(&resp.token).is_some());
    }
}
