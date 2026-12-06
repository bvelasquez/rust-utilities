//! System clipboard helpers (copy / paste).

use arboard::Clipboard;

pub fn copy_text(text: &str) -> Result<(), String> {
    let mut cb = Clipboard::new().map_err(|e| format!("clipboard unavailable: {e}"))?;
    cb.set_text(text.to_string())
        .map_err(|e| format!("copy failed: {e}"))
}

pub fn paste_text() -> Result<String, String> {
    let mut cb = Clipboard::new().map_err(|e| format!("clipboard unavailable: {e}"))?;
    cb.get_text().map_err(|e| format!("paste failed: {e}"))
}

/// Normalize a pasted/typed file path: trim, strip wrapping quotes, expand `~/`.
pub fn normalize_path_input(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if (s.starts_with('"') && s.ends_with('"') && s.len() >= 2)
        || (s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2)
    {
        s = s[1..s.len() - 1].trim().to_string();
    }
    if let Some(rest) = s.strip_prefix("file://") {
        s = rest.to_string();
    }
    if s == "~" {
        if let Some(home) = dirs::home_dir() {
            return home.to_string_lossy().into_owned();
        }
    }
    if let Some(rest) = s.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest).to_string_lossy().into_owned();
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_quotes_and_file_scheme() {
        assert_eq!(normalize_path_input("  '/tmp/a b.png' "), "/tmp/a b.png");
        assert_eq!(
            normalize_path_input("file:///tmp/x.jpg"),
            "/tmp/x.jpg"
        );
    }
}
