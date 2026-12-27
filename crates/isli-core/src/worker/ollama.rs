use anyhow::{anyhow, Context, Result};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerMessage {
    pub role: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<Value>>,
}

#[derive(Debug, Clone)]
pub struct WorkerStatus {
    pub reachable: bool,
    pub model: String,
    pub loaded: bool,
    pub size_bytes: u64,
    pub size_vram_bytes: u64,
    pub gpu_percent: f64,
    pub context_length: usize,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerToolCall {
    pub function: WorkerToolCallFn,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerToolCallFn {
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone)]
pub struct WorkerReply {
    pub content: String,
    pub tool_calls: Vec<WorkerToolCall>,
    pub prompt_eval_count: u64,
    pub eval_count: u64,
    pub wall_ms: u64,
}

#[derive(Serialize)]
struct OllamaChatReq<'a> {
    model: &'a str,
    messages: &'a [WorkerMessage],
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<&'a [Value]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<&'a Value>,
    think: bool,
    stream: bool,
    keep_alive: i32,
    options: OllamaOptions,
}

#[derive(Serialize)]
struct OllamaOptions {
    num_ctx: usize,
    temperature: f32,
}

#[derive(Deserialize)]
struct OllamaChatResp {
    message: OllamaRespMsg,
    #[serde(default)]
    prompt_eval_count: u64,
    #[serde(default)]
    eval_count: u64,
}

#[derive(Deserialize)]
struct OllamaRespMsg {
    #[serde(default)]
    content: String,
    #[serde(default)]
    tool_calls: Vec<WorkerToolCall>,
}

#[derive(Deserialize)]
struct PsResponse {
    #[serde(default)]
    models: Vec<PsModel>,
}

#[derive(Deserialize)]
struct PsModel {
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    size_vram: u64,
    #[serde(default)]
    context_length: usize,
}

/// Local GPU Worker client backed by Ollama's native `/api/chat` endpoint.
/// Uses a single-flight mutex so a single consumer GPU never thrashes on concurrent requests,
/// and keeps `num_ctx` + `keep_alive: -1` fixed per session to preserve VRAM residency & KV reuse.
pub struct OllamaWorker {
    client: Client,
    host: String,
    pub model: String,
    pub num_ctx: usize,
    pub think: bool,
    queue: Arc<Mutex<()>>,
}

