use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TodoItem {
    pub title: String,
    pub status: String,
}

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "items": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "title": { "type": "string" },
                        "status": { "type": "string", "enum": ["pending", "in_progress", "done"] }
                    },
                    "required": ["title", "status"]
                }
            }
        },
        "required": ["items"]
    })
}

pub fn run(store: &Arc<Mutex<Vec<TodoItem>>>, args: &Value) -> Result<String> {
    let items: Vec<TodoItem> =
        serde_json::from_value(args.get("items").cloned().context("missing `items`")?)?;
    let count = items.len();
    *store.lock().unwrap() = items;
    Ok(format!("Updated todo list ({count} items)."))
}
