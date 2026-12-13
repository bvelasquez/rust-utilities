//! `tm chats` — list conversations from the server.

use tm_proto::{Chat, ChatKind};

use crate::args::ChatsArgs;

use super::common::{
    connect, fail, fetch_chats, fit_cols, format_activity, print_json, print_text,
};

const COL_UNREAD: usize = 6;
const COL_WHEN: usize = 28;
const COL_KIND: usize = 8;
const COL_TITLE: usize = 18;
const COL_PREVIEW: usize = 24;

pub async fn run(args: &ChatsArgs, json: bool) -> anyhow::Result<()> {
    match load(args).await {
        Ok(chats) => {
            if let Err(err) = render(&chats, json) {
                fail(err.exit, &err.message, json);
            }
            Ok(())
        }
        Err(err) => fail(err.exit, &err.message, json),
    }
}

pub(crate) async fn load(args: &ChatsArgs) -> Result<Vec<Chat>, super::common::CliError> {
    let (client, _) = connect()?;
    let mut chats = fetch_chats(&client, args.limit).await?;
    if !args.spam {
        let marks = client
            .marks_snapshot()
            .await
            .map_err(super::common::from_client)?;
        chats.retain(|chat| !tm_shell::state::marks::is_marked(chat, &marks));
    }
    Ok(chats)
}

fn render(chats: &[Chat], json: bool) -> Result<(), super::common::CliError> {
    if json {
        print_json(&serde_json::json!({ "chats": chats }))
    } else {
        let now_ms = chrono::Utc::now().timestamp_millis();
        print_text(&format_chats_table(chats, now_ms))
    }
}

pub(crate) fn format_chats_table(chats: &[Chat], now_ms: i64) -> String {
    let mut lines = vec![format!(
        "{} {} {} {} {}",
        fit_cols("UNREAD", COL_UNREAD),
        fit_cols("WHEN", COL_WHEN),
        fit_cols("KIND", COL_KIND),
        fit_cols("TITLE", COL_TITLE),
        fit_cols("PREVIEW", COL_PREVIEW),
    )];
    for chat in chats {
        lines.push(format_chat_row(chat, now_ms));
    }
    lines.join("\n")
}

pub(crate) fn format_chat_row(chat: &Chat, now_ms: i64) -> String {
    let unread = chat.unread_count.to_string();
    let when = format_activity(chat.last_activity_ms, now_ms);
    let preview = chat
        .last_message
        .as_ref()
        .map(|msg| msg.text.as_str())
        .unwrap_or("");
    format!(
        "{} {} {} {} {}",
        fit_cols(&unread, COL_UNREAD),
        fit_cols(&when, COL_WHEN),
        fit_cols(kind_label(chat.kind), COL_KIND),
        fit_cols(&chat.name, COL_TITLE),
        fit_cols(preview, COL_PREVIEW),
    )
}

fn kind_label(kind: ChatKind) -> &'static str {
    match kind {
        ChatKind::Direct => "direct",
        ChatKind::Group => "group",
    }
}

#[cfg(test)]
pub(crate) fn preview_width() -> usize {
    COL_PREVIEW
}

#[cfg(test)]
pub(crate) fn title_width() -> usize {
    COL_TITLE
}
