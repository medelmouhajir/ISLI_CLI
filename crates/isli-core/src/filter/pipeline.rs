use crate::cache::output_store::OutputStore;
use crate::filter::rules::{clean_tier0, truncate_head_tail_chars};
use crate::worker::jobs::compress::compress_output;
use crate::worker::ollama::OllamaWorker;

pub struct FilterResult {
    pub text: String,
    pub saved_tokens: u64,
    pub compressed_by_worker: bool,
}

/// Filter and optionally compress a tool result *before* it is appended to Brain history
/// (preserving L1 prefix cache stability).
/// Fresh `read` outputs are never lossy-compressed so `edit` always has exact anchors.
pub async fn filter_tool_output(
    tool_name: &str,
    raw: &str,
    compress_above_tokens: usize,
    job_input_budget_tokens: usize,
    store: &OutputStore,
    worker: Option<&OllamaWorker>,
) -> FilterResult {
    let cleaned = clean_tier0(raw);
    let approx_tokens = cleaned.len() / 4;

    if tool_name == "read" || tool_name == "read_output" || approx_tokens <= compress_above_tokens {
        let saved = (raw.len().saturating_sub(cleaned.len()) / 4) as u64;
        return FilterResult {
            text: cleaned,
            saved_tokens: saved,
            compressed_by_worker: false,
        };
    }

    let output_id = store.save(&cleaned).ok();
    let max_chars = compress_above_tokens * 4;
    let fallback = truncate_head_tail_chars(&cleaned, max_chars);

    let (body, by_worker) = if let Some(w) = worker {
        match compress_output(w, tool_name, &cleaned, job_input_budget_tokens * 4).await {
            Ok((summary, _ms)) if !summary.is_empty() && summary.len() < cleaned.len() => {
                (summary, true)
            }
            _ => (fallback, false),
        }
    } else {
        (fallback, false)
    };

    let final_text = if let Some(id) = output_id {
        format!(
            "{body}\n[compressed from ~{approx_tokens} tokens; call read_output(id=\"{id}\") for exact lines]"
        )
    } else {
        body
    };

    let saved = (raw.len().saturating_sub(final_text.len()) / 4) as u64;
    FilterResult {
        text: final_text,
        saved_tokens: saved,
        compressed_by_worker: by_worker,
    }
}
