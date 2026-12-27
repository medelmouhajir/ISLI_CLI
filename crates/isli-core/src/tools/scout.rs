use crate::tools::grep;
use crate::worker::jobs::scout::run_scout;
use crate::worker::ollama::OllamaWorker;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::path::Path;

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "question": { "type": "string", "description": "What to find or understand in the codebase" }
        },
        "required": ["question"]
    })
}

pub async fn run(workspace: &Path, args: &Value, worker: Option<&OllamaWorker>) -> Result<String> {
    let question = args
        .get("question")
        .and_then(|v| v.as_str())
        .context("missing `question`")?;
    if let Some(w) = worker {
        if let Ok(ans) = run_scout(w, workspace, question).await {
            if !ans.trim().is_empty() {
                return Ok(ans);
            }
        }
    }
    // Fallback to grep if Worker is unavailable.
    grep::run(workspace, &json!({ "pattern": question }))
}
