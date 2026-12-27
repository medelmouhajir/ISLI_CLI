use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::path::Path;

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": { "type": "string", "description": "File path relative to workspace or absolute" },
            "offset": { "type": "integer", "description": "1-based start line (default 1)" },
            "limit": { "type": "integer", "description": "Max lines to read (default 300)" }
        },
        "required": ["path"]
    })
}

pub fn run(workspace: &Path, args: &Value) -> Result<String> {
    let path_str = args
        .get("path")
        .and_then(|v| v.as_str())
        .context("missing `path`")?;
    let offset = args
        .get("offset")
        .and_then(|v| v.as_u64())
        .unwrap_or(1)
        .max(1) as usize;
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(300)
        .min(1000) as usize;

    let path = super::resolve_path(workspace, path_str);
    let content = std::fs::read_to_string(&path)
        .with_context(|| format!("reading {}", path.display()))?;
    let lines: Vec<&str> = content.lines().collect();
    let total = lines.len();
    if total == 0 {
        return Ok(format!("[{} is empty]", path_str));
    }
    let start = (offset - 1).min(total);
    let end = (start + limit).min(total);

    let mut out = format!("# {} (lines {}-{} of {})\n", path_str, start + 1, end, total);
    for (idx, line) in lines[start..end].iter().enumerate() {
        out.push_str(&format!("{:>5} | {}\n", start + idx + 1, line));
    }
    if end < total {
        out.push_str(&format!(
            "[... {} more lines; call read with offset={} to continue]\n",
            total - end,
            end + 1
        ));
    }
    Ok(out)
}
