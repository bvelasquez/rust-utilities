//! `tm history` — chronological messages for one chat.

use serde::Serialize;
use tm_client::Client;
use tm_proto::{Chat, Message};

use crate::args::HistoryArgs;

use super::common::{
    connect, fail, fetch_all_chats, format_stamp, print_json, print_text, resolve_chat, CliError,
};

#[derive(Debug, Clone, Serialize)]
pub(crate) struct HistoryView {
    pub chat: Chat,
    pub messages: Vec<Message>,
}

pub async fn run(args: &HistoryArgs, json: bool) -> anyhow::Result<()> {
    match load(args).await {
        Ok(view) => {
            if let Err(err) = render(&view, json) {
                fail(err.exit, &err.message, json);
            }
            Ok(())
        }
        Err(err) => fail(err.exit, &err.message, json),
    }
}

pub(crate) async fn load(args: &HistoryArgs) -> Result<HistoryView, CliError> {
    let (client, _) = connect()?;
    let chats = fetch_all_chats(&client).await?;
    let chat = resolve_chat(&chats, &args.chat)?.clone();
    let messages = fetch_messages(&client, &chat.guid, args.limit).await?;
    Ok(HistoryView { chat, messages })
}

/// Newest `limit` messages, oldest of that window first.
///
/// Each HTTP page is the newest slice older than `before` (max 200). Pages are
/// collected newest-first and then reversed.
pub(crate) async fn fetch_messages(
    client: &Client,
    guid: &str,
    limit: u32,
) -> Result<Vec<Message>, CliError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut pages = Vec::new();
    let mut remaining = limit;
    let mut before: Option<String> = None;
    for _ in 0..10_000 {
        if remaining == 0 {
            break;
        }
        let page_limit = remaining.min(200);
        let page = client
            .messages(guid, page_limit, before.as_deref())
            .await
            .map_err(super::common::from_client)?;
        if page.messages.is_empty() {
            break;
        }
        let got = u32::try_from(page.messages.len()).unwrap_or(u32::MAX);
        let next = page.next_before.clone();
        pages.push(page.messages);
        remaining = remaining.saturating_sub(got.min(remaining));
        match next {
            Some(token) if remaining > 0 && before.as_deref() != Some(token.as_str()) => {
                before = Some(token);
            }
            _ => break,
        }
    }
    Ok(merge_newest_pages(pages, limit as usize))
}

pub(crate) fn merge_newest_pages(
    pages_newest_first: Vec<Vec<Message>>,
    limit: usize,
) -> Vec<Message> {
    let mut out = Vec::new();
    for page in pages_newest_first.into_iter().rev() {
        out.extend(page);
    }
    if out.len() > limit {
        let drop_n = out.len() - limit;
        out.drain(0..drop_n);
    }
    out
}

fn render(view: &HistoryView, json: bool) -> Result<(), CliError> {
    if json {
        print_json(&serde_json::json!({
            "chat": view.chat,
            "messages": view.messages,
        }))
    } else {
        let lines: Vec<String> = view.messages.iter().map(format_message_line).collect();
        print_text(&lines.join("\n"))
    }
}

pub(crate) fn format_message_line(message: &Message) -> String {
    let who = if message.is_from_me {
        "You".to_string()
    } else {
        message
            .sender
            .as_ref()
            .map(|sender| sender.label().to_string())
            .unwrap_or_else(|| "Unknown".to_string())
    };
    format!(
        "[{}] {}: {}",
        format_stamp(message.sent_ms),
        who,
        message.display_text()
    )
}
