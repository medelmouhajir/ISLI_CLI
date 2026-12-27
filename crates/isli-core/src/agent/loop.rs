use crate::brain::models::ModelCatalog;
use crate::brain::models::ModelInfo;
use crate::brain::openrouter::{OpenRouterClient, StreamEvent};
use crate::brain::types::{ChatMessage, ToolCall};
use crate::cache::file_cache::FileReadCache;
use crate::cache::output_store::OutputStore;
use crate::config::AutoMode;
use crate::context::builder::ContextBuilder;
use crate::context::compactor::{compact_history, CompactOutcome};
use crate::filter::pipeline::filter_tool_output;
use crate::hooks::{run_hooks, HookConfig, HookEvent};
use crate::index::repomap::RepoMap;
use crate::mcp::client::McpRegistry;
use crate::meter::{TokenMeter, TurnStats};
use crate::session::checkpoint::CheckpointManager;
use crate::session::store::SessionStore;
use crate::tools::bg::{exec_manage as bg_exec_manage, exec_run as bg_exec_run, BgManager};
use crate::tools::mcp::{mcp_deferred_schemas, run_call as mcp_run_call, run_search as mcp_run_search};
use crate::tools::policy::{check_tool_policy, PolicyDecision};
use crate::tools::task::run_subagent;
use crate::tools::todo::TodoItem;
use crate::tools::web_fetch::run as web_fetch_run;
use crate::tools::{core_schemas, execute_core_tool, resolve_path};
use crate::worker::jobs::classify::classify_bash_command;
use crate::worker::jobs::context_pack::build_context_pack;
use crate::worker::jobs::route::{classify_route, RouteTarget};
use crate::worker::jobs::scout::run_scout;
use crate::worker::ollama::OllamaWorker;
use anyhow::Result;
use futures_util::future::join_all;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

#[derive(Debug)]
pub enum AgentEvent {
    TextDelta(String),
    ReasoningDelta(String),
    ToolStart { name: String, args: String },
    ToolEnd { name: String, summary: String },
    TurnUsage(TurnStats),
    CacheBustWarning(String),
    AskApproval {
        tool: String,
        reason: String,
        reply: tokio::sync::oneshot::Sender<bool>,
    },
}

pub struct AgentSession {
    pub workspace: PathBuf,
    pub client: Arc<OpenRouterClient>,
    pub worker: Option<Arc<OllamaWorker>>,
    pub model: ModelInfo,
    pub reasoning_effort: String,
    pub mode: AutoMode,
    pub allow_workspace_writes: bool,
    pub route_local_simple: bool,
    pub compress_above_tokens: usize,
    pub context_pack_tokens: usize,
    pub job_input_budget_tokens: usize,
    pub compact_at: f64,
    pub context: ContextBuilder,
    pub catalog: Option<Arc<ModelCatalog>>,
    pub hooks: Vec<HookConfig>,
    pub mcp: Arc<McpRegistry>,
    pub bg: Arc<Mutex<BgManager>>,
    pub checkpoints: CheckpointManager,
    pub session_store: Option<SessionStore>,
    pub repo_map: RepoMap,
    pub file_cache: FileReadCache,
    pub output_store: OutputStore,
    pub meter: TokenMeter,
    pub todos: Arc<Mutex<Vec<TodoItem>>>,
    pub max_turns: usize,
}

impl AgentSession {
    pub fn new(
        workspace: PathBuf,
        client: Arc<OpenRouterClient>,
        model: ModelInfo,
        reasoning_effort: String,
        mode: AutoMode,
        allow_workspace_writes: bool,
    ) -> Self {
        let context = ContextBuilder::new(&workspace, core_schemas());
        let output_store = OutputStore::new(&workspace);
        Self {
            workspace,
            client,
            worker: None,
            model,
            reasoning_effort,
            mode,
            allow_workspace_writes,
            route_local_simple: true,
            compress_above_tokens: 1500,
            context_pack_tokens: 2000,
            job_input_budget_tokens: 32_768,
            compact_at: 0.6,
            context,
            catalog: None,
            hooks: Vec::new(),
            mcp: Arc::new(McpRegistry::empty()),
            bg: Arc::new(Mutex::new(BgManager::default())),
            checkpoints: CheckpointManager::default(),
            session_store: None,
            repo_map: RepoMap::default(),
            file_cache: FileReadCache::default(),
            output_store,
            meter: TokenMeter::default(),
            todos: Arc::new(Mutex::new(Vec::new())),
            max_turns: 25,
        }
    }

