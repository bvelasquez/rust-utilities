//! `tm search` — cross-chat message search via `GET /v1/search`.

use tm_proto::{SearchHit, SearchPage};

use crate::args::SearchArgs;

use super::common::{connect, fail, format_stamp, print_json, print_text, CliError};

pub async fn run(args: &SearchArgs, json: bool) -> anyhow::Result<()> {
    match load(args).await {
        Ok(page) => {
            if let Err(err) = render(&page, json) {
                fail(err.exit, &err.message, json);
            }
            Ok(())
        }
        Err(err) => fail(err.exit, &err.message, json),
    }
}

pub(crate) async fn load(args: &SearchArgs) -> Result<SearchPage, CliError> {
    let query = args.query.trim();
    if query.is_empty() {
        return Err(CliError::error("search query is empty"));
    }
    let limit = checked_limit(args.limit)?;
    let (client, _) = connect()?;
    let mut page = client
        .search(query, limit)
        .await
        .map_err(super::common::from_client)?;
    if !args.spam {
        let marks = client
            .marks_snapshot()
            .await
            .map_err(super::common::from_client)?;
        let chats = super::common::fetch_all_chats(&client).await?;
        page.hits.retain(|hit| {
            chats
                .iter()
                .find(|chat| chat.guid == hit.chat_guid)
                .is_none_or(|chat| !tm_shell::state::marks::is_marked(chat, &marks))
        });
    }
    Ok(page)
}

/// `--limit` is 1..=100. The server clamps the same range.
pub(crate) fn checked_limit(limit: u32) -> Result<u32, CliError> {
    if (1..=100).contains(&limit) {
        Ok(limit)
    } else {
        Err(CliError::error("--limit must be between 1 and 100"))
    }
}

fn render(page: &SearchPage, json: bool) -> Result<(), CliError> {
    if json {
        print_json(page)
    } else if page.hits.is_empty() {
        print_text(&format!("No matches for '{}'.", page.query))
    } else {
        let lines: Vec<String> = page.hits.iter().map(format_hit_line).collect();
        print_text(&lines.join("\n"))
    }
}

/// One readable line: time, chat, snippet.
pub(crate) fn format_hit_line(hit: &SearchHit) -> String {
    let chat = if hit.chat_title.trim().is_empty() {
        hit.chat_guid.as_str()
    } else {
        hit.chat_title.trim()
    };
    let snippet = hit.snippet.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("[{}] {}: {}", format_stamp(hit.sent_ms), chat, snippet)
}
