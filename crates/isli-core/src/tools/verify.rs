use crate::worker::jobs::verify::run_verify;
use crate::worker::ollama::OllamaWorker;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::path::Path;

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "command": { "type": "string", "description": "Test, build, or lint command to run" }
        },
        "required": ["command"]
    })
}

pub async fn run(workspace: &Path, args: &Value, worker: Option<&OllamaWorker>) -> Result<String> {
    let command = args
        .get("command")
        .and_then(|v| v.as_str())
        .context("missing `command`")?;
    run_verify(workspace, command, worker).await
}
