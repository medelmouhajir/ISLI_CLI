use ignore::WalkBuilder;
use std::collections::HashMap;
use std::path::Path;

/// Lightweight, incremental repository symbol map capped to a token budget (~1k tokens).
/// Extracts top-level declarations (`fn`, `struct`, `enum`, `trait`, `impl`, `class`, `def`, `function`, `export`)
/// and caches per-file summaries by blake3 hash.
#[derive(Default)]
pub struct RepoMap {
    cache: HashMap<String, (String, Vec<String>)>, // rel_path -> (blake3_hash, symbols)
}

impl RepoMap {
    pub fn build(&mut self, workspace: &Path, max_tokens: usize) -> String {
        let mut entries: Vec<(String, Vec<String>)> = Vec::new();
        for entry in WalkBuilder::new(workspace).build().flatten() {
            if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
                continue;
            }
            let path = entry.path();
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            if !matches!(
                ext,
                "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "go" | "toml" | "md"
            ) {
                continue;
            }
            let rel = path
                .strip_prefix(workspace)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/");

            let Ok(content) = std::fs::read_to_string(path) else {
                continue;
            };
            let hash = blake3::hash(content.as_bytes()).to_hex().to_string();
            let syms = if let Some((prev_hash, prev_syms)) = self.cache.get(&rel) {
                if prev_hash == &hash {
                    prev_syms.clone()
                } else {
                    let s = extract_symbols(&content);
                    self.cache.insert(rel.clone(), (hash, s.clone()));
                    s
                }
            } else {
                let s = extract_symbols(&content);
                self.cache.insert(rel.clone(), (hash, s.clone()));
                s
            };
            entries.push((rel, syms));
            if entries.len() >= 150 {
                break;
            }
        }

        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let max_chars = max_tokens * 4;
        let mut out = String::new();
        for (rel, syms) in entries {
            let line = if syms.is_empty() {
                format!("{rel}\n")
            } else {
                format!("{rel}: {}\n", syms.join(", "))
            };
            if out.len() + line.len() > max_chars {
                out.push_str("[... repo map truncated ...]\n");
                break;
            }
            out.push_str(&line);
        }
        out
    }
}

fn extract_symbols(content: &str) -> Vec<String> {
    let mut syms = Vec::new();
    for (idx, line) in content.lines().enumerate() {
        let t = line.trim_start();
        let is_decl = t.starts_with("pub fn ")
            || t.starts_with("pub async fn ")
            || t.starts_with("fn ")
            || t.starts_with("pub struct ")
            || t.starts_with("struct ")
            || t.starts_with("pub enum ")
            || t.starts_with("pub trait ")
            || t.starts_with("impl ")
            || t.starts_with("pub const ")
            || t.starts_with("export function ")
            || t.starts_with("export class ")
            || t.starts_with("def ")
            || t.starts_with("class ");
        if is_decl {
            let sig = t.split('{').next().unwrap_or(t).trim();
            syms.push(format!("{}@L{}", sig, idx + 1));
            if syms.len() >= 12 {
                break;
            }
        }
    }
    syms
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn builds_symbol_map_within_budget() {
        let dir = tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.rs"),
            "pub struct Cache {}\npub fn get_val() {}\n",
        )
        .unwrap();
        let mut rm = RepoMap::default();
        let map = rm.build(dir.path(), 500);
        assert!(map.contains("lib.rs"));
        assert!(map.contains("pub struct Cache"));
        assert!(map.contains("pub fn get_val"));
    }
}
