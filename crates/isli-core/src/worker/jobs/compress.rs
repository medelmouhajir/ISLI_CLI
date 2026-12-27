use crate::worker::ollama::{OllamaWorker, WorkerMessage};
use anyhow::Result;

const COMPRESS_SYSTEM_PROMPT: &str = "\
You are a tool-output compressor for a coding agent.
Compress the tool output into a concise, information-dense summary:
- Preserve all error messages, failing test names, file:line locations, exit codes, and key values.
- Drop repetitive progress lines, passing boilerplate, and formatting noise.
- Output plain text bullets only. No preamble.";

pub async fn compress_output(
    worker: &OllamaWorker,
    tool_name: &str,
    cleaned_output: &str,
    max_input_chars: usize,
) -> Result<(String, u64)> {
    let clipped: String = if cleaned_output.len() > max_input_chars {
        let head = max_input_chars / 3;
        let tail = max_input_chars - head;
        format!(
            "{}\n[... clipped middle ...]\n{}",
            &cleaned_output[..head],
            &cleaned_output[cleaned_output.len() - tail..]
        )
    } else {
        cleaned_output.to_string()
    };

    let msgs = vec![
        WorkerMessage {
            role: "system".to_string(),
            content: COMPRESS_SYSTEM_PROMPT.to_string(),
            tool_calls: None,
        },
        WorkerMessage {
            role: "user".to_string(),
            content: format!("Tool: {tool_name}\n\n{clipped}"),
            tool_calls: None,
        },
    ];
    let reply = worker.chat(&msgs, None, None, Some(false)).await?;
    Ok((reply.content.trim().to_string(), reply.wall_ms))
}
