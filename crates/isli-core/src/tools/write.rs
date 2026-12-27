use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::path::Path;

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": { "type": "string", "description": "Destination file path" },
            "content": { "type": "string", "description": "Full file content" }
        },
        "required": ["path", "content"]
    })
}

pub fn run(workspace: &Path, args: &Value) -> Result<String> {
    let path_str = args
        .get("path")
        .and_then(|v| v.as_str())
        .context("missing `path`")?;
    let content = args
        .get("content")
        .and_then(|v| v.as_str())
        .context("missing `content`")?;

    let path = super::resolve_path(workspace, path_str);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating parent dirs for {}", path.display()))?;
    }
    std::fs::write(&path, content).with_context(|| format!("writing {}", path.display()))?;
    Ok(format!(
        "Wrote {} ({} lines, {} bytes)",
        path_str,
        content.lines().count(),
        content.len()
    ))
}
