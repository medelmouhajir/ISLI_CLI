use crate::brain::types::ToolSchema;
use crate::mcp::client::McpRegistry;
use anyhow::{Context, Result};
use serde_json::{json, Value};

pub fn mcp_deferred_schemas() -> Vec<ToolSchema> {
    vec![
        ToolSchema::new(
            "tool_search",
            "Search deferred external MCP tools by keyword to get their server, name, and schema.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Keywords (e.g. 'github issue', 'sql')" }
                },
                "required": ["query"]
            }),
        ),
        ToolSchema::new(
            "mcp_call",
            "Call an external MCP tool discovered via tool_search.",
            json!({
                "type": "object",
                "properties": {
                    "server": { "type": "string" },
                    "tool": { "type": "string" },
                    "arguments": { "type": "object" }
                },
                "required": ["server", "tool"]
            }),
        ),
    ]
}

pub fn run_search(registry: &McpRegistry, args: &Value) -> Result<String> {
    let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
    let hits = registry.search(q, 5);
    if hits.is_empty() {
        return Ok("No matching MCP tools.".to_string());
    }
    Ok(serde_json::to_string_pretty(&hits)?)
}

pub async fn run_call(registry: &McpRegistry, args: &Value) -> Result<String> {
    let server = args
        .get("server")
        .and_then(|v| v.as_str())
        .context("missing `server`")?;
    let tool = args
        .get("tool")
        .and_then(|v| v.as_str())
        .context("missing `tool`")?;
    let tool_args = args.get("arguments").cloned().unwrap_or_else(|| json!({}));
    registry.call_tool(server, tool, tool_args).await
}
