//! System + terminal clipboard helpers (copy / paste).
//!
//! Over SSH / headless Linux, `arboard` often has no display. We also emit
//! OSC 52 so the *local* terminal (kitty, iTerm, etc.) receives the copy.

use std::io::{self, Write};
use std::process::{Command, Stdio};

use arboard::Clipboard;
use base64::Engine;

pub fn copy_text(text: &str) -> Result<(), String> {
    let mut errors = Vec::new();

    // 1) OSC 52 — works over SSH into the user's terminal emulator.
    if let Err(e) = copy_osc52(text) {
        errors.push(e);
    } else {
        // Prefer success via terminal even if system clipboard also works.
        let _ = copy_arboard(text);
        let _ = copy_wl_copy(text);
        return Ok(());
    }

    // 2) System clipboard (local GUI session).
    if copy_arboard(text).is_ok() {
        return Ok(());
    }
    if let Err(e) = copy_arboard(text) {
        errors.push(e);
    }

    // 3) wl-copy when a Wayland session is available to this process.
    if copy_wl_copy(text).is_ok() {
        return Ok(());
    }

    Err(if errors.is_empty() {
        "clipboard unavailable".into()
    } else {
        errors.join("; ")
    })
}

pub fn paste_text() -> Result<String, String> {
    if let Ok(t) = paste_arboard() {
        if !t.is_empty() {
            return Ok(t);
        }
    }
    if let Ok(t) = paste_wl_paste() {
        if !t.is_empty() {
            return Ok(t);
        }
    }
    Err(
        "clipboard empty or unavailable — use terminal paste (Ctrl-Shift-V / Cmd-V)".into(),
    )
}

fn copy_arboard(text: &str) -> Result<(), String> {
    let mut cb = Clipboard::new().map_err(|e| format!("clipboard unavailable: {e}"))?;
    cb.set_text(text.to_string())
        .map_err(|e| format!("copy failed: {e}"))
}

fn paste_arboard() -> Result<String, String> {
    let mut cb = Clipboard::new().map_err(|e| format!("clipboard unavailable: {e}"))?;
    cb.get_text().map_err(|e| format!("paste failed: {e}"))
}

fn copy_osc52(text: &str) -> Result<(), String> {
    // Cap payload — some terminals drop huge OSC 52 sequences.
    const MAX: usize = 100_000;
    let slice = if text.len() > MAX {
        let mut end = MAX;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        &text[..end]
    } else {
        text
    };
    let b64 = base64::engine::general_purpose::STANDARD.encode(slice.as_bytes());
    // BEL and ST terminators for broader terminal support.
    let seq = format!("\x1b]52;c;{b64}\x07\x1b]52;c;{b64}\x1b\\");
    let mut out = io::stdout();
    out.write_all(seq.as_bytes())
        .and_then(|_| out.flush())
        .map_err(|e| format!("terminal clipboard (OSC 52) failed: {e}"))
}

fn copy_wl_copy(text: &str) -> Result<(), String> {
    let mut child = Command::new("wl-copy")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("wl-copy: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(text.as_bytes())
            .map_err(|e| format!("wl-copy write: {e}"))?;
    }
    let status = child.wait().map_err(|e| format!("wl-copy wait: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("wl-copy failed".into())
    }
}

fn paste_wl_paste() -> Result<String, String> {
    let out = Command::new("wl-paste")
        .arg("-n")
        .output()
        .map_err(|e| format!("wl-paste: {e}"))?;
    if !out.status.success() {
        return Err("wl-paste failed".into());
    }
    String::from_utf8(out.stdout).map_err(|e| format!("wl-paste utf8: {e}"))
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

/// Prefer a verification / OTP code when present; otherwise the full text.
pub fn yank_message_text(text: &str) -> (String, bool) {
    if let Some(code) = extract_otp_code(text) {
        return (code, true);
    }
    (text.trim().to_string(), false)
}

/// Pull a likely one-time code out of an SMS / iMessage body.
pub fn extract_otp_code(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_lowercase();
    let otpish = crate::state::noise::text_looks_like_otp(trimmed);

    // Collect digit runs of length 4–8 (common OTP sizes).
    let mut runs: Vec<(usize, String)> = Vec::new();
    let chars: Vec<char> = trimmed.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            let len = i - start;
            if (4..=8).contains(&len) {
                let s: String = chars[start..i].iter().collect();
                // Skip obvious years.
                if len == 4 {
                    if let Ok(y) = s.parse::<u32>() {
                        if (1990..=2035).contains(&y) {
                            continue;
                        }
                    }
                }
                runs.push((start, s));
            }
        } else {
            i += 1;
        }
    }
    if runs.is_empty() {
        return None;
    }

    // Prefer a run that sits near an OTP keyword.
    let keyword_at = OTP_NEAR
        .iter()
        .filter_map(|k| lower.find(k))
        .min()
        .unwrap_or(usize::MAX);

    if keyword_at != usize::MAX {
        let mut best: Option<&(usize, String)> = None;
        let mut best_dist = usize::MAX;
        for run in &runs {
            let dist = run.0.abs_diff(keyword_at);
            if dist < best_dist {
                best_dist = dist;
                best = Some(run);
            }
        }
        if let Some((_, code)) = best {
            // Only trust keyword proximity for short distances, or any if otpish.
            if best_dist < 48 || otpish {
                return Some(code.clone());
            }
        }
    }

    if otpish {
        // Prefer 6-digit (most common), then 5/7/8/4.
        for prefer in [6usize, 5, 7, 8, 4] {
            if let Some((_, code)) = runs.iter().find(|(_, c)| c.len() == prefer) {
                return Some(code.clone());
            }
        }
        return Some(runs[0].1.clone());
    }

    // Short messages that are *only* a code.
    if runs.len() == 1 && trimmed.len() <= 16 {
        let only = &runs[0].1;
        if trimmed
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-' && *c != ':')
            .all(|c| c.is_ascii_digit())
        {
            return Some(only.clone());
        }
    }

    None
}

const OTP_NEAR: &[&str] = &[
    "verification code",
    "auth code",
    "authentication code",
    "security code",
    "login code",
    "passcode",
    "one-time",
    "one time",
    "otp",
    "2fa",
    "code is",
    "code:",
    "use code",
    "your code",
    "g-", // Google sometimes "G-123456"
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_quotes_and_file_scheme() {
        assert_eq!(normalize_path_input("  '/tmp/a b.png' "), "/tmp/a b.png");
        assert_eq!(normalize_path_input("file:///tmp/x.jpg"), "/tmp/x.jpg");
    }

    #[test]
    fn extracts_verification_code() {
        let (t, is_code) = yank_message_text(
            "Your verification code is 482913. It expires in 10 minutes.",
        );
        assert!(is_code);
        assert_eq!(t, "482913");
    }

    #[test]
    fn extracts_g_code() {
        assert_eq!(
            extract_otp_code("G-948201 is your Google verification code."),
            Some("948201".into())
        );
    }

    #[test]
    fn plain_chat_not_forced_to_code() {
        let (t, is_code) = yank_message_text("Want to meet at 1234 Main St at 5?");
        assert!(!is_code);
        assert!(t.contains("Main St"));
    }
}
