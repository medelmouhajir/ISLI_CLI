use crate::brain::types::{
    ChatMessage, ChatRequest, ChatResponse, ReasoningOpt, Role, ToolCall, ToolCallFunction,
    ToolSchema, Usage, UsageOpt,
};
use anyhow::{anyhow, Context, Result};
use futures_util::StreamExt;
use reqwest::Client;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Debug, Clone)]
pub enum StreamEvent {
    ContentDelta(String),
    ReasoningDelta(String),
}

pub struct OpenRouterClient {
    client: Client,
    base_url: String,
    api_key: String,
}

impl OpenRouterClient {
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(180))
            .build()
            .context("building reqwest client")?;
        Ok(Self {
            client,
            base_url: base_url.into(),
            api_key: api_key.into(),
        })
    }

    pub fn http(&self) -> &Client {
        &self.client
    }

    pub async fn chat_stream<F>(
        &self,
        model: &str,
        messages: &[ChatMessage],
        tools: Vec<ToolSchema>,
        reasoning_effort: Option<&str>,
        mut on_event: F,
    ) -> Result<ChatResponse>
    where
        F: FnMut(StreamEvent) + Send,
    {
        let req = ChatRequest {
            model,
            messages,
            tools,
            stream: true,
            usage: UsageOpt { include: true },
            reasoning: reasoning_effort.map(|effort| ReasoningOpt { effort }),
        };

        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));
        let mut last_err = None;
        let mut resp_opt = None;
        for attempt in 0..3 {
            let r = self
                .client
                .post(&url)
                .bearer_auth(&self.api_key)
                .header("HTTP-Referer", "https://github.com/isli-cli/isli")
                .header("X-Title", "ISLI CLI")
                .json(&req)
                .send()
                .await;
            match r {
                Ok(resp) if resp.status().is_success() => {
                    resp_opt = Some(resp);
                    break;
                }
                Ok(resp) => {
                    let status = resp.status();
                    let body = resp.text().await.unwrap_or_default();
                    let retryable = status.as_u16() == 429 || status.is_server_error();
                    last_err = Some(anyhow!("OpenRouter HTTP {}: {}", status, body));
                    if !retryable || attempt == 2 {
                        break;
                    }
                }
                Err(e) => {
                    last_err = Some(anyhow!("OpenRouter request error: {}", e));
                    if attempt == 2 {
                        break;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(500 * (1 << attempt))).await;
        }

        let resp = resp_opt.ok_or_else(|| last_err.unwrap_or_else(|| anyhow!("request failed")))?;

        let mut content = String::new();
        let mut reasoning = String::new();
        let mut reasoning_details: Option<Value> = None;
        let mut tool_calls: BTreeMap<usize, ToolCallAcc> = BTreeMap::new();
        let mut usage = Usage::default();
        let mut finish_reason = None;

        let mut buf = String::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let bytes = chunk.context("reading SSE stream")?;
            buf.push_str(&String::from_utf8_lossy(&bytes));
            while let Some(pos) = buf.find('\n') {
                let line = buf[..pos].trim_end_matches('\r').to_string();
                buf.drain(..=pos);
                let Some(data) = line.strip_prefix("data: ") else {
                    continue;
                };
                if data == "[DONE]" {
                    continue;
                }
                let Ok(chunk) = serde_json::from_str::<SseChunk>(data) else {
                    continue;
                };
                if let Some(u) = chunk.usage {
                    usage = u;
                }
                for choice in chunk.choices {
                    if let Some(fr) = choice.finish_reason {
                        finish_reason = Some(fr);
                    }
                    if let Some(delta) = choice.delta {
                        if let Some(c) = delta.content {
                            if !c.is_empty() {
                                content.push_str(&c);
                                on_event(StreamEvent::ContentDelta(c));
                            }
                        }
                        if let Some(r) = delta.reasoning {
                            if !r.is_empty() {
                                reasoning.push_str(&r);
                                on_event(StreamEvent::ReasoningDelta(r));
                            }
                        }
                        if let Some(rd) = delta.reasoning_details {
                            merge_reasoning_details(&mut reasoning_details, rd);
                        }
                        if let Some(tcs) = delta.tool_calls {
                            for tc in tcs {
                                let entry = tool_calls.entry(tc.index).or_default();
                                if let Some(id) = tc.id {
                                    entry.id = id;
                                }
                                if let Some(f) = tc.function {
                                    if let Some(n) = f.name {
                                        entry.name.push_str(&n);
                                    }
                                    if let Some(a) = f.arguments {
                                        entry.arguments.push_str(&a);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        let assembled_calls: Vec<ToolCall> = tool_calls
            .into_values()
            .filter(|t| !t.name.is_empty())
            .map(|t| ToolCall {
                id: if t.id.is_empty() {
                    format!("call_{}", uuid::Uuid::new_v4())
                } else {
                    t.id
                },
                kind: "function".to_string(),
                function: ToolCallFunction {
                    name: t.name,
                    arguments: t.arguments,
                },
            })
            .collect();

        Ok(ChatResponse {
            message: ChatMessage {
                role: Role::Assistant,
                content: if content.is_empty() { None } else { Some(content) },
                tool_calls: if assembled_calls.is_empty() {
                    None
                } else {
                    Some(assembled_calls)
                },
                tool_call_id: None,
                reasoning: if reasoning.is_empty() {
                    None
                } else {
                    Some(reasoning)
                },
                reasoning_details,
            },
            usage,
            finish_reason,
        })
    }
}

fn merge_reasoning_details(slot: &mut Option<Value>, incoming: Value) {
    match (slot.as_mut(), incoming) {
        (Some(Value::Array(existing)), Value::Array(more)) => existing.extend(more),
        (Some(_), other) => *slot = Some(other),
        (None, other) => *slot = Some(other),
    }
}

#[derive(Default)]
struct ToolCallAcc {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Deserialize)]
struct SseChunk {
    #[serde(default)]
    choices: Vec<SseChoice>,
    #[serde(default)]
    usage: Option<Usage>,
}

#[derive(Deserialize)]
struct SseChoice {
    #[serde(default)]
    delta: Option<SseDelta>,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct SseDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
    #[serde(default)]
    reasoning_details: Option<Value>,
    #[serde(default)]
    tool_calls: Option<Vec<SseToolCall>>,
}

#[derive(Deserialize)]
struct SseToolCall {
    #[serde(default)]
    index: usize,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<SseFunction>,
}

#[derive(Deserialize)]
struct SseFunction {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn streams_tool_calls_and_usage() {
        let server = MockServer::start().await;
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\\\"\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"a.rs\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":1000,\"completion_tokens\":20,\"total_tokens\":1020,\"prompt_tokens_details\":{\"cached_tokens\":800}}}\n\n",
            "data: [DONE]\n\n"
        );
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(sse, "text/event-stream"))
            .mount(&server)
            .await;

        let client = OpenRouterClient::new(server.uri(), "test-key").unwrap();
        let msgs = vec![ChatMessage::user("hi")];
        let resp = client
            .chat_stream("deepseek/test", &msgs, vec![], Some("low"), |_| {})
            .await
            .unwrap();
        let calls = resp.message.tool_calls.unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].function.name, "read");
        assert_eq!(calls[0].function.arguments, "{\"path\":\"a.rs\"}");
        assert_eq!(resp.usage.cached_tokens(), 800);
    }
}
