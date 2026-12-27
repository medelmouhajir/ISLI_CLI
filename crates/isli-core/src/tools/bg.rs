use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::process::{Child, Command};

pub struct BgEntry {
    pub id: String,
    pub command: String,
    pub log_path: PathBuf,
    pub child: Child,
}

#[derive(Default)]
pub struct BgManager {
    tasks: HashMap<String, BgEntry>,
    next_seq: usize,
}

impl BgManager {
    pub fn spawn(&mut self, workspace: &Path, command: &str) -> Result<(String, PathBuf)> {
        self.next_seq += 1;
        let id = format!("bg-{}", self.next_seq);
        let dir = workspace.join(".isli").join("bg");
        std::fs::create_dir_all(&dir)?;
        let log_path = dir.join(format!("{id}.log"));
        let stdout_f = File::create(&log_path)?;
        let stderr_f = stdout_f.try_clone()?;

        let mut cmd = if cfg!(windows) {
            let mut c = Command::new("powershell");
            c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", command]);
            c
        };
        cmd.current_dir(workspace)
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout_f))
            .stderr(Stdio::from(stderr_f));

        let child = cmd.spawn().with_context(|| format!("spawning `{command}`"))?;
        self.tasks.insert(
            id.clone(),
            BgEntry {
                id: id.clone(),
                command: command.to_string(),
                log_path: log_path.clone(),
                child,
            },
        );
        Ok((id, log_path))
    }

    pub fn list(&mut self) -> String {
        if self.tasks.is_empty() {
            return "No background tasks.".to_string();
        }
        let mut lines = Vec::new();
        for (id, entry) in &mut self.tasks {
            let state = match entry.child.try_wait() {
                Ok(Some(st)) => format!("exited({st})"),
                Ok(None) => "running".to_string(),
                Err(e) => format!("err({e})"),
            };
            lines.push(format!("{id} [{state}] `{}` -> {}", entry.command, entry.log_path.display()));
        }
        lines.sort();
        lines.join("\n")
    }

    pub fn status(&mut self, id: &str, tail_lines: usize) -> Result<String> {
        let entry = self
            .tasks
            .get_mut(id)
            .with_context(|| format!("unknown background task `{id}`"))?;
        let state = match entry.child.try_wait() {
            Ok(Some(st)) => format!("exited({st})"),
            Ok(None) => "running".to_string(),
            Err(e) => format!("err({e})"),
        };
        let raw = std::fs::read_to_string(&entry.log_path).unwrap_or_default();
        let all: Vec<&str> = raw.lines().collect();
        let start = all.len().saturating_sub(tail_lines);
        Ok(format!(
            "{id} [{state}]\n--- last {} lines ---\n{}",
            all.len() - start,
            all[start..].join("\n")
        ))
    }

    pub fn kill(&mut self, id: &str) -> Result<String> {
        let entry = self
            .tasks
            .get_mut(id)
            .with_context(|| format!("unknown background task `{id}`"))?;
        let _ = entry.child.start_kill();
        Ok(format!("Killed `{id}`."))
    }
}

pub fn run_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "command": { "type": "string", "description": "Long-running shell command to run in background" }
        },
        "required": ["command"]
    })
}

pub fn manage_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["list", "status", "kill"] },
            "id": { "type": "string", "description": "Task ID (for status/kill)" },
            "tail": { "type": "integer", "description": "Log lines to show (default 30)" }
        },
        "required": ["action"]
    })
}

pub fn exec_run(mgr: &Arc<Mutex<BgManager>>, workspace: &Path, args: &Value) -> Result<String> {
    let cmd = args
        .get("command")
        .and_then(|v| v.as_str())
        .context("missing `command`")?;
    let (id, log_path) = mgr.lock().unwrap().spawn(workspace, cmd)?;
    Ok(format!("Started background task `{id}` (log: {})", log_path.display()))
}

pub fn exec_manage(mgr: &Arc<Mutex<BgManager>>, args: &Value) -> Result<String> {
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .context("missing `action`")?;
    let mut guard = mgr.lock().unwrap();
    match action {
        "list" => Ok(guard.list()),
        "status" => {
            let id = args.get("id").and_then(|v| v.as_str()).context("missing `id`")?;
            let tail = args.get("tail").and_then(|v| v.as_u64()).unwrap_or(30) as usize;
            guard.status(id, tail)
        }
        "kill" => {
            let id = args.get("id").and_then(|v| v.as_str()).context("missing `id`")?;
            guard.kill(id)
        }
        other => anyhow::bail!("unknown bg_manage action `{other}`"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn spawns_and_reads_bg_task() {
        let dir = tempdir().unwrap();
        let mgr = Arc::new(Mutex::new(BgManager::default()));
        let out = exec_run(&mgr, dir.path(), &json!({ "command": "echo hello_bg" })).unwrap();
        assert!(out.contains("bg-1"));
        let mut st = String::new();
        for _ in 0..100 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            st = exec_manage(&mgr, &json!({ "action": "status", "id": "bg-1" })).unwrap();
            if st.contains("hello_bg") {
                break;
            }
        }
        assert!(st.contains("hello_bg"), "got: {st}");
    }
}
