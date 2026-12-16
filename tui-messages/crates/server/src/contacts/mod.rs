//! AddressBook lookup: normalized handle → display name.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OpenFlags};

/// Normalize a phone number: keep leading '+' and digits. US 10-digit → +1…
pub fn normalize_phone(raw: &str) -> Option<String> {
    tm_proto::normalize_phone(raw)
}

/// Normalize any chat.db `handle.id` (phone or email) to the lookup key.
pub fn normalize_handle(id: &str) -> Option<String> {
    tm_proto::normalize_handle(id)
}

/// Paths the health probe should try (highest AddressBook-vN in the root and Sources).
pub fn addressbook_probe_paths(base: &std::path::Path) -> Vec<PathBuf> {
    let mut v = addressbook_files(base);
    if let Ok(rd) = std::fs::read_dir(base.join("Sources")) {
        for e in rd.flatten() {
            v.extend(addressbook_files(&e.path()));
        }
    }
    v
}

fn addressbook_dbs() -> Vec<PathBuf> {
    let base = dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Library/Application Support/AddressBook");
    addressbook_probe_paths(&base)
}

/// Prefer the highest `AddressBook-vN.abcddb` in `dir`. Falls back to v22.
fn addressbook_files(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut found: Vec<(u32, PathBuf)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if let Some(n) = name
                .strip_prefix("AddressBook-v")
                .and_then(|s| s.strip_suffix(".abcddb"))
                .and_then(|s| s.parse::<u32>().ok())
            {
                found.push((n, e.path()));
            }
        }
    }
    if found.is_empty() {
        let fallback = dir.join("AddressBook-v22.abcddb");
        if fallback.exists() {
            return vec![fallback];
        }
        return Vec::new();
    }
    found.sort_by_key(|a| std::cmp::Reverse(a.0));
    let top = found[0].0;
    found
        .into_iter()
        .filter(|(n, p)| *n == top && p.exists())
        .map(|(_, p)| p)
        .collect()
}

fn nonempty(s: &Option<String>) -> bool {
    s.as_ref().is_some_and(|v| !v.trim().is_empty())
}

/// Rank a contact card so duplicate handles keep the best label.
/// Full first+last beats a lone first name like "Macros" / "Spawnpoint".
fn name_quality(
    first: &Option<String>,
    last: &Option<String>,
    org: &Option<String>,
    nick: &Option<String>,
) -> i32 {
    let has_f = nonempty(first);
    let has_l = nonempty(last);
    let has_o = nonempty(org);
    let has_n = nonempty(nick);
    let mut score = 0;
    if has_f {
        score += 3;
    }
    if has_l {
        score += 3;
    }
    if has_f && has_l {
        score += 4; // strongly prefer "Marcus Velasquez" over "Macros"
    }
    if has_n && !has_f && !has_l {
        score += 1;
    }
    if has_o && !has_f && !has_l {
        score += 0;
    }
    score
}

fn display_name(
    first: Option<String>,
    last: Option<String>,
    org: Option<String>,
    nick: Option<String>,
) -> Option<String> {
    let full = [first.as_ref(), last.as_ref()]
        .into_iter()
        .flatten()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if !full.is_empty() {
        return Some(full);
    }
    if let Some(o) = org.filter(|s| !s.trim().is_empty()) {
        return Some(o.trim().to_string());
    }
    nick.filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().to_string())
}

fn prefer_name(
    map: &mut HashMap<String, (i32, String)>,
    key: String,
    first: &Option<String>,
    last: &Option<String>,
    org: &Option<String>,
    nick: &Option<String>,
) {
    let Some(name) = display_name(first.clone(), last.clone(), org.clone(), nick.clone()) else {
        return;
    };
    let score = name_quality(first, last, org, nick);
    match map.entry(key) {
        std::collections::hash_map::Entry::Vacant(e) => {
            e.insert((score, name));
        }
        std::collections::hash_map::Entry::Occupied(mut e) => {
            let (old_score, old_name) = e.get();
            let better = score > *old_score || (score == *old_score && name.len() > old_name.len());
            if better {
                e.insert((score, name));
            }
        }
    }
}

const PHONES: &str = "SELECT p.ZFULLNUMBER, r.ZFIRSTNAME, r.ZLASTNAME, r.ZORGANIZATION, r.ZNICKNAME
 FROM ZABCDPHONENUMBER p JOIN ZABCDRECORD r ON r.Z_PK = p.ZOWNER WHERE p.ZFULLNUMBER IS NOT NULL";
const EMAILS: &str = "SELECT e.ZADDRESS, r.ZFIRSTNAME, r.ZLASTNAME, r.ZORGANIZATION, r.ZNICKNAME
 FROM ZABCDEMAILADDRESS e JOIN ZABCDRECORD r ON r.Z_PK = e.ZOWNER WHERE e.ZADDRESS IS NOT NULL";

