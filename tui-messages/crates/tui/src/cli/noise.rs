//! `tm noise` — list / add / remove manual noise marks.

use serde_json::json;
use tm_client::Config;

use crate::args::NoiseCmd;

use super::common::{
    connect, fail, fetch_all_chats, print_json, print_text, resolve_chat, CliError,
};

pub async fn run(cmd: &NoiseCmd, json: bool) -> anyhow::Result<()> {
    match exec(cmd).await {
        Ok(value) => {
            if json {
                if let Err(err) = print_json(&value) {
                    fail(err.exit, &err.message, true);
                }
            } else if let Err(err) = print_text(&format_text(cmd, &value)) {
                fail(err.exit, &err.message, false);
            }
            Ok(())
        }
        Err(err) => fail(err.exit, &err.message, json),
    }
}

async fn exec(cmd: &NoiseCmd) -> Result<serde_json::Value, CliError> {
    let mut config = Config::load()
        .map_err(|e| CliError::error(e.to_string()))?
        .ok_or_else(|| CliError::not_configured("not configured; run `tm connect`"))?;

    match cmd {
        NoiseCmd::List => Ok(json!({ "noise_guids": config.noise_guids })),
        NoiseCmd::Add { chat } => {
            let (client, _) = connect()?;
            let guid = match fetch_all_chats(&client).await {
                Ok(chats) => resolve_chat(&chats, chat)?.guid.clone(),
                Err(_) if looks_like_guid(chat) => chat.clone(),
                Err(e) => return Err(e),
            };
            if !config.is_noise_marked(&guid) {
                config.noise_guids.push(guid.clone());
                config
                    .save()
                    .map_err(|e| CliError::error(format!("save failed: {e}")))?;
            }
            Ok(json!({ "noise_guids": config.noise_guids, "added": guid }))
        }
        NoiseCmd::Remove { chat } => {
            let guid = if looks_like_guid(chat) && config.is_noise_marked(chat) {
                chat.clone()
            } else {
                let (client, _) = connect()?;
                match fetch_all_chats(&client).await {
                    Ok(chats) => resolve_chat(&chats, chat)?.guid.clone(),
                    Err(_) if looks_like_guid(chat) => chat.clone(),
                    Err(e) => return Err(e),
                }
            };
            let before = config.noise_guids.len();
            config.noise_guids.retain(|g| g != &guid);
            if config.noise_guids.len() != before {
                config
                    .save()
                    .map_err(|e| CliError::error(format!("save failed: {e}")))?;
            }
            Ok(json!({ "noise_guids": config.noise_guids, "removed": guid }))
        }
    }
}

fn looks_like_guid(s: &str) -> bool {
    s.contains(';') || s.len() > 20
}

fn format_text(cmd: &NoiseCmd, value: &serde_json::Value) -> String {
    match cmd {
        NoiseCmd::List => {
            let guids = value["noise_guids"].as_array().cloned().unwrap_or_default();
            if guids.is_empty() {
                "No manual noise marks.".into()
            } else {
                guids
                    .iter()
                    .filter_map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        NoiseCmd::Add { .. } => format!("Marked as noise: {}", value["added"]),
        NoiseCmd::Remove { .. } => format!("Unmarked noise: {}", value["removed"]),
    }
}
