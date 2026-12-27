use crate::agent::r#loop::{AgentEvent, AgentSession};
use crate::brain::models::ModelCatalog;
use crate::brain::openrouter::OpenRouterClient;
use crate::config::AutoMode;
use crate::worker::ollama::OllamaWorker;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use tokio::sync::mpsc;

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "prompt": { "type": "string", "description": "Focused task for an isolated subagent" },
            "model": { "type": "string", "description": "Optional Brain model alias (default: deepseek)" },
            "worktree": { "type": "boolean", "description": "Isolate edits in a temporary git worktree (default false)" },
            "max_turns": { "type": "integer", "description": "Max turns for subagent (default 8)" }
        },
        "required": ["prompt"]
    })
}

pub async fn run_subagent(
    parent_workspace: &Path,
    client: Arc<OpenRouterClient>,
    catalog: Arc<ModelCatalog>,
    worker: Option<Arc<OllamaWorker>>,
    mode: AutoMode,
    allow_workspace_writes: bool,
    args: &Value,
) -> Result<String> {
    let prompt = args
        .get("prompt")
        .and_then(|v| v.as_str())
        .context("missing `prompt`")?;
    let model_alias = args
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("deepseek");
    let use_worktree = args
        .get("worktree")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let max_turns = args
        .get("max_turns")
        .and_then(|v| v.as_u64())
        .unwrap_or(8)
        .min(16) as usize;

    let (ws, wt_guard) = if use_worktree {
        create_temp_worktree(parent_workspace)?
    } else {
        (parent_workspace.to_path_buf(), None)
    };

    let model = catalog.resolve(model_alias);
    let mut sub = AgentSession::new(
        ws.clone(),
        client,
        model.clone(),
        "low".to_string(),
        if mode == AutoMode::Plan {
            AutoMode::Plan
        } else {
            AutoMode::Auto
        },
        allow_workspace_writes,
    )
    .with_worker(worker, 1500, 1500, 32_768, false);
    sub.max_turns = max_turns;
    sub.catalog = Some(catalog);

    let (tx, mut rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(ev) = rx.recv().await {
            if let AgentEvent::AskApproval { reply, .. } = ev {
                let _ = reply.send(false);
            }
        }
    });

    let answer = sub
        .run_turn(prompt, &tx, Arc::new(AtomicBool::new(false)))
        .await?;

    let wt_note = if let Some(ref g) = wt_guard {
        format!("\n[worktree kept at: {}]", g.path.display())
    } else {
        String::new()
    };

    Ok(format!(
        "{answer}\n[subagent model={} cost=${:.5}]{wt_note}",
        model.id,
        sub.meter.total_cost_usd()
    ))
}

struct WorktreeInfo {
    path: PathBuf,
}

fn create_temp_worktree(repo: &Path) -> Result<(PathBuf, Option<WorktreeInfo>)> {
    let id = &uuid::Uuid::new_v4().to_string()[..8];
    let wt_path = repo.join(".isli").join("worktrees").join(id);
    if let Some(p) = wt_path.parent() {
        std::fs::create_dir_all(p)?;
    }
    let out = Command::new("git")
        .args([
            "worktree",
            "add",
            "--detach",
            &wt_path.display().to_string(),
        ])
        .current_dir(repo)
        .output()
        .context("running git worktree add")?;
    if !out.status.success() {
        anyhow::bail!(
            "git worktree add failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok((wt_path.clone(), Some(WorktreeInfo { path: wt_path })))
}