    pub fn with_worker(
        mut self,
        worker: Option<Arc<OllamaWorker>>,
        compress_above_tokens: usize,
        context_pack_tokens: usize,
        job_input_budget_tokens: usize,
        route_local_simple: bool,
    ) -> Self {
        self.worker = worker;
        self.compress_above_tokens = compress_above_tokens;
        self.context_pack_tokens = context_pack_tokens;
        self.job_input_budget_tokens = job_input_budget_tokens;
        self.route_local_simple = route_local_simple;
        self
    }

    pub fn with_session_store(mut self, store: Option<SessionStore>, compact_at: f64) -> Self {
        self.session_store = store;
        self.compact_at = compact_at;
        self
    }

    pub fn with_hooks_and_mcp(
        mut self,
        hooks: Vec<HookConfig>,
        mcp: Arc<McpRegistry>,
        catalog: Arc<ModelCatalog>,
    ) -> Self {
        self.hooks = hooks;
        self.catalog = Some(catalog);
        if !mcp.is_empty() {
            let mut schemas = core_schemas();
            schemas.extend(mcp_deferred_schemas());
            let old_hist = self.context.history().to_vec();
            self.context = ContextBuilder::new(&self.workspace, schemas);
            self.context.replace_history(old_hist);
        }
        self.mcp = mcp;
        self
    }

    pub async fn compact(&mut self) -> Option<CompactOutcome> {
        let out = compact_history(
            self.context.history(),
            4,
            self.worker.as_deref(),
            self.job_input_budget_tokens * 4,
        )
        .await?;
        self.context.replace_history(out.new_history.clone());
        self.file_cache.clear();
        Some(out)
    }

    pub fn rewind(&mut self, target_turn: Option<usize>) -> Result<String> {
        let turn = target_turn
            .or_else(|| self.checkpoints.latest_turn())
            .ok_or_else(|| anyhow::anyhow!("no checkpoints available to rewind"))?;
        let (history_len, restored) = self.checkpoints.rewind_to(turn)?;
        let mut hist = self.context.history().to_vec();
        hist.truncate(history_len);
        self.context.replace_history(hist);
        self.file_cache.clear();
        Ok(format!(
            "Rewound to before turn {turn} (restored/removed {restored} file(s), history truncated to {history_len} msgs)."
        ))
    }

