use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ReadKey {
    path: String,
    offset: usize,
    limit: usize,
}

struct ReadRecord {
    hash: String,
    turn: usize,
}

/// L3 file-read deduplication cache.
/// If the same file slice is requested again and its blake3 hash is unchanged,
/// returns a tiny stub instead of re-sending hundreds of lines into Brain history.
#[derive(Default)]
pub struct FileReadCache {
    seen: HashMap<ReadKey, ReadRecord>,
}

impl FileReadCache {
    pub fn check_or_record(
        &mut self,
        canon_path: &Path,
        offset: usize,
        limit: usize,
        content: &str,
        turn: usize,
    ) -> Option<String> {
        let key = ReadKey {
            path: canon_path.to_string_lossy().to_string(),
            offset,
            limit,
        };
        let hash = blake3::hash(content.as_bytes()).to_hex().to_string();
        if let Some(prev) = self.seen.get(&key) {
            if prev.hash == hash {
                return Some(format!(
                    "[unchanged since turn {} ({} lines); refer to earlier read in conversation]",
                    prev.turn,
                    content.lines().count()
                ));
            }
        }
        self.seen.insert(key, ReadRecord { hash, turn });
        None
    }

    pub fn invalidate_path(&mut self, canon_path: &Path) {
        let prefix = canon_path.to_string_lossy().to_string();
        self.seen.retain(|k, _| k.path != prefix);
    }

    pub fn clear(&mut self) {
        self.seen.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn stubs_unchanged_reread_and_invalidates_on_edit() {
        let mut fc = FileReadCache::default();
        let p = PathBuf::from("src/main.rs");
        assert!(fc.check_or_record(&p, 1, 300, "fn main() {}\n", 1).is_none());
        let stub = fc.check_or_record(&p, 1, 300, "fn main() {}\n", 3);
        assert!(stub.unwrap().contains("unchanged since turn 1"));
        fc.invalidate_path(&p);
        assert!(fc.check_or_record(&p, 1, 300, "fn main() {}\n", 4).is_none());
    }
}