impl OllamaWorker {
    pub fn new(host: impl Into<String>, model: impl Into<String>, num_ctx: usize, think: bool) -> Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(120))
            .build()
            .context("building Ollama HTTP client")?;
        Ok(Self {
            client,
            host: host.into().trim_end_matches('/').to_string(),
            model: model.into(),
            num_ctx,
            think,
            queue: Arc::new(Mutex::new(())),
        })
    }

    pub async fn chat(
        &self,
        messages: &[WorkerMessage],
        tools: Option<&[Value]>,
        json_schema: Option<&Value>,
        think_override: Option<bool>,
    ) -> Result<WorkerReply> {
        let _guard = self.queue.lock().await;
        let start = Instant::now();
        let req = OllamaChatReq {
            model: &self.model,
            messages,
            tools,
            format: json_schema,
            think: think_override.unwrap_or(self.think),
            stream: false,
            keep_alive: -1,
            options: OllamaOptions {
                num_ctx: self.num_ctx,
                temperature: 0.1,
            },
        };
        let url = format!("{}/api/chat", self.host);
        let resp = self
            .client
            .post(&url)
            .json(&req)
            .send()
            .await
            .with_context(|| format!("calling Ollama at {url}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow!("Ollama HTTP {status}: {body}"));
        }
        let parsed: OllamaChatResp = resp.json().await.context("parsing Ollama /api/chat response")?;
        Ok(WorkerReply {
            content: parsed.message.content,
            tool_calls: parsed.message.tool_calls,
            prompt_eval_count: parsed.prompt_eval_count,
            eval_count: parsed.eval_count,
            wall_ms: start.elapsed().as_millis() as u64,
        })
    }

    /// Warm up the model in VRAM with a minimal 1-token prompt.
    pub async fn warm_up(&self) -> Result<()> {
        let msgs = vec![WorkerMessage {
            role: "user".to_string(),
            content: "ok".to_string(),
            tool_calls: None,
        }];
        let _ = self.chat(&msgs, None, None, Some(false)).await?;
        Ok(())
    }

    /// Probe `/api/ps` to check whether the Worker is loaded 100% in GPU VRAM.
    pub async fn probe_status(&self) -> WorkerStatus {
        let url = format!("{}/api/ps", self.host);
        let resp = match self.client.get(&url).send().await {
            Ok(r) if r.status().is_success() => r,
            Ok(r) => {
                return WorkerStatus {
                    reachable: false,
                    model: self.model.clone(),
                    loaded: false,
                    size_bytes: 0,
                    size_vram_bytes: 0,
                    gpu_percent: 0.0,
                    context_length: self.num_ctx,
                    note: format!("HTTP {}", r.status()),
                };
            }
            Err(e) => {
                return WorkerStatus {
                    reachable: false,
                    model: self.model.clone(),
                    loaded: false,
                    size_bytes: 0,
                    size_vram_bytes: 0,
                    gpu_percent: 0.0,
                    context_length: self.num_ctx,
                    note: format!("unreachable: {e}"),
                };
            }
        };

        let ps: PsResponse = match resp.json().await {
            Ok(p) => p,
            Err(e) => {
                return WorkerStatus {
                    reachable: true,
                    model: self.model.clone(),
                    loaded: false,
                    size_bytes: 0,
                    size_vram_bytes: 0,
                    gpu_percent: 0.0,
                    context_length: self.num_ctx,
                    note: format!("invalid /api/ps: {e}"),
                };
            }
        };

        if let Some(m) = ps.models.into_iter().find(|m| m.name == self.model) {
            let gpu_pct = if m.size == 0 {
                0.0
            } else {
                (m.size_vram as f64 / m.size as f64) * 100.0
            };
            let note = if gpu_pct < 99.0 {
                format!("Warning: spilled to CPU ({gpu_pct:.0}% GPU) — lower num_ctx or use smaller model")
            } else {
                "100% GPU resident".to_string()
            };
            WorkerStatus {
                reachable: true,
                model: self.model.clone(),
                loaded: true,
                size_bytes: m.size,
                size_vram_bytes: m.size_vram,
                gpu_percent: gpu_pct,
                context_length: m.context_length,
                note,
            }
        } else {
            WorkerStatus {
                reachable: true,
                model: self.model.clone(),
                loaded: false,
                size_bytes: 0,
                size_vram_bytes: 0,
                gpu_percent: 0.0,
                context_length: self.num_ctx,
                note: "reachable, not yet loaded in VRAM".to_string(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn chats_and_probes_ps() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/chat"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "message": { "role": "assistant", "content": "compressed summary" },
                "prompt_eval_count": 500,
                "eval_count": 25
            })))
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/api/ps"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "models": [{
                    "name": "qwen3.5:9b",
                    "size": 9_900_000_000u64,
                    "size_vram": 9_900_000_000u64,
                    "context_length": 131072
                }]
            })))
            .mount(&server)
            .await;

        let worker = OllamaWorker::new(server.uri(), "qwen3.5:9b", 131072, false).unwrap();
        let reply = worker
            .chat(
                &[WorkerMessage {
                    role: "user".into(),
                    content: "summarize".into(),
                    tool_calls: None,
                }],
                None,
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(reply.content, "compressed summary");
        assert_eq!(reply.prompt_eval_count, 500);

        let st = worker.probe_status().await;
        assert!(st.reachable && st.loaded);
        assert!((st.gpu_percent - 100.0).abs() < 0.1);
    }
}
