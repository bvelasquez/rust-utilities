//! AppleScript send helpers (argv-only args, error classification).

use std::time::Duration;

#[cfg(target_os = "macos")]
use tokio::process::Command;
#[cfg(target_os = "macos")]
use tokio::time;

use super::{SendError, SendTarget};

/// Send to an existing chat by guid. Does not activate Messages.
pub const SEND_TO_CHAT: &str = r#"on run {chatGuid, bodyText}
	tell application "Messages"
		set targetChat to chat id chatGuid
		send bodyText to targetChat
	end tell
	return "ok"
end run"#;

/// Send to a new 1:1 by handle on the iMessage service.
pub const SEND_TO_BUDDY: &str = r#"on run {handleId, bodyText}
	tell application "Messages"
		set svc to 1st service whose service type = iMessage
		set p to participant handleId of svc
		send bodyText to p
	end tell
	return "ok"
end run"#;

/// Send a file to an existing chat (spike: `spike/send_file.applescript`).
/// Prefer POSIX file directly — `as alias` often returns -1728 on staged paths and
/// was misreported as "chat not found".
pub const SEND_FILE_TO_CHAT: &str = r#"on run {chatGuid, filePath}
	tell application "Messages"
		set targetChat to chat id chatGuid
		send (POSIX file filePath) to targetChat
	end tell
	return "ok"
end run"#;

/// Send a file to a new 1:1 by handle on the iMessage service.
pub const SEND_FILE_TO_BUDDY: &str = r#"on run {handleId, filePath}
	tell application "Messages"
		set svc to 1st service whose service type = iMessage
		set p to participant handleId of svc
		send (POSIX file filePath) to p
	end tell
	return "ok"
end run"#;

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const SEND_TIMEOUT: Duration = Duration::from_secs(15);
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const LAUNCH_WAIT: Duration = Duration::from_secs(5);

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const NO_IMESSAGE_FOR_NUMBER: &str =
    "no iMessage account for this number (SMS/RCS fallback is not supported in v1)";

pub(crate) fn script_args(target: &SendTarget, text: &str) -> (&'static str, Vec<String>) {
    match target {
        SendTarget::Chat(guid) => (SEND_TO_CHAT, vec![guid.clone(), text.to_string()]),
        SendTarget::Handle(handle) => (SEND_TO_BUDDY, vec![handle.clone(), text.to_string()]),
    }
}

pub(crate) fn script_args_file(target: &SendTarget, path: &str) -> (&'static str, Vec<String>) {
    match target {
        SendTarget::Chat(guid) => (SEND_FILE_TO_CHAT, vec![guid.clone(), path.to_string()]),
        SendTarget::Handle(handle) => (SEND_FILE_TO_BUDDY, vec![handle.clone(), path.to_string()]),
    }
}

/// argv passed to `osascript` (including `-e` and the script body), for tests.
#[allow(dead_code)]
pub(crate) fn osascript_argv(script: &str, args: &[String]) -> Vec<String> {
    let mut argv = vec!["-e".to_string(), script.to_string()];
    argv.extend(args.iter().cloned());
    argv
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn classify_osascript_failure(
    code: Option<i32>,
    stderr: &str,
    target: &SendTarget,
) -> SendError {
    let lower = stderr.to_ascii_lowercase();
    if code == Some(-1743) || stderr.contains("(-1743)") || lower.contains("not authorized") {
        return SendError::NotAuthorized;
    }
    // -1728 is a generic "can't get object" — only treat as missing chat when the
    // stderr actually mentions chat (file/alias failures also use -1728).
    if lower.contains("can't get chat")
        || ((code == Some(-1728) || stderr.contains("(-1728)"))
            && lower.contains("chat")
            && !lower.contains("alias")
            && !lower.contains("posix"))
    {
        return SendError::ChatNotFound;
    }
    if buddy_send_no_imessage(target, stderr) {
        return SendError::Other(NO_IMESSAGE_FOR_NUMBER.into());
    }
    if code == Some(-600) || stderr.contains("(-600)") || lower.contains("isn't running") {
        return SendError::MessagesNotRunning;
    }
    if code == Some(-1712) || stderr.contains("(-1712)") {
        return SendError::Timeout;
    }
    SendError::Other(sanitize_osascript_stderr(stderr))
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn buddy_send_no_imessage(target: &SendTarget, stderr: &str) -> bool {
    let SendTarget::Handle(handle) = target else {
        return false;
    };
    if !looks_like_phone(handle) {
        return false;
    }
    let lower = stderr.to_ascii_lowercase();
    lower.contains("can't get buddy") || lower.contains("not found")
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn looks_like_phone(handle: &str) -> bool {
    if handle.contains('@') {
        return false;
    }
    let trimmed = handle.trim();
    trimmed.starts_with('+') || trimmed.chars().any(|c| c.is_ascii_digit())
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn sanitize_osascript_stderr(stderr: &str) -> String {
    let trimmed = stderr.trim();
    if trimmed.is_empty() {
        return "Messages returned an error".to_string();
    }
    if trimmed.len() > 500 {
        let head = truncate_to_char_boundary(trimmed, 500);
        format!("{head}…")
    } else {
        trimmed.to_string()
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn truncate_to_char_boundary(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(target_os = "macos")]
pub(crate) async fn run_applescript_send(
    script: &str,
    args: &[String],
    target: &SendTarget,
) -> Result<(), SendError> {
    let mut attempt = 0_u8;
    loop {
        match run_once(script, args, target).await {
            Ok(()) => return Ok(()),
            Err(SendError::MessagesNotRunning) if attempt == 0 => {
                if launch_messages_and_wait().await {
                    attempt = 1;
                    continue;
                }
                return Err(SendError::MessagesNotRunning);
            }
            Err(other) => return Err(other),
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) async fn run_applescript_send(
    _script: &str,
    _args: &[String],
    _target: &SendTarget,
) -> Result<(), SendError> {
    Err(SendError::Other("sending requires macOS".into()))
}

#[cfg(target_os = "macos")]
async fn run_once(script: &str, args: &[String], target: &SendTarget) -> Result<(), SendError> {
    let mut cmd = Command::new("osascript");
    for arg in osascript_argv(script, args) {
        cmd.arg(arg);
    }
    cmd.kill_on_drop(true);

    let output = match time::timeout(SEND_TIMEOUT, cmd.output()).await {
        Err(_) => return Err(SendError::Timeout),
        Ok(Err(e)) => {
            return Err(SendError::Other(format!("failed to run osascript: {e}")));
        }
        Ok(Ok(out)) => out,
    };

    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let code = output.status.code();
    tracing::warn!(
        ?code,
        target = ?target,
        args = ?args,
        %stderr,
        %stdout,
        "osascript send failed"
    );
    Err(classify_osascript_failure(code, &stderr, target))
}

#[cfg(target_os = "macos")]
async fn launch_messages_and_wait() -> bool {
    let status = Command::new("open")
        .args(["-g", "-j", "-a", "Messages"])
        .status()
        .await;
    if !status.ok().is_some_and(|s| s.success()) {
        return false;
    }
    let deadline = time::Instant::now() + LAUNCH_WAIT;
    while time::Instant::now() < deadline {
        if messages_is_running().await {
            return true;
        }
        time::sleep(Duration::from_millis(100)).await;
    }
    messages_is_running().await
}

#[cfg(target_os = "macos")]
async fn messages_is_running() -> bool {
    Command::new("pgrep")
        .args(["-x", "Messages"])
        .output()
        .await
        .map(|o| o.status.success())
        .unwrap_or(false)
}
