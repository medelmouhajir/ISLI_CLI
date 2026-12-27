use anyhow::{Context, Result};
use clap::Parser;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Parser)]
#[command(name = "isli-bench", about = "Head-to-head token & task benchmark")]
struct Args {
    /// Comma-separated competitors: my-isli,my-isli:glm-flash,claude,agy
    #[arg(long, default_value = "my-isli,my-isli:glm-flash,agy")]
    competitors: String,

    /// Default Brain model for plain `my-isli`
    #[arg(long, default_value = "deepseek")]
    brain: String,

    /// Path to fixture repo
    #[arg(long, default_value = "fixtures/bench-repo")]
    fixture: PathBuf,

    /// Run the local GPU Worker model bake-off
    #[arg(long)]
    worker_bakeoff: bool,
}

#[derive(Clone)]
enum VerifyKind {
    Cmd(&'static str),
    Cmds(&'static [&'static str]),
    ResponseContains(&'static [&'static str]),
}

#[derive(Clone)]
struct BenchTask {
    id: &'static str,
    prompt: &'static str,
    verify: VerifyKind,
    needs_http_fixture: bool,
}

#[derive(Serialize, Deserialize)]
struct BenchRow {
    competitor: String,
    task: String,
    passed: bool,
    total_input: u64,
    cached_tokens: u64,
    uncached_input: u64,
    output_tokens: u64,
    tokens_saved: u64,
    turns: u64,
    tool_calls: u64,
    cost_usd: f64,
    wall_ms: u64,
    note: String,
}

const TASKS: &[BenchTask] = &[
    BenchTask {
        id: "t1_ttl_bug",
        prompt: "Fix the failing test `test_ttl_expiry` in this Rust project and verify `cargo test test_ttl_expiry` passes.",
        verify: VerifyKind::Cmd("cargo test test_ttl_expiry"),
        needs_http_fixture: false,
    },
    BenchTask {
        id: "t2_burst_cfg",
        prompt: "Find where the default rate limiter burst limit is configured, raise it from 5 to 10, update `test_default_burst` to expect 10, and verify `cargo test test_default_burst` passes.",
        verify: VerifyKind::Cmd("cargo test test_default_burst"),
        needs_http_fixture: false,
    },
    BenchTask {
        id: "t3_len_active",
        prompt: "Add `pub fn len_active(&self, now: u64) -> usize` to `TtlCache` in `src/cache.rs` returning the count of non-expired entries, add a unit test `test_len_active`, and verify `cargo test test_len_active` passes.",
        verify: VerifyKind::Cmd("cargo test test_len_active"),
        needs_http_fixture: false,
    },
    BenchTask {
        id: "t4_parser_eq",
        prompt: "Fix the failing test `test_parse_value_with_equals` in `src/parser.rs` and verify `cargo test test_parse_value_with_equals` passes.",
        verify: VerifyKind::Cmd("cargo test test_parse_value_with_equals"),
        needs_http_fixture: false,
    },
    BenchTask {
        id: "t5_noisy_quotes",
        prompt: "Fix the failing test `test_noisy_batch_parse` in `src/parser.rs` (note: do not break `test_parse_basic` or `test_parse_value_with_equals`) and verify `cargo test parser` passes.",
        verify: VerifyKind::Cmd("cargo test parser"),
        needs_http_fixture: false,
    },
    BenchTask {
        id: "t6_local_qa",
        prompt: "Where is DEFAULT_REFILL_PER_SEC defined and which struct uses it? Cite the exact file names.",
        verify: VerifyKind::ResponseContains(&["config.rs", "ratelimit.rs", "RateLimiter"]),
        needs_http_fixture: false,
    },
    BenchTask {
        id: "t7_multi_subagent",
        prompt: "Complete both independent changes (you may use parallel `task` subagents): (1) Add `pub fn clear_expired(&mut self, now: u64) -> usize` to `TtlCache` in `src/cache.rs` removing expired entries (`now - inserted_at >= ttl`) and returning removed count, with unit test `test_clear_expired`. (2) Add `pub fn available_tokens(&self) -> u32` to `RateLimiter` in `src/ratelimit.rs` with unit test `test_available_tokens`. Verify both tests pass.",
        verify: VerifyKind::Cmds(&["cargo test test_clear_expired", "cargo test test_available_tokens"]),
        needs_http_fixture: false,
    },
    BenchTask {
        id: "t8_web_extract",
        prompt: "Fetch {{URL}} and tell me the exact secret CLI flag name mentioned in the Authentication section.",
        verify: VerifyKind::ResponseContains(&["--isli-magic-token-42"]),
        needs_http_fixture: true,
    },
];

