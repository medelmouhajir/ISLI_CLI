use crate::tools::{glob, grep, read};
use crate::worker::ollama::{OllamaWorker, WorkerMessage};
use anyhow::Result;
use serde_json::{json, Value};
use std::path::Path;

const SCOUT_SYSTEM_PROMPT: &str = "\
You are a fast local code scout. Use `grep`, `glob`, and `read` to answer the question concisely.
Always cite exact `file:line` evidence and symbol names you directly observed.
Stop calling tools as soon as you have the answer.";

fn worker_tools() -> Vec<Value> {
    vec![
        json!({
            "type": "function",
            "function": {
                "name": "grep",
                "description": "Regex search across workspace files.",
                "parameters": grep::schema()
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "glob",
                "description": "Find files matching a pattern.",
                "parameters": glob::schema()
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "read",
                "description": "Read a file with line numbers.",
                "parameters": read::schema()
            }
        }),
    ]
}

pub async fn run_scout(worker: &OllamaWorker, workspace: &Path, question: &str) -> Result<String> {
    let tools = worker_tools();
    let mut msgs = vec![
        WorkerMessage {
            role: "system".to_string(),
            content: SCOUT_SYSTEM_PROMPT.to_string(),
            tool_calls: None,
        },
        WorkerMessage {
            role: "user".to_string(),
            content: question.to_string(),
            tool_calls: None,
        },
    ];

    for _step in 0..6 {
        let reply = worker.chat(&msgs, Some(&tools), None, Some(false)).await?;
        if reply.tool_calls.is_empty() {
            return Ok(reply.content);
        }

        let tc_json: Vec<Value> = reply
            .tool_calls
            .iter()
            .map(|tc| serde_json::to_value(tc).unwrap_or(Value::Null))
            .collect();
        msgs.push(WorkerMessage {
            role: "assistant".to_string(),
            content: reply.content,
            tool_calls: Some(tc_json),
        });

        for tc in reply.tool_calls {
            let result = match tc.function.name.as_str() {
                "grep" => grep::run(workspace, &tc.function.arguments),
                "glob" => glob::run(workspace, &tc.function.arguments),
                "read" => read::run(workspace, &tc.function.arguments),
                other => Ok(format!("unknown worker tool `{other}`")),
            }
            .unwrap_or_else(|e| format!("error: {e}"));

            // Cap individual worker tool output to keep prefill fast.
            let clipped: String = result.chars().take(6000).collect();
            msgs.push(WorkerMessage {
                role: "tool".to_string(),
                content: clipped,
                tool_calls: None,
            });
        }
    }

    // Final synthesis step without tools.
    msgs.push(WorkerMessage {
        role: "user".to_string(),
        content: "Summarize your findings now with file:line citations.".to_string(),
        tool_calls: None,
    });
    let final_reply = worker.chat(&msgs, None, None, Some(false)).await?;
    Ok(final_reply.content)
}
