pub mod bash;
pub mod bg;
pub mod edit;
pub mod glob;
pub mod grep;
pub mod mcp;
pub mod policy;
pub mod read;
pub mod read_output;
pub mod scout;
pub mod task;
pub mod todo;
pub mod verify;
pub mod web_fetch;
pub mod write;

use crate::brain::types::ToolSchema;
use crate::worker::ollama::OllamaWorker;
use anyhow::Result;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use todo::TodoItem;

pub fn core_schemas() -> Vec<ToolSchema> {
    vec![
        ToolSchema::new("read", "Read a file with line numbers and offset/limit.", read::schema()),
        ToolSchema::new("edit", "Replace exact snippet in a file.", edit::schema()),
        ToolSchema::new("write", "Create or overwrite a file.", write::schema()),
        ToolSchema::new("bash", "Run a shell command in the workspace.", bash::schema()),
        ToolSchema::new("grep", "Regex search across workspace files.", grep::schema()),
        ToolSchema::new("glob", "Find workspace files matching a pattern.", glob::schema()),
        ToolSchema::new("todo", "Update the task checklist.", todo::schema()),
        ToolSchema::new("read_output", "Read exact lines from a compressed tool output ID.", read_output::schema()),
        ToolSchema::new("scout", "Ask the local GPU Worker to search/read files and answer with file:line evidence.", scout::schema()),
        ToolSchema::new("verify", "Run a test/build/lint command and return a compact pass/fail summary.", verify::schema()),
        ToolSchema::new("bg_run", "Start a long-running shell command in the background.", bg::run_schema()),
        ToolSchema::new("bg_manage", "List, inspect logs, or kill background tasks.", bg::manage_schema()),
        ToolSchema::new("web_fetch", "Fetch a URL and extract concise facts via local SLM.", web_fetch::schema()),
        ToolSchema::new("task", "Spawn an isolated subagent (optionally in a git worktree) and return its summary.", task::schema()),
    ]
}

pub fn resolve_path(workspace: &Path, raw: &str) -> PathBuf {
    let p = PathBuf::from(raw);
    if p.is_absolute() {
        p
    } else {
        workspace.join(p)
    }
}

pub async fn execute_core_tool(
    workspace: &Path,
    todos: &Arc<Mutex<Vec<TodoItem>>>,
    worker: Option<&OllamaWorker>,
    name: &str,
    args: &Value,
) -> Result<String> {
    match name {
        "read" => read::run(workspace, args),
        "edit" => edit::run(workspace, args),
        "write" => write::run(workspace, args),
        "bash" => bash::run(workspace, args).await,
        "grep" => grep::run(workspace, args),
        "glob" => glob::run(workspace, args),
        "todo" => todo::run(todos, args),
        "read_output" => read_output::run(workspace, args),
        "scout" => scout::run(workspace, args, worker).await,
        "verify" => verify::run(workspace, args, worker).await,
        other => anyhow::bail!("unknown tool `{other}`"),
    }
}