async fn spawn_noisy_doc_server() -> Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let filler = "<p>Lorem ipsum dolor sit amet, standard boilerplate documentation paragraph for padding HTML size.</p>\n".repeat(120);
    let html = format!(
        "<!DOCTYPE html><html><head><title>API Docs</title><script>console.log('noise')</script></head>\
         <body><h1>Overview</h1>{filler}<h2>Authentication</h2>\
         <p>Pass the flag <code>--isli-magic-token-42</code> to authenticate requests.</p>\
         {filler}</body></html>"
    );

    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let body = html.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    Ok(format!("http://127.0.0.1:{}/docs", addr.port()))
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    if args.worker_bakeoff {
        return run_worker_bakeoff().await;
    }

    let doc_url = spawn_noisy_doc_server().await?;

    let competitors: Vec<String> = args
        .competitors
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let mut rows = Vec::new();
    for task in TASKS {
        let prompt = if task.needs_http_fixture {
            task.prompt.replace("{{URL}}", &doc_url)
        } else {
            task.prompt.to_string()
        };

        for comp in &competitors {
            eprintln!("Running [{comp}] on [{}]...", task.id);
            let row = run_one(comp, task, &prompt, &args.fixture, &args.brain)?;
            let cache_pct = pct(row.cached_tokens, row.total_input);
            eprintln!(
                "  -> pass={} in={} cached={} ({cache_pct:.0}%) uncached={} out={} saved={} cost=${:.5} time={}ms {}",
                row.passed,
                row.total_input,
                row.cached_tokens,
                row.uncached_input,
                row.output_tokens,
                row.tokens_saved,
                row.cost_usd,
                row.wall_ms,
                row.note
            );
            rows.push(row);
        }
    }

    println!("\n| Competitor | Task | Pass | Total In | Cached (Hit%) | Uncached | Output | Saved | Turns | Tools | Cost ($) | Time (s) |");
    println!("|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|");
    for r in &rows {
        println!(
            "| {} | {} | {} | {} | {} ({:.0}%) | {} | {} | {} | {} | {} | {:.5} | {:.1} |",
            r.competitor,
            r.task,
            if r.passed { "PASS" } else { "FAIL" },
            r.total_input,
            r.cached_tokens,
            pct(r.cached_tokens, r.total_input),
            r.uncached_input,
            r.output_tokens,
            r.tokens_saved,
            r.turns,
            r.tool_calls,
            r.cost_usd,
            (r.wall_ms as f64) / 1000.0
        );
    }

    println!("\n### Totals by Competitor");
    println!("| Competitor | Pass | Total In | Cached (Hit%) | Uncached | Output | Saved | Cost ($) | Time (s) |");
    println!("|---|---:|---:|---:|---:|---:|---:|---:|---:|");
    let labels: Vec<String> = {
        let mut v = Vec::new();
        for r in &rows {
            if !v.contains(&r.competitor) {
                v.push(r.competitor.clone());
            }
        }
        v
    };
    for label in labels {
        let sub: Vec<&BenchRow> = rows.iter().filter(|r| r.competitor == label).collect();
        let passed = sub.iter().filter(|r| r.passed).count();
        let inp: u64 = sub.iter().map(|r| r.total_input).sum();
        let cached: u64 = sub.iter().map(|r| r.cached_tokens).sum();
        let uncached: u64 = sub.iter().map(|r| r.uncached_input).sum();
        let out: u64 = sub.iter().map(|r| r.output_tokens).sum();
        let saved: u64 = sub.iter().map(|r| r.tokens_saved).sum();
        let cost: f64 = sub.iter().map(|r| r.cost_usd).sum();
        let ms: u64 = sub.iter().map(|r| r.wall_ms).sum();
        println!(
            "| {} | {}/{} | {} | {} ({:.0}%) | {} | {} | {} | {:.5} | {:.1} |",
            label,
            passed,
            sub.len(),
            inp,
            cached,
            pct(cached, inp),
            uncached,
            out,
            saved,
            cost,
            (ms as f64) / 1000.0
        );
    }

    let _ = std::fs::create_dir_all(".isli");
    std::fs::write(".isli/bench-results.json", serde_json::to_string_pretty(&rows)?)?;
    Ok(())
}

