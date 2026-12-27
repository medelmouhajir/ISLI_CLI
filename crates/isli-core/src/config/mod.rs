use crate::hooks::HookConfig;
use anyhow::{Context, Result};
use directories::BaseDirs;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub brain: BrainConfig,
    pub worker: WorkerConfig,
    pub budgets: BudgetConfig,
    pub auto: AutoConfig,
    #[serde(default)]
    pub hooks: Vec<HookConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BrainConfig {
    pub api_key: Option<String>,
    pub base_url: String,
    pub model: String,
    pub reasoning_effort: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkerConfig {
    pub host: String,
    pub model: String,
    pub num_ctx: usize,
    pub job_input_budget: usize,
    pub think: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BudgetConfig {
    pub compress_above: usize,
    pub context_pack: usize,
    pub compact_at: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AutoMode {
    Ask,
    Auto,
    Plan,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoConfig {
    pub mode: AutoMode,
    pub route_local_simple: bool,
    pub allow_workspace_writes: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            brain: BrainConfig::default(),
            worker: WorkerConfig::default(),
            budgets: BudgetConfig::default(),
            auto: AutoConfig::default(),
            hooks: Vec::new(),
        }
    }
}

impl Default for BrainConfig {
    fn default() -> Self {
        Self {
            api_key: None,
            base_url: "https://openrouter.ai/api/v1".to_string(),
            model: "deepseek".to_string(),
            reasoning_effort: "medium".to_string(),
        }
    }
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            host: "http://127.0.0.1:11434".to_string(),
            model: "granite4:tiny-h".to_string(),
            num_ctx: 131_072,
            job_input_budget: 32_768,
            think: false,
        }
    }
}

impl Default for BudgetConfig {
    fn default() -> Self {
        Self {
            compress_above: 1500,
            context_pack: 2000,
            compact_at: 0.6,
        }
    }
}

impl Default for AutoConfig {
    fn default() -> Self {
        Self {
            mode: AutoMode::Auto,
            route_local_simple: true,
            allow_workspace_writes: true,
        }
    }
}

impl Config {
    /// Load layered configuration: defaults -> ~/.isli/config.toml -> <workspace>/.isli/config.toml -> env.
    pub fn load(workspace: &Path) -> Result<Self> {
        let mut cfg = Self::default();

        if let Some(global_path) = global_config_path() {
            if global_path.exists() {
                cfg.merge_file(&global_path)?;
            }
        }

        let local_path = workspace.join(".isli").join("config.toml");
        if local_path.exists() {
            cfg.merge_file(&local_path)?;
        }

        if let Ok(key) = std::env::var("OPENROUTER_API_KEY") {
            if !key.trim().is_empty() {
                cfg.brain.api_key = Some(key);
            }
        }
        if let Ok(model) = std::env::var("ISLI_BRAIN_MODEL") {
            if !model.trim().is_empty() {
                cfg.brain.model = model;
            }
        }
        if let Ok(host) = std::env::var("OLLAMA_HOST") {
            if !host.trim().is_empty() {
                cfg.worker.host = host;
            }
        }

        Ok(cfg)
    }

    fn merge_file(&mut self, path: &Path) -> Result<()> {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("reading config {}", path.display()))?;
        let partial: PartialConfig =
            toml::from_str(&raw).with_context(|| format!("parsing config {}", path.display()))?;
        if let Some(b) = partial.brain {
            if b.api_key.is_some() {
                self.brain.api_key = b.api_key;
            }
            if let Some(v) = b.base_url {
                self.brain.base_url = v;
            }
            if let Some(v) = b.model {
                self.brain.model = v;
            }
            if let Some(v) = b.reasoning_effort {
                self.brain.reasoning_effort = v;
            }
        }
        if let Some(w) = partial.worker {
            if let Some(v) = w.host {
                self.worker.host = v;
            }
            if let Some(v) = w.model {
                self.worker.model = v;
            }
            if let Some(v) = w.num_ctx {
                self.worker.num_ctx = v;
            }
            if let Some(v) = w.job_input_budget {
                self.worker.job_input_budget = v;
            }
            if let Some(v) = w.think {
                self.worker.think = v;
            }
        }
        if let Some(bg) = partial.budgets {
            if let Some(v) = bg.compress_above {
                self.budgets.compress_above = v;
            }
            if let Some(v) = bg.context_pack {
                self.budgets.context_pack = v;
            }
            if let Some(v) = bg.compact_at {
                self.budgets.compact_at = v;
            }
        }
        if let Some(a) = partial.auto {
            if let Some(v) = a.mode {
                self.auto.mode = v;
            }
            if let Some(v) = a.route_local_simple {
                self.auto.route_local_simple = v;
            }
            if let Some(v) = a.allow_workspace_writes {
                self.auto.allow_workspace_writes = v;
            }
        }
        if let Some(hooks) = partial.hooks {
            self.hooks.extend(hooks);
        }
        Ok(())
    }

    pub fn api_key(&self) -> Result<&str> {
        self.brain
            .api_key
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .context("OpenRouter API key not configured (set OPENROUTER_API_KEY or ~/.isli/config.toml)")
    }
}

pub fn global_config_path() -> Option<PathBuf> {
    BaseDirs::new().map(|b| b.home_dir().join(".isli").join("config.toml"))
}

#[derive(Deserialize)]
struct PartialConfig {
    brain: Option<PartialBrain>,
    worker: Option<PartialWorker>,
    budgets: Option<PartialBudgets>,
    auto: Option<PartialAuto>,
    hooks: Option<Vec<HookConfig>>,
}

#[derive(Deserialize)]
struct PartialBrain {
    api_key: Option<String>,
    base_url: Option<String>,
    model: Option<String>,
    reasoning_effort: Option<String>,
}

#[derive(Deserialize)]
struct PartialWorker {
    host: Option<String>,
    model: Option<String>,
    num_ctx: Option<usize>,
    job_input_budget: Option<usize>,
    think: Option<bool>,
}

#[derive(Deserialize)]
struct PartialBudgets {
    compress_above: Option<usize>,
    context_pack: Option<usize>,
    compact_at: Option<f64>,
}

#[derive(Deserialize)]
struct PartialAuto {
    mode: Option<AutoMode>,
    route_local_simple: Option<bool>,
    allow_workspace_writes: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn merges_local_override() {
        let dir = tempdir().unwrap();
        let isli_dir = dir.path().join(".isli");
        std::fs::create_dir_all(&isli_dir).unwrap();
        std::fs::write(
            isli_dir.join("config.toml"),
            "[brain]\nmodel = \"glm\"\n[budgets]\ncompress_above = 900\n",
        )
        .unwrap();
        let cfg = Config::load(dir.path()).unwrap();
        assert_eq!(cfg.brain.model, "glm");
        assert_eq!(cfg.budgets.compress_above, 900);
    }
}
