use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;
use tokio::process::Command;

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "command": { "type": "string", "description": "Shell command to run in workspace" },
            "timeout_secs": { "type": "integer", "description": "Timeout in seconds (default 60)" }
        },
        "required": ["command"]
    })
}

pub async fn run(workspace: &Path, args: &Value) -> Result<String> {
    let cmd_str = args
        .get("command")
        .and_then(|v| v.as_str())
        .context("missing `command`")?;
    let timeout_secs = args
        .get("timeout_secs")
        .and_then(|v| v.as_u64())
        .unwrap_or(60)
        .min(300);

    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-Command", cmd_str]);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", cmd_str]);
        c
    };
    cmd.current_dir(workspace);

    let output = tokio::time::timeout(Duration::from_secs(timeout_secs), cmd.output())
        .await
        .with_context(|| format!("command timed out after {timeout_secs}s"))??;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let code = output.status.code().unwrap_or(-1);

    let mut combined = String::new();
    if !stdout.is_empty() {
        combined.push_str(&stdout);
    }
    if !stderr.is_empty() {
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str("[stderr]\n");
        combined.push_str(&stderr);
    }

    let truncated = truncate_head_tail(&combined, 120);
    Ok(format!("exit={code}\n{truncated}"))
}

fn truncate_head_tail(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= max_lines {
        return text.to_string();
    }
    let head = max_lines / 3;
    let tail = max_lines - head;
    let omitted = lines.len() - head - tail;
    let mut out = lines[..head].join("\n");
    out.push_str(&format!("\n[... {omitted} lines omitted ...]\n"));
    out.push_str(&lines[lines.len() - tail..].join("\n"));
    out
}
