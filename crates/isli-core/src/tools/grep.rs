use anyhow::{Context, Result};
use grep_regex::RegexMatcher;
use grep_searcher::sinks::UTF8;
use grep_searcher::Searcher;
use ignore::WalkBuilder;
use serde_json::{json, Value};
use std::path::Path;

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "pattern": { "type": "string", "description": "Regex pattern to search" },
            "path": { "type": "string", "description": "Optional subdirectory or file" },
            "max_results": { "type": "integer", "description": "Max matches (default 50)" }
        },
        "required": ["pattern"]
    })
}

pub fn run(workspace: &Path, args: &Value) -> Result<String> {
    let pattern = args
        .get("pattern")
        .and_then(|v| v.as_str())
        .context("missing `pattern`")?;
    let sub = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
    let max_results = args
        .get("max_results")
        .and_then(|v| v.as_u64())
        .unwrap_or(50)
        .min(200) as usize;

    let root = super::resolve_path(workspace, sub);
    let matcher = RegexMatcher::new(pattern).context("invalid regex")?;
    let mut searcher = Searcher::new();
    let mut hits = Vec::new();

    for entry in WalkBuilder::new(&root).build().flatten() {
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let path = entry.path().to_path_buf();
        let rel = path
            .strip_prefix(workspace)
            .unwrap_or(&path)
            .display()
            .to_string();

        let _ = searcher.search_path(
            &matcher,
            &path,
            UTF8(|line_num, line| {
                if hits.len() < max_results {
                    hits.push(format!("{rel}:{line_num}: {}", line.trim_end()));
                    Ok(true)
                } else {
                    Ok(false)
                }
            }),
        );
        if hits.len() >= max_results {
            break;
        }
    }

    if hits.is_empty() {
        Ok("No matches.".to_string())
    } else {
        Ok(hits.join("\n"))
    }
}
