use crate::cache::output_store::OutputStore;
use crate::worker::ollama::{OllamaWorker, WorkerMessage};
use anyhow::{Context, Result};
use reqwest::Client;
use serde_json::{json, Value};
use std::time::Duration;

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "url": { "type": "string", "description": "HTTP/HTTPS URL to fetch" },
            "extract": { "type": "string", "description": "Optional question/topic to extract from the page" }
        },
        "required": ["url"]
    })
}

pub async fn run(
    http: &Client,
    args: &Value,
    store: &OutputStore,
    worker: Option<&OllamaWorker>,
) -> Result<String> {
    let url = args
        .get("url")
        .and_then(|v| v.as_str())
        .context("missing `url`")?;
    if !url.starts_with("http://") && !url.starts_with("https://") {
        anyhow::bail!("url must start with http:// or https://");
    }

    let resp = tokio::time::timeout(
        Duration::from_secs(20),
        http.get(url)
            .header("User-Agent", "ISLI-CLI/0.1")
            .send(),
    )
    .await
    .context("web_fetch timeout")??
    .error_for_status()?;

    let raw_body = resp.text().await?;
    let text = strip_html(&raw_body);
    let output_id = store.save(&text).ok();

    let clipped: String = text.chars().take(24_000).collect();
    let extract_hint = args
        .get("extract")
        .and_then(|v| v.as_str())
        .unwrap_or("Summarize the main technical facts, APIs, and code examples.");

    if let Some(w) = worker {
        let msgs = vec![
            WorkerMessage {
                role: "system".to_string(),
                content: "Extract concise technical facts from this web page. Cite exact names, flags, or snippets. No fluff.".to_string(),
                tool_calls: None,
            },
            WorkerMessage {
                role: "user".to_string(),
                content: format!("URL: {url}\nFocus: {extract_hint}\n\n{clipped}"),
                tool_calls: None,
            },
        ];
        if let Ok(reply) = w.chat(&msgs, None, None, Some(false)).await {
            if !reply.content.trim().is_empty() {
                let id_note = output_id
                    .map(|id| format!("\n[full text saved: read_output(id=\"{id}\")]"))
                    .unwrap_or_default();
                return Ok(format!("{}{}", reply.content.trim(), id_note));
            }
        }
    }

    let fallback: String = text.chars().take(4000).collect();
    let id_note = output_id
        .map(|id| format!("\n[full text saved: read_output(id=\"{id}\")]"))
        .unwrap_or_default();
    Ok(format!("{fallback}{id_note}"))
}

pub fn strip_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut in_tag = false;
    let mut skip_block = false;
    let lower = html.to_lowercase();
    let bytes = html.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if lower[i..].starts_with("<script") || lower[i..].starts_with("<style") {
            skip_block = true;
        } else if lower[i..].starts_with("</script>") || lower[i..].starts_with("</style>") {
            skip_block = false;
        }
        let ch = html[i..].chars().next().unwrap();
        if ch == '<' {
            in_tag = true;
        } else if ch == '>' {
            in_tag = false;
            if !skip_block {
                out.push(' ');
            }
        } else if !in_tag && !skip_block {
            out.push(ch);
        }
        i += ch.len_utf8();
    }

    // Collapse excessive blank lines/spaces.
    out.lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_html_scripts_and_tags() {
        let html = "<html><head><style>body{}</style></head><body><h1>Title</h1><script>evil()</script><p>Hello</p></body></html>";
        let txt = strip_html(html);
        assert!(txt.contains("Title"));
        assert!(txt.contains("Hello"));
        assert!(!txt.contains("evil"));
    }
}
