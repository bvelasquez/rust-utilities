//! AddressBook lookup: normalized handle (E.164-ish phone or lowercase email) → display name.
//! Reads `AddressBook-v22.abcddb` at the top level and in `Sources/*/` strictly read-only.

use anyhow::Result;
use rusqlite::{Connection, OpenFlags};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Normalize a phone number: keep leading '+' and digits. Default region US:
/// 10 digits → +1…, 11 digits starting with 1 → +…; otherwise "+" + digits.
/// Returns `None` if there are fewer than 7 digits (extensions, short codes).
pub fn normalize_phone(raw: &str) -> Option<String> {
    let plus = raw.trim_start().starts_with('+');
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    if digits.len() < 7 {
        return None;
    }
    Some(match (plus, digits.len(), digits.starts_with('1')) {
        (true, _, _) => format!("+{digits}"),
        (false, 10, _) => format!("+1{digits}"),
        (false, 11, true) => format!("+{digits}"),
        _ => format!("+{digits}"),
    })
}

/// Normalize any chat.db `handle.id` (phone or email) to the lookup key.
pub fn normalize_handle(id: &str) -> Option<String> {
    if id.contains('@') {
        Some(id.trim().to_lowercase())
    } else {
        normalize_phone(id)
    }
}

/// All AddressBook DB files (top-level + every source).
pub fn addressbook_dbs() -> Vec<PathBuf> {
    let base = Path::new(&std::env::var("HOME").unwrap_or_default()).join("Library/Application Support/AddressBook");
    let mut v = vec![base.join("AddressBook-v22.abcddb")];
    if let Ok(rd) = std::fs::read_dir(base.join("Sources")) {
        for e in rd.flatten() {
            let p = e.path().join("AddressBook-v22.abcddb");
            if p.exists() {
                v.push(p);
            }
        }
    }
    v.into_iter().filter(|p| p.exists()).collect()
}

fn display_name(first: Option<String>, last: Option<String>, org: Option<String>, nick: Option<String>) -> Option<String> {
    let full = [first, last].into_iter().flatten().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
    [Some(full), nick, org].into_iter().flatten().find(|s| !s.trim().is_empty())
}

const PHONES: &str = "SELECT p.ZFULLNUMBER, r.ZFIRSTNAME, r.ZLASTNAME, r.ZORGANIZATION, r.ZNICKNAME
 FROM ZABCDPHONENUMBER p JOIN ZABCDRECORD r ON r.Z_PK = p.ZOWNER WHERE p.ZFULLNUMBER IS NOT NULL";
const EMAILS: &str = "SELECT e.ZADDRESS, r.ZFIRSTNAME, r.ZLASTNAME, r.ZORGANIZATION, r.ZNICKNAME
 FROM ZABCDEMAILADDRESS e JOIN ZABCDRECORD r ON r.Z_PK = e.ZOWNER WHERE e.ZADDRESS IS NOT NULL";

/// Build the map. First source wins on conflicts. Returns (map, dbs_read).
pub fn load_contacts() -> Result<(HashMap<String, String>, usize)> {
    let mut map = HashMap::new();
    let mut read = 0;
    for path in addressbook_dbs() {
        let Ok(conn) = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        else {
            continue;
        };
        conn.execute_batch("PRAGMA query_only=1; PRAGMA busy_timeout=1000;")?;
        for (sql, is_email) in [(PHONES, false), (EMAILS, true)] {
            let Ok(mut st) = conn.prepare(sql) else { continue };
            let rows = st.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?;
            for row in rows.flatten() {
                let (key, f, l, o, n) = row;
                let k = if is_email { Some(key.trim().to_lowercase()) } else { normalize_phone(&key) };
                if let (Some(k), Some(name)) = (k, display_name(f, l, o, n)) {
                    map.entry(k).or_insert(name);
                }
            }
        }
        read += 1;
    }
    Ok((map, read))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn phones() {
        assert_eq!(normalize_phone("(555) 123-4567").as_deref(), Some("+15551234567"));
        assert_eq!(normalize_phone("1 555 123 4567").as_deref(), Some("+15551234567"));
        assert_eq!(normalize_phone("+44 20 7946 0958").as_deref(), Some("+442079460958"));
        assert_eq!(normalize_phone("12345"), None);
        assert_eq!(normalize_handle("Foo@Bar.COM").as_deref(), Some("foo@bar.com"));
    }
}