    pub async fn run_turn(
        &mut self,
        user_input: &str,
        events: &mpsc::UnboundedSender<AgentEvent>,
        cancel: Arc<AtomicBool>,
    ) -> Result<String> {
        // Auto-route simple read-only Q&A to the local GPU Worker for $0.00.
        if self.mode == AutoMode::Auto && self.route_local_simple && self.context.history().is_empty() {
            if let Some(ref w) = self.worker {
                if classify_route(w, user_input).await == RouteTarget::LocalOnly {
                    let _ = events.send(AgentEvent::ToolStart {
                        name: "local-auto".to_string(),
                        args: "handling via local GPU SLM ($0)".to_string(),
                    });
                    if let Ok(ans) = run_scout(w, &self.workspace, user_input).await {
                        if !ans.trim().is_empty() {
                            let _ = events.send(AgentEvent::TextDelta(ans.clone()));
                            let _ = events.send(AgentEvent::ToolEnd {
                                name: "local-auto".to_string(),
                                summary: "completed locally ($0.00)".to_string(),
                            });
                            return Ok(ans);
                        }
                    }
                }
            }
        }

        // Auto-compact if history approaches the configured context fraction.
        let total_est = self.context.system_tokens_estimate() + self.context.approx_history_tokens();
        let threshold = ((self.model.context_length as f64) * self.compact_at) as usize;
        if threshold > 0 && total_est > threshold {
            let _ = self.compact().await;
        }

        // Build proactive context pack on first turn so Brain can edit immediately.
        let enriched_input = if self.context.history().is_empty() && self.context_pack_tokens > 0 {
            if let Some(ref w) = self.worker {
                let map = self.repo_map.build(&self.workspace, 800);
                if let Some(pack) = build_context_pack(w, &self.workspace, &map, user_input, self.context_pack_tokens).await {
                    format!("{user_input}\n\n{pack}")
                } else {
                    user_input.to_string()
                }
            } else {
                user_input.to_string()
            }
        } else {
            user_input.to_string()
        };

        let cp_turn = self.checkpoints.latest_turn().unwrap_or(0) + 1;
        self.checkpoints
            .begin_turn(cp_turn, self.context.history().len(), user_input);

        self.context.push_user(&enriched_input);
        if let (Some(ref store), Some(last)) = (&self.session_store, self.context.history().last()) {
            let _ = store.append_message(last);
        }
        let mut final_text = String::new();

        for step in 0..self.max_turns {
            if cancel.load(Ordering::Relaxed) {
                return Ok("[Interrupted]".to_string());
            }

            let (messages, check) = self.context.build_and_check_prefix();
            if check.busted {
                if let Some(reason) = check.reason {
                    let _ = events.send(AgentEvent::CacheBustWarning(reason));
                }
            }

            // Use lower reasoning effort on tool-result follow-ups to save output-priced thinking tokens.
            let effort = if step == 0 {
                self.reasoning_effort.as_str()
            } else {
                "low"
            };

            let ev_tx = events.clone();
            let resp = self
                .client
                .chat_stream(
                    &self.model.id,
                    &messages,
                    self.context.tools(),
                    Some(effort),
                    move |se| match se {
                        StreamEvent::ContentDelta(t) => {
                            let _ = ev_tx.send(AgentEvent::TextDelta(t));
                        }
                        StreamEvent::ReasoningDelta(r) => {
                            let _ = ev_tx.send(AgentEvent::ReasoningDelta(r));
                        }
                    },
                )
                .await?;

            let stats = self
                .meter
                .record_turn(&resp.usage, &self.model.pricing, check.busted);
            let _ = events.send(AgentEvent::TurnUsage(stats));

            if let Some(txt) = &resp.message.content {
                final_text = txt.clone();
            }

            let tool_calls = resp.message.tool_calls.clone();
            self.context.push_message(resp.message);
            if let (Some(ref store), Some(last)) = (&self.session_store, self.context.history().last()) {
                let _ = store.append_message(last);
            }

            let Some(calls) = tool_calls else {
                break;
            };
            if calls.is_empty() {
                break;
            }

            // Check policies sequentially (so approval prompts don't race), then run approved tools in parallel.
            let mut approved: Vec<(ToolCall, Value, Option<String>)> = Vec::with_capacity(calls.len());
            for call in calls {
                let parsed: Value = serde_json::from_str(&call.function.arguments)
                    .unwrap_or_else(|_| Value::Object(Default::default()));
                let mut decision = check_tool_policy(
                    self.mode,
                    self.allow_workspace_writes,
                    &self.workspace,
                    &call.function.name,
                    &parsed,
                );
                if matches!(decision, PolicyDecision::Ask(_))
                    && self.mode == AutoMode::Auto
                    && call.function.name == "bash"
                {
                    if let (Some(ref w), Some(cmd_str)) =
                        (&self.worker, parsed.get("command").and_then(|v| v.as_str()))
                    {
                        decision = classify_bash_command(w, cmd_str).await;
                    }
                }
                let denial = match decision {
                    PolicyDecision::Allow => None,
                    PolicyDecision::Deny(reason) => Some(format!("Denied: {reason}")),
                    PolicyDecision::Ask(reason) => {
                        let (tx, rx) = tokio::sync::oneshot::channel();
                        let _ = events.send(AgentEvent::AskApproval {
                            tool: call.function.name.clone(),
                            reason: reason.clone(),
                            reply: tx,
                        });
                        let ok = rx.await.unwrap_or(false);
                        if ok {
                            None
                        } else {
                            Some(format!("User declined `{}`: {reason}", call.function.name))
                        }
                    }
                };
                if denial.is_none() && (call.function.name == "edit" || call.function.name == "write") {
                    if let Some(p_str) = parsed.get("path").and_then(|v| v.as_str()) {
                        let p = resolve_path(&self.workspace, p_str);
                        self.checkpoints.snapshot_before_modify(cp_turn, &p);
                    }
                }
                approved.push((call, parsed, denial));
            }

            let futs = approved.into_iter().map(|(call, parsed, denial)| {
                let ws = self.workspace.clone();
                let todos = self.todos.clone();
                let worker = self.worker.clone();
                let hooks = self.hooks.clone();
                let mcp = self.mcp.clone();
                let bg = self.bg.clone();
                let client = self.client.clone();
                let catalog = self.catalog.clone();
                let out_store = OutputStore::new(&ws);
                let mode = self.mode;
                let allow_writes = self.allow_workspace_writes;
                let ev = events.clone();
                async move {
                    let _ = ev.send(AgentEvent::ToolStart {
                        name: call.function.name.clone(),
                        args: call.function.arguments.clone(),
                    });
                    let mut result = if let Some(msg) = denial {
                        msg
                    } else {
                        let pre = run_hooks(
                            &hooks,
                            HookEvent::PreToolUse,
                            &call.function.name,
                            &parsed,
                            &ws,
                        )
                        .await;
                        if pre.blocked {
                            format!("Blocked by pre_tool_use hook: {}", pre.output)
                        } else {
                            let exec = match call.function.name.as_str() {
                                "tool_search" => mcp_run_search(&mcp, &parsed),
                                "mcp_call" => mcp_run_call(&mcp, &parsed).await,
                                "bg_run" => bg_exec_run(&bg, &ws, &parsed),
                                "bg_manage" => bg_exec_manage(&bg, &parsed),
                                "web_fetch" => {
                                    web_fetch_run(
                                        client.http(),
                                        &parsed,
                                        &out_store,
                                        worker.as_deref(),
                                    )
                                    .await
                                }
                                "task" => {
                                    let cat = catalog.unwrap_or_else(|| {
                                        Arc::new(ModelCatalog::from_models(vec![]))
                                    });
                                    Box::pin(run_subagent(
                                        &ws,
                                        client,
                                        cat,
                                        worker,
                                        mode,
                                        allow_writes,
                                        &parsed,
                                    ))
                                    .await
                                }
                                _ => {
                                    execute_core_tool(
                                        &ws,
                                        &todos,
                                        worker.as_deref(),
                                        &call.function.name,
                                        &parsed,
                                    )
                                    .await
                                }
                            };
                            match exec {
                                Ok(out) => {
                                    let post = run_hooks(
                                        &hooks,
                                        HookEvent::PostToolUse,
                                        &call.function.name,
                                        &parsed,
                                        &ws,
                                    )
                                    .await;
                                    if post.output.is_empty() {
                                        out
                                    } else {
                                        format!("{out}\n{}", post.output)
                                    }
                                }
                                Err(e) => format!("Tool error: {e}"),
                            }
                        }
                    };
                    let _ = &mut result;
                    let preview = result.lines().next().unwrap_or("").chars().take(80).collect();
                    let _ = ev.send(AgentEvent::ToolEnd {
                        name: call.function.name.clone(),
                        summary: preview,
                    });
                    (call.id, call.function.name, result)
                }
            });

            let results = join_all(futs).await;
            let turn_num = self.meter.turns.len();
            for (id, name, raw_content) in results {
                let mut content = raw_content;
                if name == "read" {
                    // Find matching tool call arguments for dedupe key.
                    if let Some(tc) = self
                        .context
                        .history()
                        .last()
                        .and_then(|m| m.tool_calls.as_ref())
                        .and_then(|tcs| tcs.iter().find(|t| t.id == id))
                    {
                        if let Ok(v) = serde_json::from_str::<Value>(&tc.function.arguments) {
                            if let Some(p_str) = v.get("path").and_then(|x| x.as_str()) {
                                let p = resolve_path(&self.workspace, p_str);
                                let canon = p.canonicalize().unwrap_or(p);
                                let off = v.get("offset").and_then(|x| x.as_u64()).unwrap_or(1) as usize;
                                let lim = v.get("limit").and_then(|x| x.as_u64()).unwrap_or(300) as usize;
                                if let Some(stub) =
                                    self.file_cache.check_or_record(&canon, off, lim, &content, turn_num)
                                {
                                    let saved = (content.len().saturating_sub(stub.len()) / 4) as u64;
                                    self.meter.tokens_saved_by_dedupe += saved;
                                    content = stub;
                                }
                            }
                        }
                    }
                } else if name == "edit" || name == "write" {
                    if let Some(tc) = self
                        .context
                        .history()
                        .last()
                        .and_then(|m| m.tool_calls.as_ref())
                        .and_then(|tcs| tcs.iter().find(|t| t.id == id))
                    {
                        if let Ok(v) = serde_json::from_str::<Value>(&tc.function.arguments) {
                            if let Some(p_str) = v.get("path").and_then(|x| x.as_str()) {
                                let p = resolve_path(&self.workspace, p_str);
                                let canon = p.canonicalize().unwrap_or(p);
                                self.file_cache.invalidate_path(&canon);
                            }
                        }
                    }
                }

                let filtered = filter_tool_output(
                    &name,
                    &content,
                    self.compress_above_tokens,
                    self.job_input_budget_tokens,
                    &self.output_store,
                    self.worker.as_deref(),
                )
                .await;
                self.meter.tokens_saved_by_filter += filtered.saved_tokens;
                if filtered.compressed_by_worker {
                    self.meter.worker_compressions += 1;
                }
                self.meter
                    .record_tool_result(&name, (filtered.text.len() as u64) / 4);
                self.context
                    .push_message(ChatMessage::tool_result(id, filtered.text));
                if let (Some(ref store), Some(last)) = (&self.session_store, self.context.history().last()) {
                    let _ = store.append_message(last);
                }
            }
        }

        Ok(final_text)
    }
}
