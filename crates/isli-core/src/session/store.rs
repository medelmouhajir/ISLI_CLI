use crate::brain::types::ChatMessage;
use anyhow::{Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum SessionRecord {
    Meta {
        id: String,
        model: String,
        created_at: String,
    },
    Msg {
        message: ChatMessage,
    },
}

#[derive(Debug, Clone)]
pub struct SessionSummary {
    pub id: String,
    pub model: String,
    pub created_at: String,
    pub preview: String,
}

pub struct SessionStore {
    dir: PathBuf,
    pub session_id: String,
    path: PathBuf,
}

impl SessionStore {
    pub fn create(workspace: &Path, model: &str) -> Result<Self> {
        let dir = workspace.join(".isli").join("sessions");
        std::fs::create_dir_all(&dir)?;
        let ts = Utc::now().format("%Y%m%d-%H%M%S");
        let short = &uuid::Uuid::new_v4().to_string()[..6];
        let session_id = format!("{ts}-{short}");
        let path = dir.join(format!("{session_id}.jsonl"));
        let store = Self {
            dir,
            session_id: session_id.clone(),
            path,
        };
        store.append_record(&SessionRecord::Meta {
            id: session_id,
            model: model.to_string(),
            created_at: Utc::now().to_rfc3339(),
        })?;
        Ok(store)
    }

    pub fn open_existing(workspace: &Path, id: &str) -> Result<(Self, Vec<ChatMessage>)> {
        let dir = workspace.join(".isli").join("sessions");
        let path = if id == "latest" {
            let list = Self::list_recent(workspace)?;
            let first = list.first().context("no saved sessions found")?;
            dir.join(format!("{}.jsonl", first.id))
        } else {
            dir.join(format!("{id}.jsonl"))
        };
        let raw = std::fs::read_to_string(&path)
            .with_context(|| format!("reading session {}", path.display()))?;
        let mut msgs = Vec::new();
        let mut sid = id.to_string();
        for line in raw.lines() {
            if let Ok(rec) = serde_json::from_str::<SessionRecord>(line) {
                match rec {
                    SessionRecord::Meta { id, .. } => sid = id,
                    SessionRecord::Msg { message } => msgs.push(message),
                }
            }
        }
        Ok((
            Self {
                dir,
                session_id: sid,
                path,
            },
            msgs,
        ))
    }

    pub fn append_message(&self, msg: &ChatMessage) -> Result<()> {
        self.append_record(&SessionRecord::Msg {
            message: msg.clone(),
        })
    }

    pub fn list_recent(workspace: &Path) -> Result<Vec<SessionSummary>> {
        let dir = workspace.join(".isli").join("sessions");
        if !dir.exists() {
            return Ok(vec![]);
        }
        let mut items = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            let mut id = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            let mut model = String::new();
            let mut created_at = String::new();
            let mut preview = String::new();
            for line in raw.lines() {
                if let Ok(rec) = serde_json::from_str::<SessionRecord>(line) {
                    match rec {
                        SessionRecord::Meta {
                            id: mid,
                            model: m,
                            created_at: c,
                        } => {
                            id = mid;
                            model = m;
                            created_at = c;
                        }
                        SessionRecord::Msg { message } if preview.is_empty() => {
                            if let Some(c) = message.content {
                                preview = c.lines().last().unwrap_or("").chars().take(60).collect();
                            }
                        }
                        _ => {}
                    }
                }
            }
            items.push(SessionSummary {
                id,
                model,
                created_at,
                preview,
            });
        }
        items.sort_by(|a, b| b.id.cmp(&a.id));
        Ok(items)
    }

    fn append_record(&self, rec: &SessionRecord) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        writeln!(f, "{}", serde_json::to_string(rec)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn saves_and_resumes_jsonl_session() {
        let dir = tempdir().unwrap();
        let store = SessionStore::create(dir.path(), "deepseek").unwrap();
        store.append_message(&ChatMessage::user("hello")).unwrap();
        let (_reopened, msgs) = SessionStore::open_existing(dir.path(), "latest").unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].content.as_deref(), Some("hello"));
    }
}
