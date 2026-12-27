use crate::filter::rules::clean_tier0;
use crate::tools::bash;
use crate::worker::jobs::compress::compress_output;
use crate::worker::ollama::OllamaWorker;
use anyhow::Result;
use serde_json::json;
use std::path::Path;

/// Run a test/build/lint command and return a compact verification result.
/// If `exit=0`, returns a 1-2 line pass summary; if failing, uses the GPU Worker
/// to extract only the failing tests/errors and file:line locations.
pub async fn run_verify(
    workspace: &Path,
    command: &str,
    worker: Option<&OllamaWorker>,
) -> Result<String> {
    let raw = bash::run(workspace, &json!({ "command": command })).await?;
    let cleaned = clean_tier0(&raw);

    if cleaned.starts_with("exit=0") {
        let summary: Vec<&str> = cleaned
            .lines()
            .filter(|l| {
                l.contains("test result:")
                    || l.contains("passed")
                    || l.contains("Finished")
                    || l.starts_with("exit=0")
            })
            .take(6)
            .collect();
        if summary.len() > 1 {
            return Ok(summary.join("\n"));
        }
        return Ok(format!(
            "PASS ({command})\n{}",
            cleaned.lines().rev().take(5).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n")
        ));
    }

    if let Some(w) = worker {
        if let Ok((compressed, _ms)) = compress_output(w, "verify", &cleaned, 24_000).await {
            if !compressed.is_empty() {
                return Ok(format!("FAIL ({command})\n{compressed}"));
            }
        }
    }

    Ok(cleaned)
}
