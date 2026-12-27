use crate::brain::models::ModelPricing;
use crate::brain::types::Usage;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default)]
pub struct TurnStats {
    pub turn: usize,
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
    pub cache_write_tokens: u64,
    pub completion_tokens: u64,
    pub reasoning_tokens: u64,
    pub cost_usd: f64,
    pub prefix_busted: bool,
}

#[derive(Debug, Default)]
pub struct TokenMeter {
    pub turns: Vec<TurnStats>,
    pub tool_result_tokens_by_tool: BTreeMap<String, u64>,
    pub total_tool_calls: usize,
    pub tokens_saved_by_filter: u64,
    pub tokens_saved_by_dedupe: u64,
    pub worker_compressions: usize,
}

impl TokenMeter {
    pub fn record_turn(
        &mut self,
        usage: &Usage,
        pricing: &ModelPricing,
        prefix_busted: bool,
    ) -> TurnStats {
        let cached = usage.cached_tokens();
        let cache_write = usage
            .prompt_tokens_details
            .as_ref()
            .map(|d| d.cache_write_tokens)
            .unwrap_or(0);
        let uncached_prompt = usage.prompt_tokens.saturating_sub(cached + cache_write);

        let computed_cost = (uncached_prompt as f64) * pricing.prompt
            + (cached as f64) * pricing.cache_read
            + (cache_write as f64) * pricing.cache_write
            + (usage.completion_tokens as f64) * pricing.completion;

        let cost_usd = usage
            .cost
            .filter(|c| *c > 0.0)
            .unwrap_or(computed_cost);

        let stats = TurnStats {
            turn: self.turns.len() + 1,
            prompt_tokens: usage.prompt_tokens,
            cached_tokens: cached,
            cache_write_tokens: cache_write,
            completion_tokens: usage.completion_tokens,
            reasoning_tokens: usage.reasoning_tokens(),
            cost_usd,
            prefix_busted,
        };
        self.turns.push(stats.clone());
        stats
    }

    pub fn record_tool_result(&mut self, tool_name: &str, approx_tokens: u64) {
        self.total_tool_calls += 1;
        *self
            .tool_result_tokens_by_tool
            .entry(tool_name.to_string())
            .or_insert(0) += approx_tokens;
    }

    pub fn total_prompt_tokens(&self) -> u64 {
        self.turns.iter().map(|t| t.prompt_tokens).sum()
    }

    pub fn total_cached_tokens(&self) -> u64 {
        self.turns.iter().map(|t| t.cached_tokens).sum()
    }

    pub fn total_completion_tokens(&self) -> u64 {
        self.turns.iter().map(|t| t.completion_tokens).sum()
    }

    pub fn total_reasoning_tokens(&self) -> u64 {
        self.turns.iter().map(|t| t.reasoning_tokens).sum()
    }

    pub fn total_cost_usd(&self) -> f64 {
        self.turns.iter().map(|t| t.cost_usd).sum()
    }

    pub fn cache_hit_ratio(&self) -> f64 {
        let total = self.total_prompt_tokens();
        if total == 0 {
            0.0
        } else {
            (self.total_cached_tokens() as f64) / (total as f64)
        }
    }

    pub fn last_cache_hit_ratio(&self) -> f64 {
        self.turns
            .last()
            .map(|t| {
                if t.prompt_tokens == 0 {
                    0.0
                } else {
                    (t.cached_tokens as f64) / (t.prompt_tokens as f64)
                }
            })
            .unwrap_or(0.0)
    }

    pub fn format_cost_report(&self, model_id: &str) -> String {
        format!(
            "Model: {model_id}\n\
             Turns: {} | Tool calls: {}\n\
             Input: {} tokens ({} cached = {:.1}%)\n\
             Output: {} tokens ({} reasoning)\n\
             Saved by filter/dedupe: ~{} tokens ({} Worker compressions)\n\
             Total cost: ${:.5}",
            self.turns.len(),
            self.total_tool_calls,
            self.total_prompt_tokens(),
            self.total_cached_tokens(),
            self.cache_hit_ratio() * 100.0,
            self.total_completion_tokens(),
            self.total_reasoning_tokens(),
            self.tokens_saved_by_filter + self.tokens_saved_by_dedupe,
            self.worker_compressions,
            self.total_cost_usd(),
        )
    }

    pub fn format_cache_report(&self) -> String {
        let mut out = format!(
            "Overall cache hit: {:.1}% ({}/{})\n",
            self.cache_hit_ratio() * 100.0,
            self.total_cached_tokens(),
            self.total_prompt_tokens()
        );
        for t in self.turns.iter().rev().take(8).rev() {
            let pct = if t.prompt_tokens == 0 {
                0.0
            } else {
                (t.cached_tokens as f64 / t.prompt_tokens as f64) * 100.0
            };
            let bust = if t.prefix_busted { " [BUST]" } else { "" };
            out.push_str(&format!(
                "  turn {:>2}: {:>6}/{:>6} cached ({:>5.1}%){}\n",
                t.turn, t.cached_tokens, t.prompt_tokens, pct, bust
            ));
        }
        out
    }

    pub fn format_context_report(&self, baseline_tokens: usize, history_msgs: usize) -> String {
        let mut out = format!(
            "Static baseline (system + tools + memory): ~{baseline_tokens} tokens\n\
             History messages: {history_msgs}\n\
             Tool result tokens by tool:\n"
        );
        if self.tool_result_tokens_by_tool.is_empty() {
            out.push_str("  (none yet)\n");
        } else {
            for (name, toks) in &self.tool_result_tokens_by_tool {
                out.push_str(&format!("  {name:<12} ~{toks} tokens\n"));
            }
        }
        out
    }
}
