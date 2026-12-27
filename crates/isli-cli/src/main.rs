mod setup;
mod ui;

use clap::{Parser, Subcommand};
use isli_core::agent::r#loop::{AgentEvent, AgentSession};
use isli_core::brain::models::ModelCatalog;
use isli_core::brain::openrouter::OpenRouterClient;
use isli_core::config::{AutoMode, Config};
use isli_core::mcp::client::McpRegistry;
use isli_core::session::store::SessionStore;
use isli_core::worker::ollama::OllamaWorker;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use tokio::sync::mpsc;

#[derive(Parser)]
#[command(name = "my-isli", version, about = "Token-efficient terminal coding agent")]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,

    /// Brain model alias (deepseek, deepseek-pro, glm, glm-flash) or full OpenRouter ID
    #[arg(short, long)]
    model: Option<String>,

    /// Permission mode: auto, ask, or plan
    #[arg(long)]
    mode: Option<String>,

    /// Workspace directory (defaults to current directory)
    #[arg(short, long)]
    workspace: Option<PathBuf>,

    /// Run a single prompt non-interactively and exit
    #[arg(short, long)]
    prompt: Option<String>,

    /// Output format in -p mode: text or json
    #[arg(long, default_value = "text")]
    output_format: String,

    /// Resume a previous session ("latest" or session ID)
    #[arg(long)]
    resume: Option<String>,
}

#[derive(Subcommand)]
enum Commands {
    /// Interactive setup wizard (API key, Brain model, hardware check & SLM selection)
    Setup {
        /// Only detect hardware and print recommended SLM without writing config
        #[arg(long)]
        check: bool,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let workspace = cli
        .workspace
        .unwrap_or_else(|| std::env::current_dir().expect("cwd"))
        .canonicalize()
        .unwrap_or_else(|_| std::env::current_dir().expect("cwd"));

    let mut cfg = Config::load(&workspace)?;
    if let Some(Commands::Setup { check }) = cli.command {
        return setup::run_setup_wizard(&cfg.brain.base_url, &cfg.worker.host, check).await;
    }

    if let Some(m) = cli.model {
        cfg.brain.model = m;
    }
    if let Some(mode) = cli.mode {
        cfg.auto.mode = match mode.as_str() {
            "auto" => AutoMode::Auto,
            "ask" => AutoMode::Ask,
            "plan" => AutoMode::Plan,
            other => anyhow::bail!("invalid --mode `{other}` (expected auto|ask|plan)"),
        };
    }

    let api_key = match cfg.api_key() {
        Ok(k) => k.to_string(),
        Err(e) => {
            if cli.prompt.is_some() {
                return Err(e);
            }
            println!("No OpenRouter API key configured yet. Launching `my-isli setup`...\n");
            setup::run_setup_wizard(&cfg.brain.base_url, &cfg.worker.host, false).await?;
            cfg = Config::load(&workspace)?;
            cfg.api_key()?.to_string()
        }
    };
    let client = Arc::new(OpenRouterClient::new(&cfg.brain.base_url, api_key)?);
    let catalog = Arc::new(
        ModelCatalog::load_or_fetch(client.http(), &cfg.brain.base_url)
            .await
            .unwrap_or_else(|_| ModelCatalog::from_models(vec![])),
    );
    let model = catalog.resolve(&cfg.brain.model);

    let worker = if cfg.worker.model.trim().is_empty() {
        None
    } else {
        OllamaWorker::new(
            &cfg.worker.host,
            &cfg.worker.model,
            cfg.worker.num_ctx,
            cfg.worker.think,
        )
        .ok()
        .map(Arc::new)
    };

    if let Some(ref w) = worker {
        if cli.prompt.is_none() {
            let w_clone = w.clone();
            tokio::spawn(async move {
                let _ = w_clone.warm_up().await;
            });
        }
    }

    let (session_store, resumed_msgs) = if let Some(ref target) = cli.resume {
        match SessionStore::open_existing(&workspace, target) {
            Ok((st, msgs)) => (Some(st), Some(msgs)),
            Err(e) => {
                eprintln!("Resume failed ({e}); starting new session.");
                (SessionStore::create(&workspace, &model.id).ok(), None)
            }
        }
    } else if cli.prompt.is_none() {
        (SessionStore::create(&workspace, &model.id).ok(), None)
    } else {
        (None, None)
    };

    let mcp = if cli.prompt.is_none() || workspace.join(".mcp.json").is_file() || workspace.join(".isli").join("mcp.json").is_file() {
        Arc::new(McpRegistry::load_from_workspace(&workspace).await)
    } else {
        Arc::new(McpRegistry::empty())
    };

    let mut session = AgentSession::new(
        workspace,
        client,
        model,
        cfg.brain.reasoning_effort,
        cfg.auto.mode,
        cfg.auto.allow_workspace_writes,
    )
    .with_worker(
        worker,
        cfg.budgets.compress_above,
        cfg.budgets.context_pack,
        cfg.worker.job_input_budget,
        cfg.auto.route_local_simple,
    )
    .with_session_store(session_store, cfg.budgets.compact_at)
    .with_hooks_and_mcp(cfg.hooks, mcp, catalog.clone());

    if let Some(msgs) = resumed_msgs {
        session.context.replace_history(msgs);
    }

    if let Some(prompt) = cli.prompt {
        let json_mode = cli.output_format.eq_ignore_ascii_case("json");
        let start = std::time::Instant::now();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let printer = tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                match ev {
                    AgentEvent::TextDelta(t) if !json_mode => {
                        print!("{t}");
                        let _ = std::io::stdout().flush();
                    }
                    AgentEvent::ToolStart { name, .. } if !json_mode => {
                        eprintln!("\n[tool] {name}");
                    }
                    AgentEvent::CacheBustWarning(w) if !json_mode => {
                        eprintln!("\n[warn] {w}");
                    }
                    AgentEvent::AskApproval { reason, reply, .. } => {
                        if !json_mode {
                            eprintln!("\n[auto-prompt declined in -p mode] {reason}");
                        }
                        let _ = reply.send(false);
                    }
                    _ => {}
                }
            }
        });

        let response = session
            .run_turn(&prompt, &tx, Arc::new(AtomicBool::new(false)))
            .await?;
        drop(tx);
        let _ = printer.await;
        let wall_ms = start.elapsed().as_millis() as u64;

        if json_mode {
            let payload = serde_json::json!({
                "model": session.model.id,
                "turns": session.meter.turns.len(),
                "tool_calls": session.meter.total_tool_calls,
                "input_tokens": session.meter.total_prompt_tokens(),
                "cached_tokens": session.meter.total_cached_tokens(),
                "output_tokens": session.meter.total_completion_tokens(),
                "reasoning_tokens": session.meter.total_reasoning_tokens(),
                "tokens_saved": session.meter.tokens_saved_by_filter + session.meter.tokens_saved_by_dedupe,
                "cost_usd": session.meter.total_cost_usd(),
                "wall_ms": wall_ms,
                "response": response,
            });
            println!("{}", serde_json::to_string(&payload)?);
        } else {
            println!(
                "\n\n---\n{}",
                session.meter.format_cost_report(&session.model.id)
            );
        }
        return Ok(());
    }

    ui::run_tui(session, catalog).await
}
