//! AppleScript send helpers (argv-only args, error classification).

use std::time::Duration;

use tokio::process::Command;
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

const SEND_TIMEOUT: Duration = Duration::from_secs(15);
const LAUNCH_WAIT: Duration = Duration::from_secs(5);

pub(crate) fn script_args(target: &SendTarget, text: &str) -> (&'static str, Vec<String>) {
    match target {
        SendTarget::Chat(guid) => (SEND_TO_CHAT, vec![guid.clone(), text.to_string()]),
        SendTarget::Handle(handle) => (SEND_TO_BUDDY, vec![handle.clone(), text.to_string()]),
    }
}

pub(crate) fn classify_osascript_failure(code: Option<i32>, stderr: &str) -> SendError {
    let lower = stderr.to_ascii_lowercase();
    if code == Some(-1743) || stderr.contains("(-1743)") || lower.contains("not authorized") {
        return SendError::NotAuthorized;
    }
    if code == Some(-1728) || stderr.contains("(-1728)") || lower.contains("can't get chat") {
        return SendError::ChatNotFound;
    }
    if code == Some(-600) || stderr.contains("(-600)") || lower.contains("isn't running") {
        return SendError::MessagesNotRunning;
    }
    if code == Some(-1712) || stderr.contains("(-1712)") {
        return SendError::Timeout;
    }
    SendError::Other(sanitize_osascript_stderr(stderr))
}

fn sanitize_osascript_stderr(stderr: &str) -> String {
    let trimmed = stderr.trim();
    if trimmed.is_empty() {
        return "Messages returned an error".to_string();
    }
    if trimmed.len() > 500 {
        format!("{}…", &trimmed[..500])
    } else {
        trimmed.to_string()
    }
}

#[cfg(target_os = "macos")]
pub(crate) async fn run_applescript_send(script: &str, args: &[String]) -> Result<(), SendError> {
    let mut attempt = 0_u8;
    loop {
        match run_once(script, args).await {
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
pub(crate) async fn run_applescript_send(_script: &str, _args: &[String]) -> Result<(), SendError> {
    Err(SendError::Other("sending requires macOS".into()))
}

#[cfg(target_os = "macos")]
async fn run_once(script: &str, args: &[String]) -> Result<(), SendError> {
    let mut cmd = Command::new("osascript");
    cmd.arg("-e").arg(script);
    for arg in args {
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
    Err(classify_osascript_failure(output.status.code(), &stderr))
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
