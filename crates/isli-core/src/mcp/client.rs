use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

#[derive(Debug, Clone, Deserialize)]
pub struct McpConfigFile {
    #[serde(default, rename = "mcpServers")]
    pub mcp_servers: HashMap<String, McpServerConfig>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct McpServerConfig {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolInfo {
    pub server: String,
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

struct McpConn {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: AtomicU64,
}

impl McpConn {
    async fn start(cfg: &McpServerConfig, workspace: &Path) -> Result<Self> {
        let mut cmd = Command::new(&cfg.command);
        cmd.args(&cfg.args)
            .envs(&cfg.env)
            .current_dir(workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd
            .spawn()
            .with_context(|| format!("spawning MCP server `{}`", cfg.command))?;
        let stdin = child.stdin.take().context("missing stdin")?;
        let stdout = BufReader::new(child.stdout.take().context("missing stdout")?);
        let mut conn = Self {
            _child: child,
            stdin,
            stdout,
            next_id: AtomicU64::new(1),
        };
        let _ = conn
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": { "name": "isli", "version": "0.1.0" }
                }),
            )
            .await?;
        conn.notify("notifications/initialized", json!({})).await?;
        Ok(conn)
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        let msg = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        let line = format!("{}\n", serde_json::to_string(&msg)?);
        self.stdin.write_all(line.as_bytes()).await?;
        self.stdin.flush().await?;
        Ok(())
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let line = format!("{}\n", serde_json::to_string(&msg)?);
        self.stdin.write_all(line.as_bytes()).await?;
        self.stdin.flush().await?;

        let mut buf = String::new();
        loop {
            buf.clear();
            let n = tokio::time::timeout(
                std::time::Duration::from_secs(20),
                self.stdout.read_line(&mut buf),
            )
            .await
            .context("MCP server timeout")??;
            if n == 0 {
                return Err(anyhow!("MCP server closed stdout"));
            }
            let Ok(v) = serde_json::from_str::<Value>(buf.trim()) else {
                continue;
            };
            if v.get("id").and_then(|x| x.as_u64()) == Some(id) {
                if let Some(err) = v.get("error") {
                    return Err(anyhow!("MCP error: {err}"));
                }
                return Ok(v.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }
}

/// Deferred-loading MCP registry: connects to `.mcp.json` / `.isli/mcp.json` servers,
/// indexes all tool schemas locally, and exposes only `tool_search` + `mcp_call` to the Brain.
pub struct McpRegistry {
    servers: HashMap<String, Mutex<McpConn>>,
    tools: Vec<McpToolInfo>,
}

impl McpRegistry {
    pub fn empty() -> Self {
        Self {
            servers: HashMap::new(),
            tools: Vec::new(),
        }
    }

    pub async fn load_from_workspace(workspace: &Path) -> Self {
        let candidates = [
            workspace.join(".mcp.json"),
            workspace.join(".isli").join("mcp.json"),
        ];
        let Some(cfg_path) = candidates.into_iter().find(|p| p.is_file()) else {
            return Self::empty();
        };
        let Ok(raw) = std::fs::read_to_string(&cfg_path) else {
            return Self::empty();
        };
        let Ok(parsed) = serde_json::from_str::<McpConfigFile>(&raw) else {
            return Self::empty();
        };

        let mut servers = HashMap::new();
        let mut tools = Vec::new();
        for (srv_name, srv_cfg) in parsed.mcp_servers {
            if let Ok(mut conn) = McpConn::start(&srv_cfg, workspace).await {
                if let Ok(res) = conn.request("tools/list", json!({})).await {
                    if let Some(arr) = res.get("tools").and_then(|t| t.as_array()) {
                        for t in arr {
                            let name = t.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            let desc = t
                                .get("description")
                                .and_then(|x| x.as_str())
                                .unwrap_or("")
                                .to_string();
                            let schema = t
                                .get("inputSchema")
                                .cloned()
                                .unwrap_or_else(|| json!({"type":"object"}));
                            if !name.is_empty() {
                                tools.push(McpToolInfo {
                                    server: srv_name.clone(),
                                    name,
                                    description: desc,
                                    input_schema: schema,
                                });
                            }
                        }
                    }
                }
                servers.insert(srv_name, Mutex::new(conn));
            }
        }
        Self { servers, tools }
    }

    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    pub fn tool_count(&self) -> usize {
        self.tools.len()
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<McpToolInfo> {
        let terms: Vec<String> = query
            .to_lowercase()
            .split_whitespace()
            .map(|s| s.to_string())
            .collect();
        let mut scored: Vec<(usize, &McpToolInfo)> = self
            .tools
            .iter()
            .filter_map(|t| {
                if terms.is_empty() {
                    return Some((1, t));
                }
                let hay = format!("{} {} {}", t.server, t.name, t.description).to_lowercase();
                let score = terms.iter().filter(|term| hay.contains(term.as_str())).count();
                if score > 0 {
                    Some((score, t))
                } else {
                    None
                }
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0));
        scored.into_iter().take(limit).map(|(_, t)| t.clone()).collect()
    }

    pub async fn call_tool(&self, server: &str, tool: &str, arguments: Value) -> Result<String> {
        let conn_mtx = self
            .servers
            .get(server)
            .with_context(|| format!("unknown MCP server `{server}`"))?;
        let mut conn = conn_mtx.lock().await;
        let res = conn
            .request(
                "tools/call",
                json!({ "name": tool, "arguments": arguments }),
            )
            .await?;
        if let Some(arr) = res.get("content").and_then(|c| c.as_array()) {
            let texts: Vec<String> = arr
                .iter()
                .filter_map(|item| item.get("text").and_then(|t| t.as_str()).map(|s| s.to_string()))
                .collect();
            if !texts.is_empty() {
                return Ok(texts.join("\n"));
            }
        }
        Ok(serde_json::to_string_pretty(&res)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_deferred_mcp_tools_by_keyword() {
        let reg = McpRegistry {
            servers: HashMap::new(),
            tools: vec![
                McpToolInfo {
                    server: "github".into(),
                    name: "create_issue".into(),
                    description: "Create a GitHub issue".into(),
                    input_schema: json!({"type":"object"}),
                },
                McpToolInfo {
                    server: "postgres".into(),
                    name: "query_sql".into(),
                    description: "Run read-only SQL query".into(),
                    input_schema: json!({"type":"object"}),
                },
            ],
        };
        let hits = reg.search("github issue", 5);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "create_issue");
    }
}
