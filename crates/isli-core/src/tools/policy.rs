use crate::config::AutoMode;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyDecision {
    Allow,
    Ask(String),
    Deny(String),
}

const READ_ONLY_TOOLS: &[&str] = &[
    "read",
    "grep",
    "glob",
    "todo",
    "scout",
    "read_output",
    "verify",
    "web_fetch",
    "bg_manage",
    "tool_search",
];

const DANGEROUS_SHELL_PATTERNS: &[&str] = &[
    "rm -rf /",
    "rm -rf ~",
    "remove-item -recurse -force c:\\",
    "format ",
    "mkfs",
    "dd if=",
    "git push --force",
    "git push -f",
    "git reset --hard",
    "curl | sh",
    "iex(",
    "invoke-expression",
];

const SENSITIVE_PATHS: &[&str] = &[".env", ".git/hooks", "id_rsa", "id_ed25519", "credentials"];

pub fn check_tool_policy(
    mode: AutoMode,
    allow_workspace_writes: bool,
    workspace: &Path,
    tool_name: &str,
    args: &serde_json::Value,
) -> PolicyDecision {
    if READ_ONLY_TOOLS.contains(&tool_name) {
        return PolicyDecision::Allow;
    }

    if mode == AutoMode::Plan {
        return PolicyDecision::Deny(format!("Blocked `{tool_name}` in /mode plan (read-only)"));
    }

    match tool_name {
        "write" | "edit" => {
            let path_str = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            if is_sensitive_path(path_str) {
                return PolicyDecision::Ask(format!("Modifying sensitive path `{path_str}`"));
            }
            if !is_inside_workspace(workspace, path_str) {
                return PolicyDecision::Ask(format!(
                    "Path `{path_str}` is outside workspace {}",
                    workspace.display()
                ));
            }
            if mode == AutoMode::Auto && allow_workspace_writes {
                PolicyDecision::Allow
            } else {
                PolicyDecision::Ask(format!("Allow `{tool_name}` on `{path_str}`?"))
            }
        }
        "bash" => {
            let cmd = args.get("command").and_then(|v| v.as_str()).unwrap_or("");
            let lower = cmd.to_lowercase();
            for pat in DANGEROUS_SHELL_PATTERNS {
                if lower.contains(pat) {
                    return PolicyDecision::Ask(format!(
                        "Potentially destructive command matches `{pat}`: {cmd}"
                    ));
                }
            }
            if mode == AutoMode::Auto {
                // Safe read/test/build prefixes are auto-allowed; everything else asks until M3 SLM classifier is wired.
                if is_obviously_safe_command(&lower) {
                    PolicyDecision::Allow
                } else {
                    PolicyDecision::Ask(format!("Run shell command: `{cmd}`?"))
                }
            } else {
                PolicyDecision::Ask(format!("Run shell command: `{cmd}`?"))
            }
        }
        _ => {
            if mode == AutoMode::Auto {
                PolicyDecision::Allow
            } else {
                PolicyDecision::Ask(format!("Allow `{tool_name}`?"))
            }
        }
    }
}

fn is_obviously_safe_command(lower: &str) -> bool {
    let trimmed = lower.trim();
    let safe_prefixes = [
        "cargo test",
        "cargo check",
        "cargo clippy",
        "cargo fmt",
        "cargo build",
        "npm test",
        "npm run test",
        "pytest",
        "git status",
        "git diff",
        "git log",
        "ls",
        "dir",
        "get-childitem",
        "rg ",
    ];
    safe_prefixes.iter().any(|p| trimmed.starts_with(p))
}

fn is_sensitive_path(path_str: &str) -> bool {
    let lower = path_str.replace('\\', "/").to_lowercase();
    SENSITIVE_PATHS.iter().any(|s| lower.contains(s))
}

fn is_inside_workspace(workspace: &Path, target: &str) -> bool {
    let candidate = PathBuf::from(target);
    let resolved = if candidate.is_absolute() {
        candidate
    } else {
        workspace.join(candidate)
    };
    let ws_canon = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());
    // Target might not exist yet (write), so canonicalize its existing ancestor.
    let mut probe = resolved.as_path();
    while !probe.exists() {
        match probe.parent() {
            Some(p) => probe = p,
            None => return false,
        }
    }
    let probe_canon = probe.canonicalize().unwrap_or_else(|_| probe.to_path_buf());
    probe_canon.starts_with(&ws_canon)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn blocks_writes_in_plan_mode() {
        let dir = tempdir().unwrap();
        let d = check_tool_policy(
            AutoMode::Plan,
            true,
            dir.path(),
            "edit",
            &json!({"path": "src/main.rs"}),
        );
        assert!(matches!(d, PolicyDecision::Deny(_)));
    }

    #[test]
    fn prompts_on_dangerous_bash_even_in_auto() {
        let dir = tempdir().unwrap();
        let d = check_tool_policy(
            AutoMode::Auto,
            true,
            dir.path(),
            "bash",
            &json!({"command": "git push --force origin main"}),
        );
        assert!(matches!(d, PolicyDecision::Ask(_)));
    }

    #[test]
    fn allows_cargo_test_in_auto() {
        let dir = tempdir().unwrap();
        let d = check_tool_policy(
            AutoMode::Auto,
            true,
            dir.path(),
            "bash",
            &json!({"command": "cargo test --workspace"}),
        );
        assert_eq!(d, PolicyDecision::Allow);
    }
}
