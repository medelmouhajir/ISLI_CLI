use anyhow::{Context, Result};
use isli_core::config::global_config_path;
use isli_core::setup::hardware::{detect_hardware, recommend_slm, SlmOption};
use reqwest::Client;
use serde::Deserialize;
use std::io::{self, Write};
use std::process::Command;

#[derive(Deserialize)]
struct KeyCheckResp {
    data: KeyCheckData,
}

#[derive(Deserialize)]
struct KeyCheckData {
    #[serde(default)]
    label: String,
    #[serde(default)]
    limit_remaining: Option<f64>,
}

pub async fn run_setup_wizard(base_url: &str, worker_host: &str, check_only: bool) -> Result<()> {
    println!("=== ISLI Setup & Hardware Check ===\n");

    let hw = detect_hardware(worker_host).await;
    let rec = recommend_slm(hw.vram_mb, hw.ram_gb);

    println!("Hardware detected:");
    match &hw.gpu_name {
        Some(g) => println!("  GPU:    {g} ({} MB VRAM)", hw.vram_mb),
        None => println!("  GPU:    No NVIDIA GPU detected (CPU fallback)"),
    }
    if hw.ram_gb > 0 {
        println!("  RAM:    {} GB", hw.ram_gb);
    }
    println!(
        "  Ollama: {}",
        if hw.ollama_running {
            format!("running ({} model(s) installed)", hw.installed_models.len())
        } else {
            "not detected at http://127.0.0.1:11434".to_string()
        }
    );
    println!(
        "  Recommended SLM: {} @ {} ctx ({})\n",
        rec.recommended.model, rec.recommended.num_ctx, rec.recommended.note
    );

    if check_only {
        return Ok(());
    }

    // 1. OpenRouter API Key
    let env_key = std::env::var("OPENROUTER_API_KEY").ok().filter(|s| !s.trim().is_empty());
    let key_prompt = if env_key.is_some() {
        "OpenRouter API key [press Enter to use OPENROUTER_API_KEY from env]: "
    } else {
        "OpenRouter API key (sk-or-v1-...): "
    };
    let entered_key = prompt_line(key_prompt)?;
    let api_key = if entered_key.is_empty() {
        env_key.context("OpenRouter API key is required")?
    } else {
        entered_key
    };
    validate_openrouter_key(base_url, &api_key).await;

    // 2. Brain model selection
    println!("\nSelect Brain model (OpenRouter):");
    println!("  [1] deepseek      (Recommended: fastest & cheapest, ~$0.0004/task)");
    println!("  [2] deepseek-pro  (Stronger reasoning)");
    println!("  [3] glm-flash     (High cache-hit rate)");
    println!("  [4] glm           (GLM-5.4 flagship)");
    println!("  [5] custom        (Enter any OpenRouter model ID)");
    let brain_choice = prompt_line("Choice [1]: ")?;
    let brain_model = match brain_choice.as_str() {
        "" | "1" => "deepseek".to_string(),
        "2" => "deepseek-pro".to_string(),
        "3" => "glm-flash".to_string(),
        "4" => "glm".to_string(),
        "5" => {
            let custom = prompt_line("Enter OpenRouter model ID: ")?;
            if custom.is_empty() { "deepseek".to_string() } else { custom }
        }
        other => other.to_string(),
    };

    let effort_choice = prompt_line("Reasoning effort (low / medium / high) [medium]: ")?;
    let reasoning_effort = match effort_choice.as_str() {
        "low" | "high" => effort_choice,
        _ => "medium".to_string(),
    };

    // 3. Local SLM selection
    let mut slm_options: Vec<SlmOption> = vec![rec.recommended.clone()];
    slm_options.extend(rec.alternatives.clone());
    println!("\nSelect local GPU Worker SLM (Ollama):");
    for (i, opt) in slm_options.iter().enumerate() {
        let installed = hw.installed_models.iter().any(|m| m == opt.model);
        let tag = if opt.model == "none" {
            ""
        } else if installed {
            " [installed]"
        } else {
            " [will offer to pull]"
        };
        println!("  [{}] {} @ {} ctx — {}{}", i + 1, opt.model, opt.num_ctx, opt.note, tag);
    }
    let slm_idx_raw = prompt_line("Choice [1]: ")?;
    let slm_idx = slm_idx_raw
        .parse::<usize>()
        .ok()
        .and_then(|n| n.checked_sub(1))
        .filter(|&i| i < slm_options.len())
        .unwrap_or(0);
    let chosen_slm = &slm_options[slm_idx];

    let (worker_model, worker_ctx) = if chosen_slm.model == "none" {
        ("".to_string(), 0usize)
    } else {
        let installed = hw.installed_models.iter().any(|m| m == chosen_slm.model);
        if !installed && hw.ollama_running {
            let pull = prompt_line(&format!("Pull `{}` with Ollama now? [Y/n]: ", chosen_slm.model))?;
            if pull.is_empty() || pull.eq_ignore_ascii_case("y") {
                println!("Running `ollama pull {}`...", chosen_slm.model);
                let status = Command::new("ollama")
                    .args(["pull", chosen_slm.model])
                    .status();
                if let Err(e) = status {
                    eprintln!("Warning: could not run `ollama pull`: {e}");
                }
            }
        }
        (chosen_slm.model.to_string(), chosen_slm.num_ctx)
    };

    // 4. Mode & Auto-Routing
    println!("\nSelect default permission mode:");
    println!("  [1] auto  (Recommended: SLM-guarded auto-approval + $0 local Q&A)");
    println!("  [2] ask   (Prompt before file edits and shell commands)");
    println!("  [3] plan  (Read-only exploration)");
    let mode_choice = prompt_line("Choice [1]: ")?;
    let mode = match mode_choice.as_str() {
        "2" => "ask",
        "3" => "plan",
        _ => "auto",
    };
    let route_local = !worker_model.is_empty();

    // 5. Write ~/.isli/config.toml
    let cfg_path = global_config_path().context("could not resolve home directory")?;
    if let Some(parent) = cfg_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let toml_body = format!(
        "[brain]\napi_key = \"{api_key}\"\nmodel = \"{brain_model}\"\nreasoning_effort = \"{reasoning_effort}\"\n\n\
         [worker]\nhost = \"{worker_host}\"\nmodel = \"{worker_model}\"\nnum_ctx = {worker_ctx}\njob_input_budget = 32768\nthink = false\n\n\
         [budgets]\ncompress_above = 1500\ncontext_pack = 2000\ncompact_at = 0.6\n\n\
         [auto]\nmode = \"{mode}\"\nroute_local_simple = {route_local}\nallow_workspace_writes = true\n"
    );
    std::fs::write(&cfg_path, toml_body)?;
    println!("\nSaved configuration to {}", cfg_path.display());
    println!("You can now run `my-isli` in any project folder!");
    Ok(())
}

async fn validate_openrouter_key(base_url: &str, api_key: &str) {
    let Ok(client) = Client::builder().timeout(std::time::Duration::from_secs(8)).build() else {
        return;
    };
    let url = format!("{}/key", base_url.trim_end_matches('/'));
    match client.get(&url).bearer_auth(api_key).send().await {
        Ok(r) if r.status().is_success() => {
            if let Ok(parsed) = r.json::<KeyCheckResp>().await {
                let rem = parsed
                    .data
                    .limit_remaining
                    .map(|v| format!("${v:.2} remaining"))
                    .unwrap_or_else(|| "active".to_string());
                println!("  ✓ OpenRouter key valid ({}, {rem})", parsed.data.label);
            } else {
                println!("  ✓ OpenRouter key accepted");
            }
        }
        Ok(r) => println!("  ⚠ Key check returned HTTP {} (saved anyway)", r.status()),
        Err(e) => println!("  ⚠ Could not verify key online ({e}); saved anyway"),
    }
}

fn prompt_line(prompt: &str) -> Result<String> {
    print!("{prompt}");
    io::stdout().flush()?;
    let mut buf = String::new();
    io::stdin().read_line(&mut buf)?;
    Ok(buf.trim().to_string())
}
