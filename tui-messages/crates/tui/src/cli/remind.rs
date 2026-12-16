//! `tm remind` — list / add / due / dismiss reminders.

use serde_json::json;
use tm_shell::state::{
    dismiss_reminder, load_reminders, new_reminder_id, remind_at_for_preset, save_reminders,
    Reminder, ReminderPreset,
};

use crate::args::RemindCmd;

use super::common::{
    connect, fail, fetch_all_chats, print_json, print_text, resolve_chat, CliError,
};

pub async fn run(cmd: &RemindCmd, json: bool) -> anyhow::Result<()> {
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

async fn exec(cmd: &RemindCmd) -> Result<serde_json::Value, CliError> {
    let now_ms = chrono::Utc::now().timestamp_millis();
    match cmd {
        RemindCmd::List { all } => {
            let mut reminders = load_reminders();
            if !*all {
                reminders.retain(|r| !r.dismissed);
            }
            Ok(json!({ "reminders": reminders }))
        }
        RemindCmd::Add {
            chat,
            text,
            at_ms,
            preset,
        } => {
            let chat_guid = resolve_chat_guid(chat).await?;
            let remind_at_ms = if let Some(ms) = at_ms {
                *ms
            } else {
                let p = preset
                    .as_deref()
                    .map(parse_preset)
                    .transpose()?
                    .unwrap_or(ReminderPreset::OneHour);
                remind_at_for_preset(p, now_ms)
            };
            let mut reminders = load_reminders();
            let id = new_reminder_id(now_ms, reminders.len());
            let reminder = Reminder {
                id: id.clone(),
                message_guid: None,
                chat_guid,
                text: text.clone(),
                remind_at_ms,
                fired: false,
                dismissed: false,
            };
            reminders.push(reminder.clone());
            save_reminders(&reminders).map_err(|e| CliError::error(format!("save failed: {e}")))?;
            Ok(json!({ "reminder": reminder, "reminders": reminders }))
        }
        RemindCmd::Due => {
            let reminders = load_reminders();
            let due: Vec<_> = reminders
                .iter()
                .filter(|r| !r.dismissed && !r.fired && r.remind_at_ms <= now_ms)
                .cloned()
                .collect();
            Ok(json!({ "due": due }))
        }
        RemindCmd::Dismiss { id } => {
            let mut reminders = load_reminders();
            let ok = dismiss_reminder(&mut reminders, id);
            if ok {
                save_reminders(&reminders)
                    .map_err(|e| CliError::error(format!("save failed: {e}")))?;
            }
            Ok(json!({ "dismissed": id, "ok": ok, "reminders": reminders }))
        }
    }
}

fn parse_preset(s: &str) -> Result<ReminderPreset, CliError> {
    match s.to_ascii_lowercase().as_str() {
        "1h" | "hour" => Ok(ReminderPreset::OneHour),
        "tomorrow" | "morning" | "9am" => Ok(ReminderPreset::TomorrowMorning),
        other => Err(CliError::error(format!("unknown preset: {other}"))),
    }
}

async fn resolve_chat_guid(chat: &str) -> Result<String, CliError> {
    let (client, _) = connect()?;
    match fetch_all_chats(&client).await {
        Ok(chats) => Ok(resolve_chat(&chats, chat)?.guid.clone()),
        Err(_) if chat.contains(';') || chat.len() > 20 => Ok(chat.to_string()),
        Err(e) => Err(e),
    }
}

fn format_text(cmd: &RemindCmd, value: &serde_json::Value) -> String {
    match cmd {
        RemindCmd::List { .. } => {
            let list: Vec<Reminder> =
                serde_json::from_value(value["reminders"].clone()).unwrap_or_default();
            if list.is_empty() {
                "No reminders.".into()
            } else {
                list.iter()
                    .filter(|r| !r.dismissed)
                    .map(|r| format!("{} @ {} — {}", r.id, r.remind_at_ms, r.text))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        RemindCmd::Add { .. } => format!("Reminder {}", value["reminder"]["id"]),
        RemindCmd::Due => {
            let due: Vec<Reminder> =
                serde_json::from_value(value["due"].clone()).unwrap_or_default();
            if due.is_empty() {
                "Nothing due.".into()
            } else {
                due.iter()
                    .map(|r| format!("{} — {}", r.chat_guid, r.text))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        RemindCmd::Dismiss { id } => format!("Dismissed {id}"),
    }
}