fn load_map_from_disk() -> HashMap<String, String> {
    let mut ranked: HashMap<String, (i32, String)> = HashMap::new();
    for path in addressbook_dbs() {
        let Ok(conn) = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        ) else {
            continue;
        };
        if conn
            .execute_batch("PRAGMA query_only=1; PRAGMA busy_timeout=1000;")
            .is_err()
        {
            continue;
        }
        for (sql, is_email) in [(PHONES, false), (EMAILS, true)] {
            let Ok(mut st) = conn.prepare(sql) else {
                continue;
            };
            let Ok(rows) = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                ))
            }) else {
                continue;
            };
            for row in rows.flatten() {
                let (key, f, l, o, n) = row;
                let k = if is_email {
                    Some(key.trim().to_lowercase())
                } else {
                    normalize_phone(&key)
                };
                if let Some(k) = k {
                    prefer_name(&mut ranked, k, &f, &l, &o, &n);
                }
            }
        }
    }
    ranked
        .into_iter()
        .map(|(k, (_score, name))| (k, name))
        .collect()
}

/// Thread-safe contacts map; never panics on load failure.
#[derive(Clone)]
pub struct ContactsMap {
    inner: Arc<Mutex<Inner>>,
}

struct Inner {
    map: HashMap<String, String>,
    loaded_at: Instant,
}

impl ContactsMap {
    pub fn load() -> Self {
        let map = load_map_from_disk();
        Self {
            inner: Arc::new(Mutex::new(Inner {
                map,
                loaded_at: Instant::now(),
            })),
        }
    }

    pub fn empty() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                map: HashMap::new(),
                loaded_at: Instant::now(),
            })),
        }
    }

    /// For tests: inject a map without touching AddressBook.
    pub fn from_map(map: HashMap<String, String>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                map,
                loaded_at: Instant::now(),
            })),
        }
    }

    pub fn reload_if_stale(&self, ttl: Duration) -> bool {
        let mut g = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if g.loaded_at.elapsed() < ttl {
            return false;
        }
        let fresh = load_map_from_disk();
        g.loaded_at = Instant::now();
        if fresh == g.map {
            return false;
        }
        g.map = fresh;
        true
    }

    pub fn name_for(&self, handle: &str) -> Option<String> {
        let key = normalize_handle(handle)?;
        let g = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        g.map.get(&key).cloned()
    }

    pub fn len(&self) -> usize {
        let g = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        g.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for ContactsMap {
    fn default() -> Self {
        Self::load()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phones_and_emails_normalize() {
        assert_eq!(
            normalize_phone("(555) 123-4567").as_deref(),
            Some("+15551234567")
        );
        assert_eq!(
            normalize_phone("1 555 123 4567").as_deref(),
            Some("+15551234567")
        );
        assert_eq!(
            normalize_phone("+44 20 7946 0958").as_deref(),
            Some("+442079460958")
        );
        assert_eq!(normalize_phone("12345"), None);
        assert_eq!(
            normalize_handle("Foo@Bar.COM").as_deref(),
            Some("foo@bar.com")
        );
    }

    #[test]
    fn load_never_panics() {
        let _ = ContactsMap::load();
    }

    #[test]
    fn from_map_lookup() {
        let mut m = HashMap::new();
        m.insert("+15551234567".into(), "Alex".into());
        let c = ContactsMap::from_map(m);
        assert_eq!(c.name_for("+15551234567").as_deref(), Some("Alex"));
    }

    #[test]
    fn prefer_full_name_over_stub() {
        let mut ranked = HashMap::new();
        // Stub card first (real AddressBook duplicate: "Macros" / "Spawnpoint").
        prefer_name(
            &mut ranked,
            "+15598245675".into(),
            &Some("Macros".into()),
            &None,
            &None,
            &None,
        );
        prefer_name(
            &mut ranked,
            "+15598245675".into(),
            &Some("Marcus".into()),
            &Some("Velasquez".into()),
            &None,
            &None,
        );
        prefer_name(
            &mut ranked,
            "+15597797854".into(),
            &Some("Spawnpoint".into()),
            &None,
            &None,
            &None,
        );
        prefer_name(
            &mut ranked,
            "+15597797854".into(),
            &Some("Nora".into()),
            &Some("Velasquez".into()),
            &None,
            &None,
        );
        assert_eq!(
            ranked.get("+15598245675").map(|(_, n)| n.as_str()),
            Some("Marcus Velasquez")
        );
        assert_eq!(
            ranked.get("+15597797854").map(|(_, n)| n.as_str()),
            Some("Nora Velasquez")
        );
    }

    #[test]
    fn reload_returns_false_when_map_unchanged() {
        let c = ContactsMap::empty();
        if c.reload_if_stale(Duration::from_secs(0)) {
            let head = c.len();
            assert!(!c.reload_if_stale(Duration::from_secs(0)));
            assert_eq!(c.len(), head);
        }
    }
}
