use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use similar::TextDiff;
use std::path::Path;

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": { "type": "string", "description": "File path to edit" },
            "old_text": { "type": "string", "description": "Exact existing snippet to replace" },
            "new_text": { "type": "string", "description": "Replacement snippet" }
        },
        "required": ["path", "old_text", "new_text"]
    })
}

pub fn run(workspace: &Path, args: &Value) -> Result<String> {
    let path_str = args
        .get("path")
        .and_then(|v| v.as_str())
        .context("missing `path`")?;
    let old_text = args
        .get("old_text")
        .and_then(|v| v.as_str())
        .context("missing `old_text`")?;
    let new_text = args
        .get("new_text")
        .and_then(|v| v.as_str())
        .context("missing `new_text`")?;

    let path = super::resolve_path(workspace, path_str);
    let content = std::fs::read_to_string(&path)
        .with_context(|| format!("reading {}", path.display()))?;

    let updated = apply_edit(&content, old_text, new_text)?;
    std::fs::write(&path, &updated).with_context(|| format!("writing {}", path.display()))?;

    let diff = TextDiff::from_lines(&content, &updated);
    let mut diff_out = format!("Edited {path_str}:\n");
    for change in diff.unified_diff().context_radius(2).iter_hunks() {
        diff_out.push_str(&change.to_string());
    }
    Ok(diff_out)
}

pub fn apply_edit(content: &str, old_text: &str, new_text: &str) -> Result<String> {
    if old_text.is_empty() {
        bail!("old_text must not be empty");
    }
    let count = content.matches(old_text).count();
    if count == 1 {
        return Ok(content.replacen(old_text, new_text, 1));
    }
    if count > 1 {
        bail!("old_text matched {count} times; include more surrounding lines to make it unique");
    }

    // Fallback: line-trimmed fuzzy match (handles minor indentation/CRLF differences).
    let norm_content = content.replace("\r\n", "\n");
    let norm_old = old_text.replace("\r\n", "\n");
    let content_lines: Vec<&str> = norm_content.lines().collect();
    let old_lines: Vec<&str> = norm_old.lines().collect();
    if old_lines.is_empty() || old_lines.len() > content_lines.len() {
        bail!("old_text not found in file");
    }

    let mut matches = Vec::new();
    for i in 0..=content_lines.len() - old_lines.len() {
        let all_match = old_lines
            .iter()
            .enumerate()
            .all(|(j, ol)| content_lines[i + j].trim() == ol.trim());
        if all_match {
            matches.push(i);
        }
    }
    if matches.len() == 1 {
        let idx = matches[0];
        let mut out_lines: Vec<String> = content_lines[..idx]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        out_lines.extend(new_text.replace("\r\n", "\n").lines().map(|s| s.to_string()));
        out_lines.extend(
            content_lines[idx + old_lines.len()..]
                .iter()
                .map(|s| (*s).to_string()),
        );
        let mut joined = out_lines.join("\n");
        if norm_content.ends_with('\n') {
            joined.push('\n');
        }
        return Ok(joined);
    }
    if matches.len() > 1 {
        bail!(
            "fuzzy match found {} occurrences; include more context",
            matches.len()
        );
    }
    bail!("old_text not found in file")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_matches_indentation_diff() {
        let src = "fn main() {\n    let x = 1;\n    let y = 2;\n}\n";
        let res = apply_edit(src, "let x = 1;\nlet y = 2;", "    let x = 10;\n    let y = 20;").unwrap();
        assert!(res.contains("let x = 10;"));
    }
}