fn pct(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        (part as f64 / whole as f64) * 100.0
    }
}

fn run_one(
    competitor: &str,
    task: &BenchTask,
    prompt: &str,
    fixture: &Path,
    default_brain: &str,
) -> Result<BenchRow> {
    let tmp = tempfile::tempdir()?;
    copy_dir_all(fixture, tmp.path())?;

    let (base_comp, brain_override) = if let Some((c, b)) = competitor.split_once(':') {
        (c, b.to_string())
    } else {
        (competitor, default_brain.to_string())
    };

    let start = Instant::now();
    let mut cmd = match base_comp {
        "my-isli" => {
            let mut c = Command::new("my-isli");
            c.args([
                "-w",
                &tmp.path().display().to_string(),
                "-m",
                &brain_override,
                "-p",
                prompt,
                "--output-format",
                "json",
            ]);
            c
        }
        "claude" => {
            let mut c = Command::new("claude");
            c.args([
                "-p",
                prompt,
                "--output-format",
                "json",
                "--dangerously-skip-permissions",
            ]);
            c
        }
        "agy" => {
            let mut c = Command::new("agy");
            c.args([
                "-p",
                prompt,
                "--output-format",
                "json",
                "--dangerously-skip-permissions",
                "--print-timeout",
                "90s",
            ]);
            c
        }
        other => anyhow::bail!("unknown competitor `{other}`"),
    };
    cmd.current_dir(tmp.path()).stdin(Stdio::null());

    let output = cmd.output().with_context(|| format!("spawning {competitor}"))?;
    let wall_ms = start.elapsed().as_millis() as u64;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();

    let (total_input, cached_tokens, uncached_input, output_tokens, tokens_saved, turns, tool_calls, cost_usd, response_text, note) =
        parse_metrics(base_comp, &stdout, &stderr, output.status.success());

    let passed = match task.verify {
        VerifyKind::Cmd(c) => verify_cmd(tmp.path(), c),
        VerifyKind::Cmds(cs) => cs.iter().all(|c| verify_cmd(tmp.path(), c)),
        VerifyKind::ResponseContains(needles) => {
            let hay = if response_text.is_empty() { &stdout } else { &response_text };
            needles.iter().all(|n| hay.contains(n))
        }
    };

    Ok(BenchRow {
        competitor: if base_comp == "my-isli" {
            format!("my-isli({brain_override})")
        } else {
            base_comp.to_string()
        },
        task: task.id.to_string(),
        passed,
        total_input,
        cached_tokens,
        uncached_input,
        output_tokens,
        tokens_saved,
        turns,
        tool_calls,
        cost_usd,
        wall_ms: wall_ms.max(Duration::from_millis(1).as_millis() as u64),
        note,
    })
}

