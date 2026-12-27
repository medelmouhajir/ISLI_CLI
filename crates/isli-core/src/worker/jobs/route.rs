use crate::worker::ollama::{OllamaWorker, WorkerMessage};
use serde::Deserialize;
use serde_json::json;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteTarget {
    LocalOnly,
    Brain,
}

#[derive(Deserialize)]
struct RouteResp {
    route: String,
}

const ROUTE_SYSTEM_PROMPT: &str = "\
Route a developer request:
- \"local_only\": pure code Q&A, finding where something is defined, explaining a file, running tests/git status (no code edits needed).
- \"brain\": any code modification, bug fix, feature implementation, refactor, or complex multi-file reasoning.
Return JSON: {\"route\": \"local_only\" | \"brain\", \"reason\": \"short\"}";

pub async fn classify_route(worker: &OllamaWorker, user_request: &str) -> RouteTarget {
    // Deterministic guard: any request implying code/file changes must go to the Brain.
    let lower = user_request.to_lowercase();
    let edit_verbs = [
        "fix", "edit", "change", "update", "add ", "implement", "refactor", "remove", "delete",
        "write", "create", "raise", "modify", "rename", "patch", "upgrade", "http://", "https://",
        "fetch ", "web ",
    ];
    if edit_verbs.iter().any(|v| lower.contains(v)) {
        return RouteTarget::Brain;
    }

    let schema = json!({
        "type": "object",
        "properties": {
            "route": { "type": "string", "enum": ["local_only", "brain"] },
            "reason": { "type": "string" }
        },
        "required": ["route", "reason"]
    });
    let msgs = vec![
        WorkerMessage {
            role: "system".to_string(),
            content: ROUTE_SYSTEM_PROMPT.to_string(),
            tool_calls: None,
        },
        WorkerMessage {
            role: "user".to_string(),
            content: user_request.to_string(),
            tool_calls: None,
        },
    ];
    match worker.chat(&msgs, None, Some(&schema), Some(false)).await {
        Ok(r) => {
            if let Ok(parsed) = serde_json::from_str::<RouteResp>(&r.content) {
                if parsed.route == "local_only" {
                    return RouteTarget::LocalOnly;
                }
            }
            RouteTarget::Brain
        }
        Err(_) => RouteTarget::Brain,
    }
}
