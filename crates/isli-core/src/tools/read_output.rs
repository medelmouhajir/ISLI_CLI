use crate::cache::output_store::OutputStore;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::path::Path;

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": { "type": "string", "description": "Output ID from a compressed tool result" },
            "offset": { "type": "integer", "description": "1-based start line (default 1)" },
            "limit": { "type": "integer", "description": "Max lines to read (default 200)" }
        },
        "required": ["id"]
    })
}

pub fn run(workspace: &Path, args: &Value) -> Result<String> {
    let id = args
        .get("id")
        .and_then(|v| v.as_str())
        .context("missing `id`")?;
    let offset = args
        .get("offset")
        .and_then(|v| v.as_u64())
        .unwrap_or(1)
        .max(1) as usize;
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(200)
        .min(1000) as usize;
    OutputStore::new(workspace).read_range(id, offset, limit)
}
