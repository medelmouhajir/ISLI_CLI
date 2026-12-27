use crate::brain::types::{ChatMessage, Role};
use crate::worker::jobs::compact::summarize_block;
use crate::worker::ollama::OllamaWorker;

pub struct CompactOutcome {
    pub new_history: Vec<ChatMessage>,
    pub compacted_count: usize,
    pub kept_count: usize,
}

/// Compact older messages into a single rolling summary while keeping the most recent
/// `min_keep` messages verbatim (and never splitting an assistant `tool_calls` message
/// from its following `tool` result messages).
pub async fn compact_history(
    history: &[ChatMessage],
    min_keep: usize,
    worker: Option<&OllamaWorker>,
    max_input_chars: usize,
) -> Option<CompactOutcome> {
    if history.len() <= min_keep + 1 {
        return None;
    }

    let mut split_idx = history.len().saturating_sub(min_keep);
    // Advance/retreat split_idx so we don't start the kept tail on a Role::Tool message.
    while split_idx > 0 && history[split_idx].role == Role::Tool {
        split_idx -= 1;
    }
    if split_idx == 0 {
        return None;
    }

    let (old_part, recent_part) = history.split_at(split_idx);
    let prior_summary = old_part
        .first()
        .and_then(|m| m.content.as_deref())
        .filter(|c| c.starts_with("<compacted_summary>"));
    let to_summarize = if prior_summary.is_some() {
        &old_part[1..]
    } else {
        old_part
    };

    let summary = summarize_block(worker, prior_summary, to_summarize, max_input_chars).await;
    let mut new_history = Vec::with_capacity(1 + recent_part.len());
    new_history.push(ChatMessage::user(format!(
        "<compacted_summary>\n{summary}\n</compacted_summary>"
    )));
    new_history.extend(recent_part.iter().cloned());

    Some(CompactOutcome {
        new_history,
        compacted_count: old_part.len(),
        kept_count: recent_part.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn never_splits_tool_call_from_tool_result() {
        let mut hist = vec![
            ChatMessage::user("first"),
            ChatMessage::user("second"),
            ChatMessage {
                role: Role::Assistant,
                content: None,
                tool_calls: Some(vec![]),
                tool_call_id: None,
                reasoning: None,
                reasoning_details: None,
            },
            ChatMessage::tool_result("c1", "ok"),
        ];
        hist.push(ChatMessage::user("latest"));
        let res = compact_history(&hist, 2, None, 8000).await.unwrap();
        assert_ne!(res.new_history[1].role, Role::Tool);
    }
}
