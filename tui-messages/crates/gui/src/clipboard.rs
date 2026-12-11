//! System clipboard via arboard. OTP-looking messages copy the code.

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

/// Prefer a 4–8 digit code when the body looks like a one-time passcode.
pub fn message_for_clipboard(text: &str) -> (String, bool) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return (String::new(), false);
    }
    if tm_shell::state::noise::text_looks_like_otp(trimmed) {
        if let Some(code) = extract_code(trimmed) {
            return (code, true);
        }
    }
    (trimmed.to_string(), false)
}

fn extract_code(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let mut runs: Vec<String> = Vec::new();
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            let len = i - start;
            if (4..=8).contains(&len) {
                let s: String = chars[start..i].iter().collect();
                if len == 4 {
                    if let Ok(year) = s.parse::<u32>() {
                        if (1990..=2035).contains(&year) {
                            continue;
                        }
                    }
                }
                runs.push(s);
            }
        } else {
            i += 1;
        }
    }
    for prefer in [6usize, 5, 7, 8, 4] {
        if let Some(code) = runs.iter().find(|c| c.len() == prefer) {
            return Some(code.clone());
        }
    }
    runs.into_iter().next()
}
