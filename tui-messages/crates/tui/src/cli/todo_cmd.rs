//! `tm todo` — list / add / done / remove message todos.

use serde_json::json;
use tm_shell::state::{
    load_todos, new_todo_id, remove_todo, save_todos, toggle_todo, MessageTodo,
};

use crate::args::TodoCmd;

use super::common::{connect, fail, fetch_all_chats, print_json, print_text, resolve_chat, CliError};

pub async fn run(cmd: &TodoCmd, json: bool) -> anyhow::Result<()> {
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

async fn exec(cmd: &TodoCmd) -> Result<serde_json::Value, CliError> {
    let now_ms = chrono::Utc::now().timestamp_millis();
    match cmd {
        TodoCmd::List => Ok(json!({ "todos": load_todos() })),
        TodoCmd::Add {
            chat,
            text,
            message_guid,
        } => {
            let chat_guid = resolve_chat_guid(chat).await?;
            let mut todos = load_todos();
            let id = new_todo_id(now_ms, todos.len());
            let todo = MessageTodo {
                id: id.clone(),
                message_guid: message_guid.clone(),
                chat_guid,
                text: text.clone(),
                done: false,
                created_ms: now_ms,
                done_ms: None,
            };
            todos.push(todo.clone());
            save_todos(&todos).map_err(|e| CliError::error(format!("save failed: {e}")))?;
            Ok(json!({ "todo": todo, "todos": todos }))
        }
        TodoCmd::Done { id } => {
            let mut todos = load_todos();
            let done = toggle_todo(&mut todos, id, now_ms);
            if done.is_some() {
                save_todos(&todos).map_err(|e| CliError::error(format!("save failed: {e}")))?;
            }
            Ok(json!({ "id": id, "done": done, "todos": todos }))
        }
        TodoCmd::Remove { id } => {
            let mut todos = load_todos();
            let removed = remove_todo(&mut todos, id);
            if removed {
                save_todos(&todos).map_err(|e| CliError::error(format!("save failed: {e}")))?;
            }
            Ok(json!({ "removed": id, "todos": todos }))
        }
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

fn format_text(cmd: &TodoCmd, value: &serde_json::Value) -> String {
    match cmd {
        TodoCmd::List => {
            let todos: Vec<MessageTodo> =
                serde_json::from_value(value["todos"].clone()).unwrap_or_default();
            if todos.is_empty() {
                "No todos.".into()
            } else {
                todos
                    .iter()
                    .map(|t| {
                        format!(
                            "[{}] {} — {}",
                            if t.done { "x" } else { " " },
                            t.id,
                            t.text
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        TodoCmd::Add { .. } => format!("Added todo {}", value["todo"]["id"]),
        TodoCmd::Done { id } => format!("Toggled {id}: done={}", value["done"]),
        TodoCmd::Remove { id } => format!("Removed {id}"),
    }
}