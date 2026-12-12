//! `tm facts` — print AI-extracted facts for a chat.

use serde::Serialize;

use crate::args::FactsArgs;

use super::common::{
    connect, fail, fetch_all_chats, print_json, print_text, resolve_chat, CliError,
};

#[derive(Debug, Serialize)]
struct FactOut {
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    category: Option<String>,
    updated_ms: i64,
}

#[derive(Debug, Serialize)]
struct FactsReport {
    chat_guid: String,
    chat_name: String,
    facts: Vec<FactOut>,
}

pub async fn run(args: &FactsArgs, json_mode: bool) -> anyhow::Result<()> {
    match load(args).await {
        Ok(report) => {
            if let Err(err) = render(&report, json_mode) {
                fail(err.exit, &err.message, json_mode);
            }
            Ok(())
        }
        Err(err) => fail(err.exit, &err.message, json_mode),
    }
}

async fn load(args: &FactsArgs) -> Result<FactsReport, CliError> {
    let (guid, chat_name) = if args.open {
        let guid = last_open_guid()
            .ok_or_else(|| CliError::not_configured("no last-open chat; pass a chat name/guid"))?;
        let (client, _) = connect()?;
        let chats = fetch_all_chats(&client).await.unwrap_or_default();
        let name = chats
            .into_iter()
            .find(|c| c.guid == guid)
            .map(|c| c.name)
            .unwrap_or_else(|| guid.clone());
        (guid, name)
    } else {
        let chat = args
            .chat
            .as_deref()
            .ok_or_else(|| CliError::not_configured("pass a chat or --open"))?;
        let (client, _) = connect()?;
        let chats = fetch_all_chats(&client).await?;
        let c = resolve_chat(&chats, chat)?;
        (c.guid.clone(), c.name.clone())
    };

    let facts = crate::ai::load_facts(&guid);
    Ok(FactsReport {
        chat_guid: guid,
        chat_name,
        facts: facts
            .into_iter()
            .map(|f| FactOut {
                text: f.text,
                category: f.category,
                updated_ms: f.updated_ms,
            })
            .collect(),
    })
}

fn render(report: &FactsReport, json_mode: bool) -> Result<(), CliError> {
    if json_mode {
        print_json(report)?;
    } else if report.facts.is_empty() {
        print_text(&format!(
            "No facts for {} ({}) yet. Open the chat in the TUI with AI enabled.",
            report.chat_name, report.chat_guid
        ))?;
    } else {
        let mut lines = vec![format!("{} ({})", report.chat_name, report.chat_guid)];
        for f in &report.facts {
            if let Some(ref cat) = f.category {
                lines.push(format!("- [{cat}] {}", f.text));
            } else {
                lines.push(format!("- {}", f.text));
            }
        }
        print_text(&lines.join("\n"))?;
    }
    Ok(())
}

fn last_open_guid() -> Option<String> {
    let path = tm_client::data_dir().join("last_open_chat");
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}
