use crate::brain::types::{ChatMessage, Role};
use crate::worker::ollama::{OllamaWorker, WorkerMessage};

const COMPACT_SYSTEM_PROMPT: &str = "\
You compact an older coding-agent conversation block into a concise handoff summary.
Preserve:
- User goal and constraints
- Key decisions and findings (with exact file paths & symbol names)
- Files already edited or created
- Remaining open TODOs or failing tests
Be terse and factual. Output plain markdown bullets.";

pub async fn summarize_block(
    worker: Option<&OllamaWorker>,
    prior_summary: Option<&str>,
    messages: &[ChatMessage],
    max_input_chars: usize,
) -> String {
    let mut transcript = String::new();
    if let Some(prev) = prior_summary {
        transcript.push_str("## Previous Summary\n");
        transcript.push_str(prev);
        transcript.push_str("\n\n## Newer Messages\n");
    }
    for m in messages {
        let role = match m.role {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        };
        let body = m.content.as_deref().unwrap_or("");
        let clipped: String = body.chars().take(1200).collect();
        if !clipped.is_empty() {
            transcript.push_str(&format!("[{role}]: {clipped}\n"));
        }
        if let Some(tcs) = &m.tool_calls {
            let names: Vec<&str> = tcs.iter().map(|t| t.function.name.as_str()).collect();
            transcript.push_str(&format!("[assistant tool_calls]: {}\n", names.join(", ")));
        }
        if transcript.len() >= max_input_chars {
            break;
        }
    }

    if let Some(w) = worker {
        let msgs = vec![
            WorkerMessage {
                role: "system".to_string(),
                content: COMPACT_SYSTEM_PROMPT.to_string(),
                tool_calls: None,
            },
            WorkerMessage {
                role: "user".to_string(),
                content: transcript.clone(),
                tool_calls: None,
            },
        ];
        if let Ok(reply) = w.chat(&msgs, None, None, Some(false)).await {
            if !reply.content.trim().is_empty() {
                return reply.content.trim().to_string();
            }
        }
    }

    // Deterministic fallback if Worker is unavailable.
    let lines: Vec<&str> = transcript.lines().take(25).collect();
    format!("Compacted {} messages:\n{}", messages.len(), lines.join("\n"))
}
