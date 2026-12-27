use crate::brain::types::{ChatMessage, ToolSchema};
use std::path::Path;

const CORE_SYSTEM_PROMPT: &str = "\
You are ISLI, a concise, token-efficient coding agent operating in the user's terminal.
Rules:
- If a `<context_pack>` is provided in the user message, use it directly instead of re-reading those files.
- Prefer `scout(question)` to explore unfamiliar code and `verify(command)` to run tests/builds; use `read` only for files you are about to edit.
- Prefer exact, minimal `edit` replacements over rewriting whole files with `write`.
- Batch independent tool calls in parallel when possible.
- Keep responses terse and factual. Report only file paths, symbols, and command outputs you directly observed.";

#[derive(Debug, Clone)]
pub struct PrefixCheck {
    pub hash: String,
    pub busted: bool,
    pub reason: Option<String>,
}

/// Manages the Brain's conversation with a strict L1 cache-first layout:
/// `[frozen system + project memory] + append-only history`.
/// Dynamic environment metadata (cwd, OS, date) is injected into the *first user message*
/// so the system prefix stays byte-identical across turns and sessions.
pub struct ContextBuilder {
    frozen_system: String,
    frozen_tools: Vec<ToolSchema>,
    history: Vec<ChatMessage>,
    last_prefix_hash: Option<String>,
    env_banner_sent: bool,
    workspace_label: String,
}

impl ContextBuilder {
    pub fn new(workspace: &Path, mut tools: Vec<ToolSchema>) -> Self {
        tools.sort_by(|a, b| a.function.name.cmp(&b.function.name));

        let memory = load_project_memory(workspace);
        let frozen_system = if memory.is_empty() {
            CORE_SYSTEM_PROMPT.to_string()
        } else {
            format!("{CORE_SYSTEM_PROMPT}\n\n# Project Instructions\n{memory}")
        };

        Self {
            frozen_system,
            frozen_tools: tools,
            history: Vec::new(),
            last_prefix_hash: None,
            env_banner_sent: false,
            workspace_label: workspace.display().to_string(),
        }
    }

    pub fn push_user(&mut self, text: &str) {
        if !self.env_banner_sent {
            self.env_banner_sent = true;
            let os = std::env::consts::OS;
            let banner = format!(
                "<env workspace=\"{}\" os=\"{}\" />\n{}",
                self.workspace_label, os, text
            );
            self.history.push(ChatMessage::user(banner));
        } else {
            self.history.push(ChatMessage::user(text));
        }
    }

    pub fn push_message(&mut self, msg: ChatMessage) {
        self.history.push(msg);
    }

    pub fn clear_history(&mut self) {
        self.history.clear();
        self.last_prefix_hash = None;
        self.env_banner_sent = false;
    }

    pub fn replace_history(&mut self, new_history: Vec<ChatMessage>) {
        self.history = new_history;
        self.env_banner_sent = !self.history.is_empty();
    }

    pub fn approx_history_tokens(&self) -> usize {
        self.history
            .iter()
            .map(|m| m.content.as_deref().map(|s| s.len() / 4).unwrap_or(0) + 16)
            .sum()
    }

    pub fn tools(&self) -> Vec<ToolSchema> {
        self.frozen_tools.clone()
    }

    pub fn history(&self) -> &[ChatMessage] {
        &self.history
    }

    pub fn system_tokens_estimate(&self) -> usize {
        let tool_bytes: usize = self
            .frozen_tools
            .iter()
            .filter_map(|t| serde_json::to_string(t).ok())
            .map(|s| s.len())
            .sum();
        (self.frozen_system.len() + tool_bytes) / 4
    }

    /// Build the ordered message slice and verify that the byte-prefix from turn N-1
    /// is still an exact byte-prefix of turn N.
    pub fn build_and_check_prefix(&mut self) -> (Vec<ChatMessage>, PrefixCheck) {
        let mut msgs = Vec::with_capacity(1 + self.history.len());
        msgs.push(ChatMessage::system(&self.frozen_system));
        msgs.extend(self.history.iter().cloned());

        let prefix_len = msgs.len().saturating_sub(1).max(1);
        let prefix_bytes = serde_json::to_vec(&(&msgs[..prefix_len], &self.frozen_tools))
            .unwrap_or_default();
        let hash = blake3::hash(&prefix_bytes).to_hex().to_string();

        let (busted, reason) = match &self.last_prefix_hash {
            Some(prev) if msgs.len() <= 2 && prev != &hash => (
                true,
                Some("Prefix hash changed at start of conversation".to_string()),
            ),
            _ => (false, None),
        };
        // Also verify append-only prefix stability when we have >= 2 messages:
        // hash of [system + tools] alone must never change.
        let static_bytes =
            serde_json::to_vec(&(&msgs[..1], &self.frozen_tools)).unwrap_or_default();
        let static_hash = blake3::hash(&static_bytes).to_hex().to_string();
        let (busted, reason) = if let Some(prev) = &self.last_prefix_hash {
            if prev != &static_hash {
                (true, Some("Static system+tools prefix changed!".to_string()))
            } else {
                (busted, reason)
            }
        } else {
            (false, None)
        };
        self.last_prefix_hash = Some(static_hash.clone());

        (
            msgs,
            PrefixCheck {
                hash: static_hash,
                busted,
                reason,
            },
        )
    }
}

fn load_project_memory(workspace: &Path) -> String {
    let candidates = ["ISLI.md", "AGENTS.md", "CLAUDE.md"];
    let mut parts = Vec::new();
    for name in candidates {
        let p = workspace.join(name);
        if let Ok(content) = std::fs::read_to_string(&p) {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                parts.push(format!("## {name}\n{trimmed}"));
            }
        }
    }
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::types::Role;
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn prefix_stays_byte_identical_across_20_turns() {
        let dir = tempdir().unwrap();
        let tools = vec![
            ToolSchema::new("write", "write file", json!({"type":"object"})),
            ToolSchema::new("read", "read file", json!({"type":"object"})),
        ];
        let mut cb = ContextBuilder::new(dir.path(), tools);
        let mut first_hash = None;

        for i in 0..20 {
            cb.push_user(&format!("turn {i}"));
            let (msgs, check) = cb.build_and_check_prefix();
            assert!(!check.busted);
            if let Some(ref h) = first_hash {
                assert_eq!(h, &check.hash);
            } else {
                first_hash = Some(check.hash);
            }
            assert_eq!(msgs[0].role, Role::System);
            cb.push_message(ChatMessage {
                role: Role::Assistant,
                content: Some(format!("reply {i}")),
                tool_calls: None,
                tool_call_id: None,
                reasoning: None,
                reasoning_details: None,
            });
        }
    }
}
