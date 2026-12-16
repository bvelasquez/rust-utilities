//! Client-local message-linked todos (`message_todos.json`).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tm_client::data_dir;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MessageTodo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_guid: Option<String>,
    pub chat_guid: String,
    pub text: String,
    pub done: bool,
    pub created_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct TodosFile {
    #[serde(default)]
    todos: Vec<MessageTodo>,
}

pub fn todos_path() -> PathBuf {
    data_dir().join("message_todos.json")
}

pub fn load_todos() -> Vec<MessageTodo> {
    let path = todos_path();
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    serde_json::from_str::<TodosFile>(&raw)
        .map(|f| f.todos)
        .unwrap_or_default()
}

pub fn save_todos(todos: &[MessageTodo]) -> std::io::Result<()> {
    let file = TodosFile {
        todos: todos.to_vec(),
    };
    let data = serde_json::to_vec_pretty(&file).map_err(std::io::Error::other)?;
    let path = todos_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, data)
}

pub fn new_todo_id(now_ms: i64, existing_len: usize) -> String {
    format!("todo_{now_ms}_{existing_len}")
}

pub fn toggle_todo(todos: &mut [MessageTodo], id: &str, now_ms: i64) -> Option<bool> {
    let item = todos.iter_mut().find(|t| t.id == id)?;
    item.done = !item.done;
    item.done_ms = if item.done { Some(now_ms) } else { None };
    Some(item.done)
}

pub fn remove_todo(todos: &mut Vec<MessageTodo>, id: &str) -> bool {
    let before = todos.len();
    todos.retain(|t| t.id != id);
    todos.len() != before
}
