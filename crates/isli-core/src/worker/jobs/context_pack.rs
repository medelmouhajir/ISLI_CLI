use crate::tools::read;
use crate::worker::ollama::{OllamaWorker, WorkerMessage};
use serde::Deserialize;
use serde_json::json;
use std::path::Path;

const PACK_SYSTEM_PROMPT: &str = "\
You select the most relevant files for a coding task given a repository symbol map.
Return JSON: {\"files\": [\"path1\", ...]} with at most 3 file paths that should be read first.";

#[derive(Deserialize)]
struct PackPick {
    #[serde(default)]
    files: Vec<String>,
}

/// Build a compact (<~1500 tokens) proactive context pack before Turn 1
/// so the Brain can often edit immediately without spending turns exploring.
pub async fn build_context_pack(
    worker: &OllamaWorker,
    workspace: &Path,
    repo_map: &str,
    user_request: &str,
    max_tokens: usize,
) -> Option<String> {
    if repo_map.trim().is_empty() {
        return None;
    }

    let schema = json!({
        "type": "object",
        "properties": {
            "files": {
                "type": "array",
                "items": { "type": "string" }
            }
        },
        "required": ["files"]
    });

    let msgs = vec![
        WorkerMessage {
            role: "system".to_string(),
            content: PACK_SYSTEM_PROMPT.to_string(),
            tool_calls: None,
        },
        WorkerMessage {
            role: "user".to_string(),
            content: format!("Repo map:\n{repo_map}\n\nTask: {user_request}"),
            tool_calls: None,
        },
    ];

    let reply = worker.chat(&msgs, None, Some(&schema), Some(false)).await.ok()?;
    let pick: PackPick = serde_json::from_str(&reply.content).ok()?;
    if pick.files.is_empty() {
        return None;
    }

    let max_chars = max_tokens * 4;
    let mut pack = String::from("<context_pack note=\"pre-loaded by local SLM\">\n");
    for f in pick.files.into_iter().take(3) {
        if let Ok(content) = read::run(workspace, &json!({ "path": f, "offset": 1, "limit": 120 })) {
            if pack.len() + content.len() > max_chars {
                break;
            }
            pack.push_str(&content);
            pack.push('\n');
        }
    }
    pack.push_str("</context_pack>");
    Some(pack)
}
