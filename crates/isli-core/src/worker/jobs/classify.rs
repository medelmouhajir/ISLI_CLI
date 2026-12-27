use crate::tools::policy::PolicyDecision;
use crate::worker::ollama::{OllamaWorker, WorkerMessage};
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
struct ClassifyResp {
    decision: String,
    reason: String,
}

const CLASSIFY_SYSTEM_PROMPT: &str = "\
You are a shell command safety classifier for a coding agent inside a local git workspace.
- \"allow\": normal dev/test/build/read commands (git status, cargo test, npm test, ls, rg, etc.).
- \"ask\": installs, network downloads, file deletions, git push/reset, or unclear side effects.
- \"deny\": destructive system commands.
Return JSON: {\"decision\": \"allow\" | \"ask\" | \"deny\", \"reason\": \"short\"}";

pub async fn classify_bash_command(worker: &OllamaWorker, command: &str) -> PolicyDecision {
    let schema = json!({
        "type": "object",
        "properties": {
            "decision": { "type": "string", "enum": ["allow", "ask", "deny"] },
            "reason": { "type": "string" }
        },
        "required": ["decision", "reason"]
    });
    let msgs = vec![
        WorkerMessage {
            role: "system".to_string(),
            content: CLASSIFY_SYSTEM_PROMPT.to_string(),
            tool_calls: None,
        },
        WorkerMessage {
            role: "user".to_string(),
            content: format!("Command: {command}"),
            tool_calls: None,
        },
    ];
    match worker.chat(&msgs, None, Some(&schema), Some(false)).await {
        Ok(r) => match serde_json::from_str::<ClassifyResp>(&r.content) {
            Ok(c) if c.decision == "allow" => PolicyDecision::Allow,
            Ok(c) if c.decision == "deny" => PolicyDecision::Deny(c.reason),
            Ok(c) => PolicyDecision::Ask(c.reason),
            Err(_) => PolicyDecision::Ask(format!("Run shell command: `{command}`?")),
        },
        Err(_) => PolicyDecision::Ask(format!("Run shell command: `{command}`?")),
    }
}
