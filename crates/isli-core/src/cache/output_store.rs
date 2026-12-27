use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// L3 raw tool-output store under `.isli/cache/outputs/`.
/// Compressed tool outputs keep an `output_id` so the Brain can fetch exact lines
/// via `read_output(id, offset, limit)` if needed.
pub struct OutputStore {
    dir: PathBuf,
}

impl OutputStore {
    pub fn new(workspace: &Path) -> Self {
        Self {
            dir: workspace.join(".isli").join("cache").join("outputs"),
        }
    }

    pub fn save(&self, raw: &str) -> Result<String> {
        std::fs::create_dir_all(&self.dir)
            .with_context(|| format!("creating {}", self.dir.display()))?;
        let hash = blake3::hash(raw.as_bytes()).to_hex();
        let id = hash[..12].to_string();
        let file = self.dir.join(format!("{id}.txt"));
        if !file.exists() {
            std::fs::write(&file, raw)
                .with_context(|| format!("writing {}", file.display()))?;
        }
        Ok(id)
    }

    pub fn read_range(&self, id: &str, offset: usize, limit: usize) -> Result<String> {
        let clean: String = id.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        let file = self.dir.join(format!("{clean}.txt"));
        let content = std::fs::read_to_string(&file)
            .with_context(|| format!("output `{clean}` not found"))?;
        let lines: Vec<&str> = content.lines().collect();
        let total = lines.len();
        let start = offset.saturating_sub(1).min(total);
        let end = (start + limit).min(total);
        let mut out = format!("# output:{clean} (lines {}-{} of {})\n", start + 1, end, total);
        for (idx, line) in lines[start..end].iter().enumerate() {
            out.push_str(&format!("{:>5} | {}\n", start + idx + 1, line));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn saves_and_reads_range() {
        let dir = tempdir().unwrap();
        let store = OutputStore::new(dir.path());
        let id = store.save("line1\nline2\nline3\nline4\n").unwrap();
        let slice = store.read_range(&id, 2, 2).unwrap();
        assert!(slice.contains("line2"));
        assert!(slice.contains("line3"));
        assert!(!slice.contains("line4"));
    }
}
