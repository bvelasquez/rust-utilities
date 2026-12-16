//! Client-local reminders (`message_reminders.json`).

use std::path::PathBuf;

use chrono::{Local, TimeZone};
use serde::{Deserialize, Serialize};
use tm_client::data_dir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReminderPreset {
    OneHour,
    TomorrowMorning,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Reminder {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_guid: Option<String>,
    pub chat_guid: String,
    pub text: String,
    pub remind_at_ms: i64,
    #[serde(default)]
    pub fired: bool,
    #[serde(default)]
    pub dismissed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct RemindersFile {
    #[serde(default)]
    reminders: Vec<Reminder>,
}

pub fn reminders_path() -> PathBuf {
    data_dir().join("message_reminders.json")
}

pub fn load_reminders() -> Vec<Reminder> {
    let path = reminders_path();
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    serde_json::from_str::<RemindersFile>(&raw)
        .map(|f| f.reminders)
        .unwrap_or_default()
}

pub fn save_reminders(reminders: &[Reminder]) -> std::io::Result<()> {
    let file = RemindersFile {
        reminders: reminders.to_vec(),
    };
    let data = serde_json::to_vec_pretty(&file).map_err(std::io::Error::other)?;
    let path = reminders_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, data)
}

pub fn new_reminder_id(now_ms: i64, existing_len: usize) -> String {
    format!("rem_{now_ms}_{existing_len}")
}

pub fn remind_at_for_preset(preset: ReminderPreset, now_ms: i64) -> i64 {
    match preset {
        ReminderPreset::OneHour => now_ms + 3_600_000,
        ReminderPreset::TomorrowMorning => tomorrow_morning_ms(now_ms),
    }
}

fn tomorrow_morning_ms(now_ms: i64) -> i64 {
    let now = Local
        .timestamp_millis_opt(now_ms)
        .single()
        .unwrap_or_else(Local::now);
    let tomorrow = now.date_naive() + chrono::Duration::days(1);
    let at_nine = tomorrow
        .and_hms_opt(9, 0, 0)
        .unwrap_or_else(|| now.naive_local());
    Local
        .from_local_datetime(&at_nine)
        .single()
        .map(|dt| dt.timestamp_millis())
        .unwrap_or(now_ms + 86_400_000)
}

/// Due reminders that should fire now. Sets `fired` on each returned item.
pub fn drain_due(reminders: &mut [Reminder], now_ms: i64) -> Vec<Reminder> {
    let mut fired = Vec::new();
    for r in reminders.iter_mut() {
        if r.dismissed || r.fired {
            continue;
        }
        if r.remind_at_ms <= now_ms {
            r.fired = true;
            fired.push(r.clone());
        }
    }
    fired
}

pub fn dismiss_reminder(reminders: &mut [Reminder], id: &str) -> bool {
    let Some(r) = reminders.iter_mut().find(|r| r.id == id) else {
        return false;
    };
    r.dismissed = true;
    true
}

pub fn try_notify_send(title: &str, body: &str) {
    let _ = std::process::Command::new("notify-send")
        .arg("-a")
        .arg("tm")
        .arg(title)
        .arg(body)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

pub fn preset_label(preset: ReminderPreset) -> &'static str {
    match preset {
        ReminderPreset::OneHour => "in 1 hour",
        ReminderPreset::TomorrowMorning => "tomorrow ~9am",
    }
}