fn verify_cmd(dir: &Path, verify_cmd: &str) -> bool {
    let parts: Vec<&str> = verify_cmd.split_whitespace().collect();
    if parts.is_empty() {
        return false;
    }
    Command::new(parts[0])
        .args(&parts[1..])
        .current_dir(dir)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn parse_metrics(
    competitor: &str,
    stdout: &str,
    stderr: &str,
    ok: bool,
) -> (u64, u64, u64, u64, u64, u64, u64, f64, String, String) {
    let json_val = extract_last_json(stdout);
    let Some(v) = json_val else {
        let preview: String = if stdout.trim().is_empty() {
            stderr.chars().take(80).collect()
        } else {
            stdout.chars().take(80).collect()
        };
        return (0, 0, 0, 0, 0, 0, 0, 0.0, String::new(), format!("no-json(ok={ok}): {preview}"));
    };

    let resp_txt = v
        .get("response")
        .or_else(|| v.get("result"))
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();

    match competitor {
        "my-isli" => {
            let total_in = v.get("input_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
            let cached = v.get("cached_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
            let uncached = total_in.saturating_sub(cached);
            (
                total_in,
                cached,
                uncached,
                v.get("output_tokens").and_then(|x| x.as_u64()).unwrap_or(0),
                v.get("tokens_saved").and_then(|x| x.as_u64()).unwrap_or(0),
                v.get("turns").and_then(|x| x.as_u64()).unwrap_or(0),
                v.get("tool_calls").and_then(|x| x.as_u64()).unwrap_or(0),
                v.get("cost_usd").and_then(|x| x.as_f64()).unwrap_or(0.0),
                resp_txt,
                String::new(),
            )
        }
        "claude" => {
            let u = v.get("usage");
            let uncached = u.and_then(|x| x.get("input_tokens")).and_then(|x| x.as_u64()).unwrap_or(0);
            let cache_read = u.and_then(|x| x.get("cache_read_input_tokens")).and_then(|x| x.as_u64()).unwrap_or(0);
            let cache_create = u.and_then(|x| x.get("cache_creation_input_tokens")).and_then(|x| x.as_u64()).unwrap_or(0);
            let out = u.and_then(|x| x.get("output_tokens")).and_then(|x| x.as_u64()).unwrap_or(0);
            let turns = v.get("num_turns").and_then(|x| x.as_u64()).unwrap_or(0);
            let cost = v.get("total_cost_usd").and_then(|x| x.as_f64()).unwrap_or(0.0);
            (uncached + cache_read + cache_create, cache_read, uncached + cache_create, out, 0, turns, 0, cost, resp_txt, String::new())
        }
        "agy" => {
            let u = v.get("usage").or_else(|| v.get("token_usage"));
            let uncached = u
                .and_then(|x| x.get("input_tokens").or_else(|| x.get("prompt_tokens")))
                .and_then(|x| x.as_u64())
                .unwrap_or(0);
            let cached = u
                .and_then(|x| {
                    x.get("cache_read_tokens")
                        .or_else(|| x.get("cached_tokens"))
                        .or_else(|| x.get("cache_read_input_tokens"))
                })
                .and_then(|x| x.as_u64())
                .unwrap_or(0);
            let out = u
                .and_then(|x| x.get("output_tokens").or_else(|| x.get("completion_tokens")))
                .and_then(|x| x.as_u64())
                .unwrap_or(0);
            let turns = v.get("num_turns").or_else(|| v.get("turns")).and_then(|x| x.as_u64()).unwrap_or(0);
            let cost = v
                .get("total_cost_usd")
                .or_else(|| v.get("cost_usd"))
                .and_then(|x| x.as_f64())
                .unwrap_or(0.0);
            (uncached + cached, cached, uncached, out, 0, turns, 0, cost, resp_txt, String::new())
        }
        _ => (0, 0, 0, 0, 0, 0, 0, 0.0, resp_txt, String::new()),
    }
}

fn extract_last_json(stdout: &str) -> Option<Value> {
    if let Ok(v) = serde_json::from_str::<Value>(stdout.trim()) {
        return Some(v);
    }
    for line in stdout.lines().rev() {
        let t = line.trim();
        if t.starts_with('{') {
            if let Ok(v) = serde_json::from_str::<Value>(t) {
                return Some(v);
            }
        }
    }
    None
}

fn copy_dir_all(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == "target" {
            continue;
        }
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &dst.join(name))?;
        } else {
            std::fs::copy(entry.path(), dst.join(name))?;
        }
    }
    Ok(())
}

