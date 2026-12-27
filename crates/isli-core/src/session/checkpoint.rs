use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
struct FileBackup {
    path: PathBuf,
    existed: bool,
    original_bytes: Option<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct TurnCheckpoint {
    pub turn: usize,
    pub history_len: usize,
    pub user_preview: String,
    backups: Vec<FileBackup>,
    recorded_paths: HashSet<PathBuf>,
}

/// Per-turn in-memory + optional disk checkpoint manager for `/rewind`.
/// Snapshots the pre-turn state of any file touched by `edit` or `write`.
#[derive(Default)]
pub struct CheckpointManager {
    turns: Vec<TurnCheckpoint>,
    turn_index: HashMap<usize, usize>, // turn_id -> index in `turns`
}

impl CheckpointManager {
    pub fn begin_turn(&mut self, turn: usize, history_len: usize, user_preview: &str) {
        if self.turn_index.contains_key(&turn) {
            return;
        }
        let idx = self.turns.len();
        self.turns.push(TurnCheckpoint {
            turn,
            history_len,
            user_preview: user_preview.lines().next().unwrap_or("").chars().take(60).collect(),
            backups: Vec::new(),
            recorded_paths: HashSet::new(),
        });
        self.turn_index.insert(turn, idx);
    }

    pub fn snapshot_before_modify(&mut self, turn: usize, path: &Path) {
        let Some(&idx) = self.turn_index.get(&turn) else {
            return;
        };
        let cp = &mut self.turns[idx];
        let norm = path.to_path_buf();
        if cp.recorded_paths.contains(&norm) {
            return;
        }
        cp.recorded_paths.insert(norm.clone());
        let (existed, original_bytes) = if path.exists() {
            (true, std::fs::read(path).ok())
        } else {
            (false, None)
        };
        cp.backups.push(FileBackup {
            path: norm,
            existed,
            original_bytes,
        });
    }

    pub fn list(&self) -> Vec<(usize, String, usize)> {
        self.turns
            .iter()
            .map(|t| (t.turn, t.user_preview.clone(), t.backups.len()))
            .collect()
    }

    /// Rewind all file changes from `target_turn` onward and return the `history_len`
    /// to truncate the conversation back to, plus the count of restored/removed files.
    pub fn rewind_to(&mut self, target_turn: usize) -> Result<(usize, usize)> {
        let Some(&start_idx) = self.turn_index.get(&target_turn) else {
            anyhow::bail!("checkpoint for turn {target_turn} not found");
        };
        let target_history_len = self.turns[start_idx].history_len;
        let mut restored = 0usize;

        // Roll back in reverse chronological order so multi-turn edits restore cleanly.
        for cp in self.turns[start_idx..].iter().rev() {
            for b in cp.backups.iter().rev() {
                if b.existed {
                    if let Some(bytes) = &b.original_bytes {
                        if let Some(parent) = b.path.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        std::fs::write(&b.path, bytes)?;
                        restored += 1;
                    }
                } else if b.path.exists() {
                    std::fs::remove_file(&b.path)?;
                    restored += 1;
                }
            }
        }

        self.turns.truncate(start_idx);
        self.turn_index.retain(|t, _| *t < target_turn);
        Ok((target_history_len, restored))
    }

    pub fn latest_turn(&self) -> Option<usize> {
        self.turns.last().map(|t| t.turn)
    }

    pub fn clear(&mut self) {
        self.turns.clear();
        self.turn_index.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn rewinds_modified_and_created_files_in_order() {
        let dir = tempdir().unwrap();
        let f1 = dir.path().join("a.txt");
        let f2 = dir.path().join("b.txt");
        std::fs::write(&f1, "v0").unwrap();

        let mut cm = CheckpointManager::default();
        cm.begin_turn(1, 0, "edit a");
        cm.snapshot_before_modify(1, &f1);
        std::fs::write(&f1, "v1").unwrap();

        cm.begin_turn(2, 4, "create b and edit a");
        cm.snapshot_before_modify(2, &f1);
        cm.snapshot_before_modify(2, &f2);
        std::fs::write(&f1, "v2").unwrap();
        std::fs::write(&f2, "new").unwrap();

        // Rewind to turn 2: f1 -> v1, f2 deleted
        let (hlen, cnt) = cm.rewind_to(2).unwrap();
        assert_eq!(hlen, 4);
        assert_eq!(cnt, 2);
        assert_eq!(std::fs::read_to_string(&f1).unwrap(), "v1");
        assert!(!f2.exists());

        // Rewind to turn 1: f1 -> v0
        let (hlen, cnt) = cm.rewind_to(1).unwrap();
        assert_eq!(hlen, 0);
        assert_eq!(cnt, 1);
        assert_eq!(std::fs::read_to_string(&f1).unwrap(), "v0");
    }
}
