//! Change the *terminal emulator* font size (not layout zoom).
//!
//! Primary target: kitty via `kitten @ set-font-size` over the listen socket
//! (`allow_remote_control socket-only`). Falls back to iTerm2 OSC when present.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

const MIN_PT: f32 = 8.0;
const MAX_PT: f32 = 48.0;
const STEP_PT: f32 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontBackend {
    Kitty,
    ITerm2,
    Unsupported,
}

#[derive(Debug, Clone)]
pub struct FontChange {
    #[allow(dead_code)]
    pub backend: FontBackend,
    pub points: f32,
}

pub fn detect_backend() -> FontBackend {
    if std::env::var_os("KITTY_WINDOW_ID").is_some()
        || std::env::var("TERM").unwrap_or_default().contains("kitty")
        || kitty_socket().is_some()
    {
        return FontBackend::Kitty;
    }
    if std::env::var("TERM_PROGRAM").unwrap_or_default() == "iTerm.app" {
        return FontBackend::ITerm2;
    }
    FontBackend::Unsupported
}

/// Baseline pts when config has no saved `font_size` yet.
pub fn baseline_points() -> f32 {
    read_kitty_conf_font_size()
        .unwrap_or(12.0)
        .clamp(MIN_PT, MAX_PT)
}

pub fn clamp_points(pt: f32) -> f32 {
    let rounded = (pt * 10.0).round() / 10.0;
    rounded.clamp(MIN_PT, MAX_PT)
}

pub fn bump_points(current: Option<f32>, delta_steps: i32) -> f32 {
    let base = current.unwrap_or_else(baseline_points);
    clamp_points(base + STEP_PT * delta_steps as f32)
}

/// Apply an absolute font size in points.
pub fn set_points(pt: f32) -> Result<FontChange, String> {
    let points = clamp_points(pt);
    match detect_backend() {
        FontBackend::Kitty => {
            kitty_set_font_size(&format!("{points}"))?;
            Ok(FontChange {
                backend: FontBackend::Kitty,
                points,
            })
        }
        FontBackend::ITerm2 => {
            iterm_set_font_size(points)?;
            Ok(FontChange {
                backend: FontBackend::ITerm2,
                points,
            })
        }
        FontBackend::Unsupported => Err(
            "Font size needs kitty (remote control) or iTerm2 — layout zoom was removed from +/-"
                .into(),
        ),
    }
}

fn kitty_set_font_size(arg: &str) -> Result<(), String> {
    let kitten = find_kitten().ok_or_else(|| {
        String::from("kitty detected but `kitten` not on PATH — install kitty or add it to PATH")
    })?;
    let mut cmd = Command::new(&kitten);
    cmd.arg("@");
    if let Some(sock) = kitty_socket() {
        cmd.arg("--to").arg(format!("unix:{}", sock.display()));
    }
    cmd.arg("set-font-size");
    // `kitten @ set-font-size -- -1` — leading `--` so negatives aren't flags.
    if arg.starts_with('-') {
        cmd.arg("--");
    }
    cmd.arg(arg);
    let out = cmd
        .output()
        .map_err(|e| format!("failed to run kitten @ set-font-size: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let hint = if stderr.contains("Remote control is disabled")
            || stderr.contains("allow_remote_control")
        {
            " (enable allow_remote_control / listen_on in kitty.conf)"
        } else {
            ""
        };
        return Err(format!(
            "kitten @ set-font-size failed: {}{hint}",
            if stderr.is_empty() {
                out.status.to_string()
            } else {
                stderr
            }
        ));
    }
    Ok(())
}

fn iterm_set_font_size(pt: f32) -> Result<(), String> {
    // iTerm2 proprietary OSC — property name varies by version; FontSize is common.
    let seq = format!("\x1b]1337;SetProfileProperty=FontSize={pt}\x07");
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(seq.as_bytes())
        .and_then(|_| stdout.flush())
        .map_err(|e| format!("iTerm2 font OSC write failed: {e}"))
}

fn find_kitten() -> Option<PathBuf> {
    if let Ok(p) = which("kitten") {
        return Some(p);
    }
    let mut cands = vec![
        PathBuf::from("/opt/homebrew/bin/kitten"),
        PathBuf::from("/usr/local/bin/kitten"),
    ];
    if let Some(home) = dirs::home_dir() {
        cands.insert(0, home.join(".local/bin/kitten"));
    }
    cands.into_iter().find(|p| p.is_file())
}

fn which(bin: &str) -> Result<PathBuf, ()> {
    let out = Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {bin}"))
        .output()
        .map_err(|_| ())?;
    if !out.status.success() {
        return Err(());
    }
    let s = String::from_utf8(out.stdout).map_err(|_| ())?;
    let s = s.trim();
    if s.is_empty() {
        Err(())
    } else {
        Ok(PathBuf::from(s))
    }
}

/// Resolve kitty's listen socket (`KITTY_LISTEN_ON` or `~/.config/kitty/kitty-rc.sock*`).
pub fn kitty_socket() -> Option<PathBuf> {
    if let Ok(to) = std::env::var("KITTY_LISTEN_ON") {
        let path = to
            .strip_prefix("unix:")
            .unwrap_or(to.as_str())
            .trim()
            .to_string();
        let p = PathBuf::from(&path);
        if socket_usable(&p) {
            return Some(p);
        }
    }

    let dir = dirs::config_dir()?.join("kitty");
    let mut socks: Vec<(SystemTime, PathBuf)> = Vec::new();
    let entries = std::fs::read_dir(&dir).ok()?;
    for ent in entries.flatten() {
        let name = ent.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("kitty-rc.sock") {
            let p = ent.path();
            if socket_usable(&p) {
                let modified = ent
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                socks.push((modified, p));
            }
        }
    }
    socks.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
    socks.into_iter().map(|(_, p)| p).next()
}

fn socket_usable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        std::fs::metadata(path)
            .map(|m| m.file_type().is_socket())
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.exists()
    }
}

fn read_kitty_conf_font_size() -> Option<f32> {
    let dir = dirs::config_dir()?.join("kitty");
    let mut paths = vec![dir.join("kitty.conf")];
    if let Ok(rd) = std::fs::read_dir(dir.join("kitty.d")) {
        for ent in rd.flatten() {
            let p = ent.path();
            if p.extension().and_then(|e| e.to_str()) == Some("conf") {
                paths.push(p);
            }
        }
    }
    let mut last = None;
    for path in paths {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('#') || line.is_empty() {
                continue;
            }
            let mut parts = line.split_whitespace();
            if parts.next() == Some("font_size") {
                if let Some(v) = parts.next().and_then(|s| s.parse::<f32>().ok()) {
                    last = Some(v);
                }
            }
        }
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_and_bump() {
        assert!((bump_points(Some(12.0), 1) - 13.0).abs() < f32::EPSILON);
        assert!((bump_points(Some(12.0), -1) - 11.0).abs() < f32::EPSILON);
        assert!(clamp_points(3.0) >= MIN_PT);
        assert!(clamp_points(99.0) <= MAX_PT);
    }
}
