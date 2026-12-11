//! System clipboard via `wl-paste` / `xclip` first, then arboard.
//! OTP-looking messages copy the code; Flameshot-style image paste attaches.
//!
//! On GNOME/Mutter, arboard's wayland-data-control path is unsupported and would
//! fall back to X11 (missing Wayland screenshots). Prefer CLI tools that talk to
//! the normal compositor clipboard.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use arboard::Clipboard;
use image::{ImageBuffer, Rgba};

pub enum PastePayload {
    Text(String),
    /// PNG written under the system temp dir (caller uploads, then may delete).
    Image(PathBuf),
}

pub fn copy_text(text: &str) -> Result<(), String> {
    if copy_wl(text).is_ok() {
        return Ok(());
    }
    let mut cb = Clipboard::new().map_err(|e| format!("clipboard unavailable: {e}"))?;
    cb.set_text(text.to_string())
        .map_err(|e| format!("copy failed: {e}"))
}

pub fn paste_text() -> Result<String, String> {
    if let Ok(text) = paste_wl_text() {
        if !text.trim().is_empty() {
            return Ok(text);
        }
    }
    if let Ok(mut cb) = Clipboard::new() {
        if let Ok(text) = cb.get_text() {
            if !text.trim().is_empty() {
                return Ok(text);
            }
        }
    }
    Err("paste failed: clipboard empty".into())
}

/// Prefer a clipboard image (screenshot) so Ctrl+V can attach; else text.
pub fn paste_payload() -> Result<PastePayload, String> {
    let mut image_errs = Vec::new();
    match paste_image_to_temp() {
        Ok(path) => return Ok(PastePayload::Image(path)),
        Err(err) => image_errs.push(err),
    }
    match paste_text() {
        Ok(text) if !text.trim().is_empty() => Ok(PastePayload::Text(text)),
        Ok(_) | Err(_) => {
            let types = clipboard_mime_types();
            let detail = if types.is_empty() {
                image_errs.join("; ")
            } else {
                format!(
                    "{}; clipboard types: {}",
                    image_errs.join("; "),
                    types.join(", ")
                )
            };
            Err(if detail.is_empty() {
                "Clipboard empty (no text or image)".into()
            } else {
                format!("Nothing to paste ({detail})")
            })
        }
    }
}

fn clipboard_mime_types() -> Vec<String> {
    let out = Command::new("wl-paste")
        .arg("--list-types")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output();
    let Ok(out) = out else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn paste_image_to_temp() -> Result<PathBuf, String> {
    // Wayland compositor clipboard first (works on GNOME without data-control).
    let w = paste_image_wl();
    if w.is_ok() {
        return w;
    }
    let x = paste_image_xclip();
    if x.is_ok() {
        return x;
    }
    let a = paste_image_arboard();
    if a.is_ok() {
        return a;
    }
    Err(format!(
        "image: {}; {}; {}",
        w.err().unwrap_or_default(),
        x.err().unwrap_or_default(),
        a.err().unwrap_or_default()
    ))
}

fn paste_image_arboard() -> Result<PathBuf, String> {
    let mut cb = Clipboard::new().map_err(|e| e.to_string())?;
    let img = cb.get_image().map_err(|e| e.to_string())?;
    let w = img.width as u32;
    let h = img.height as u32;
    let bytes = img.bytes.into_owned();
    let rgba = ImageBuffer::<Rgba<u8>, _>::from_raw(w, h, bytes)
        .ok_or_else(|| "clipboard image had unexpected size".to_string())?;
    write_png_temp(&rgba)
}

fn paste_image_wl() -> Result<PathBuf, String> {
    // Try common screenshot MIME types Flameshot / grim / etc. offer.
    for mime in ["image/png", "image/jpeg", "image/bmp", "image/tiff"] {
        let out = Command::new("wl-paste")
            .args(["-t", mime])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .map_err(|e| format!("wl-paste: {e}"))?;
        if out.status.success() && !out.stdout.is_empty() {
            let ext = match mime {
                "image/jpeg" => "jpg",
                "image/bmp" => "bmp",
                "image/tiff" => "tiff",
                _ => "png",
            };
            return write_bytes_temp(&out.stdout, ext);
        }
    }
    Err("wl-paste: no image/*".into())
}

fn paste_image_xclip() -> Result<PathBuf, String> {
    let out = Command::new("xclip")
        .args(["-selection", "clipboard", "-t", "image/png", "-o"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("xclip: {e}"))?;
    if !out.status.success() || out.stdout.is_empty() {
        return Err("xclip: no image/png".into());
    }
    write_bytes_temp(&out.stdout, "png")
}

fn paste_wl_text() -> Result<String, String> {
    let out = Command::new("wl-paste")
        .arg("-n")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("wl-paste: {e}"))?;
    if !out.status.success() {
        return Err("wl-paste text failed".into());
    }
    String::from_utf8(out.stdout).map_err(|e| format!("wl-paste utf8: {e}"))
}

fn copy_wl(text: &str) -> Result<(), String> {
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

fn write_png_temp(rgba: &ImageBuffer<Rgba<u8>, Vec<u8>>) -> Result<PathBuf, String> {
    let path = temp_paste_path("png");
    rgba.save(&path)
        .map_err(|e| format!("write clipboard png: {e}"))?;
    Ok(path)
}

fn write_bytes_temp(bytes: &[u8], ext: &str) -> Result<PathBuf, String> {
    let path = temp_paste_path(ext);
    let mut f = std::fs::File::create(&path).map_err(|e| format!("temp file: {e}"))?;
    f.write_all(bytes)
        .map_err(|e| format!("temp write: {e}"))?;
    Ok(path)
}

fn temp_paste_path(ext: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    // Stable basename with extension — Messages/AppleScript needs a real type.
    std::env::temp_dir().join(format!("screenshot-{nanos}.{ext}"))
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
