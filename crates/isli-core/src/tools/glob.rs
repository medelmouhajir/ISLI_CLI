use anyhow::{Context, Result};
use ignore::WalkBuilder;
use serde_json::{json, Value};
use std::path::Path;

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "pattern": { "type": "string", "description": "Substring or wildcard (*, ?) to match relative paths" },
            "max_results": { "type": "integer", "description": "Max files (default 100)" }
        },
        "required": ["pattern"]
    })
}

pub fn run(workspace: &Path, args: &Value) -> Result<String> {
    let pattern = args
        .get("pattern")
        .and_then(|v| v.as_str())
        .context("missing `pattern`")?;
    let max_results = args
        .get("max_results")
        .and_then(|v| v.as_u64())
        .unwrap_or(100)
        .min(500) as usize;

    let mut files = Vec::new();
    for entry in WalkBuilder::new(workspace).build().flatten() {
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let rel = entry
            .path()
            .strip_prefix(workspace)
            .unwrap_or(entry.path())
            .to_string_lossy()
            .replace('\\', "/");
        if simple_glob_match(pattern, &rel) {
            files.push(rel);
            if files.len() >= max_results {
                break;
            }
        }
    }
    if files.is_empty() {
        Ok("No matching files.".to_string())
    } else {
        Ok(files.join("\n"))
    }
}

fn simple_glob_match(pat: &str, text: &str) -> bool {
    if !pat.contains('*') && !pat.contains('?') {
        return text.contains(pat);
    }
    let pat_chars: Vec<char> = pat.chars().collect();
    let text_chars: Vec<char> = text.chars().collect();
    glob_dp(&pat_chars, &text_chars)
}

fn glob_dp(p: &[char], t: &[char]) -> bool {
    let (m, n) = (p.len(), t.len());
    let mut dp = vec![vec![false; n + 1]; m + 1];
    dp[0][0] = true;
    for i in 1..=m {
        if p[i - 1] == '*' {
            dp[i][0] = dp[i - 1][0];
        }
    }
    for i in 1..=m {
        for j in 1..=n {
            if p[i - 1] == '*' {
                dp[i][j] = dp[i - 1][j] || dp[i][j - 1];
            } else if p[i - 1] == '?' || p[i - 1] == t[j - 1] {
                dp[i][j] = dp[i - 1][j - 1];
            }
        }
    }
    dp[m][n]
}
