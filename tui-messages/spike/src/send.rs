//! Sending via AppleScript. Message text and chat guid go through `argv`, never interpolated.

use anyhow::{Context, Result};
use std::process::Command;
use std::time::{Duration, Instant};

/// Send to an existing chat (1:1 or group) by chat guid (`chat.guid`, e.g. `any;-;+1555…`,
/// `iMessage;+;chat123…`). Does not activate Messages.
pub const SEND_TO_CHAT: &str = r#"on run {chatGuid, bodyText}
	tell application "Messages"
		set targetChat to chat id chatGuid
		send bodyText to targetChat
	end tell
	return "ok"
end run"#;

/// Send to a new 1:1 by handle on the iMessage service (participant form).
pub const SEND_TO_BUDDY: &str = r#"on run {handleId, bodyText}
	tell application "Messages"
		set svc to 1st service whose service type = iMessage
		set p to participant handleId of svc
		send bodyText to p
	end tell
	return "ok"
end run"#;

/// Non-sending probe: resolve a chat and return its id + participant count.
pub const PROBE_CHAT: &str = r#"on run {chatGuid}
	tell application "Messages"
		set c to chat id chatGuid
		return (id of c) & "|" & (count of participants of c)
	end tell
end run"#;

#[derive(Debug)]
pub struct OsaResult {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub elapsed: Duration,
}

/// Run `osascript -e <script> arg…` (script via -e, args after it reach `on run`).
pub fn run_script(script: &str, args: &[&str]) -> Result<OsaResult> {
    let t = Instant::now();
    let out = Command::new("osascript")
        .arg("-e")
        .arg(script)
        .args(args)
        .output()
        .context("spawn osascript")?;
    Ok(OsaResult {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).trim().to_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        elapsed: t.elapsed(),
    })
}

pub fn send_to_chat(chat_guid: &str, body: &str) -> Result<OsaResult> {
    run_script(SEND_TO_CHAT, &[chat_guid, body])
}