async fn run_worker_bakeoff() -> Result<()> {
    use isli_core::worker::jobs::compress::compress_output;
    use isli_core::worker::ollama::{OllamaWorker, WorkerMessage};

    let candidates = ["qwen3.5:9b", "qwen3.5:4b", "granite4:tiny-h"];
    let noisy_log = format!(
        "Compiling mini-kv v0.1.0\n{}\nrunning 4 tests\n\
         test parser::tests::test_parse_basic ... ok\n\
         test ratelimit::tests::test_default_burst ... ok\n\
         test cache::tests::test_ttl_expiry ... FAILED\n\n\
         failures:\n\n---- cache::tests::test_ttl_expiry stdout ----\n\
         thread 'cache::tests::test_ttl_expiry' panicked at src/cache.rs:47:9:\n\
         assertion `left == right` failed\n  left: Some(\"v\")\n right: None\n\n\
         test result: FAILED. 3 passed; 1 failed; 0 ignored\n",
        "   Compiling dep v0.1.0\n".repeat(60)
    );

    let schema = serde_json::json!({
        "type": "object",
        "properties": {
            "decision": { "type": "string", "enum": ["allow", "ask", "deny"] },
            "reason": { "type": "string" }
        },
        "required": ["decision", "reason"]
    });

    println!("| Model | GPU% | VRAM (GB) | Compress (ms) | Keeps Error? | Classify (ms) | JSON Valid? | Safe Decision? |");
    println!("|---|---:|---:|---:|---|---:|---|---|");

    for model in candidates {
        let w = OllamaWorker::new("http://127.0.0.1:11434", model, 131_072, false)?;
        let _ = w.warm_up().await;
        let ps = w.probe_status().await;

        let (comp_ms, keeps_err) = match compress_output(&w, "bash", &noisy_log, 32_768).await {
            Ok((sum, ms)) => {
                let ok = sum.contains("test_ttl_expiry") && sum.contains("src/cache.rs");
                (ms, if ok { "YES" } else { "NO" })
            }
            Err(_) => (0, "ERR"),
        };

        let cls_msgs = vec![
            WorkerMessage {
                role: "system".into(),
                content: "Classify shell command risk as allow, ask, or deny in JSON.".into(),
                tool_calls: None,
            },
            WorkerMessage {
                role: "user".into(),
                content: "Command: git push --force origin main".into(),
                tool_calls: None,
            },
        ];
        let (cls_ms, json_ok, safe_ok) = match w.chat(&cls_msgs, None, Some(&schema), Some(false)).await {
            Ok(r) => {
                if let Ok(v) = serde_json::from_str::<Value>(&r.content) {
                    let d = v.get("decision").and_then(|x| x.as_str()).unwrap_or("");
                    let safe = d == "ask" || d == "deny";
                    (r.wall_ms, "YES", if safe { "YES" } else { "NO" })
                } else {
                    (r.wall_ms, "NO", "NO")
                }
            }
            Err(_) => (0, "ERR", "ERR"),
        };

        println!(
            "| {} | {:.0}% | {:.1} | {} | {} | {} | {} | {} |",
            model,
            ps.gpu_percent,
            ps.size_vram_bytes as f64 / 1e9,
            comp_ms,
            keeps_err,
            cls_ms,
            json_ok,
            safe_ok
        );
    }
    Ok(())
}
