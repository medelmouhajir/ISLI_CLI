use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use std::time::Duration;
use tokio::process::Command;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    PreToolUse,
    PostToolUse,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookConfig {
    pub event: HookEvent,
    #[serde(default)]
    pub tool: Option<String>,
    pub command: String,
}

#[derive(Debug, Clone)]
pub struct HookOutcome {
    pub blocked: bool,
    pub output: String,
}

pub async fn run_hooks(
    hooks: &[HookConfig],
    event: HookEvent,
    tool_name: &str,
    args: &Value,
    workspace: &Path,
) -> HookOutcome {
    let matching: Vec<&HookConfig> = hooks
        .iter()
        .filter(|h| {
            h.event == event
                && match &h.tool {
                    None => true,
                    Some(t) if t == "*" => true,
                    Some(t) => t == tool_name,
                }
        })
        .collect();

    if matching.is_empty() {
        return HookOutcome {
            blocked: false,
            output: String::new(),
        };
    }

    let mut notes = Vec::new();
    for h in matching {
        let mut cmd = if cfg!(windows) {
            let mut c = Command::new("powershell");
            c.args(["-NoProfile", "-NonInteractive", "-Command", &h.command]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", &h.command]);
            c
        };
        cmd.current_dir(workspace)
            .env("ISLI_TOOL", tool_name)
            .env("ISLI_TOOL_ARGS", args.to_string());

        match tokio::time::timeout(Duration::from_secs(15), cmd.output()).await {
            Ok(Ok(out)) => {
                let combined = format!(
                    "{}{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
                let trimmed = combined.trim();
                if !out.status.success() {
                    return HookOutcome {
                        blocked: true,
                        output: if trimmed.is_empty() {
                            format!("Hook `{}` exited with {}", h.command, out.status)
                        } else {
                            trimmed.chars().take(500).collect()
                        },
                    };
                }
                if !trimmed.is_empty() {
                    notes.push(format!("[hook `{}`]: {}", h.command, trimmed.chars().take(400).collect::<String>()));
                }
            }
            Ok(Err(e)) => {
                notes.push(format!("[hook `{}` error: {e}]", h.command));
            }
            Err(_) => {
                notes.push(format!("[hook `{}` timed out]", h.command));
            }
        }
    }

    HookOutcome {
        blocked: false,
        output: notes.join("\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    #[tokio::test]
    async fn blocks_on_nonzero_pre_hook() {
        let dir = tempdir().unwrap();
        let hooks = vec![HookConfig {
            event: HookEvent::PreToolUse,
            tool: Some("bash".into()),
            command: if cfg!(windows) {
                "exit 1"
            } else {
                "exit 1"
            }
            .into(),
        }];
        let res = run_hooks(&hooks, HookEvent::PreToolUse, "bash", &json!({}), dir.path()).await;
        assert!(res.blocked);
    }
}
