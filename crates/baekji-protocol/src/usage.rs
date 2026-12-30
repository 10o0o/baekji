use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub reasoning: u64,
    #[serde(default, rename = "cacheRead")]
    pub cache_read: u64,
    #[serde(default, rename = "cacheWrite")]
    pub cache_write: u64,
}

impl TokenUsage {
    pub fn total_prompt(&self) -> u64 {
        self.input + self.cache_read + self.cache_write
    }

    pub fn total(&self) -> u64 {
        self.input + self.output + self.reasoning + self.cache_read + self.cache_write
    }

    pub fn add_assign(&mut self, other: &Self) {
        self.input = self.input.saturating_add(other.input);
        self.output = self.output.saturating_add(other.output);
        self.reasoning = self.reasoning.saturating_add(other.reasoning);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.cache_write = self.cache_write.saturating_add(other.cache_write);
    }
}

#[derive(Debug, Clone, Default)]
pub struct CacheMeter {
    pub turns: usize,
    pub total: TokenUsage,
    pub max_context_tokens: u64,
    pub last_context_tokens: u64,
    pub total_cost_usd: f64,
}

impl CacheMeter {
    pub fn record(&mut self, usage: &TokenUsage) {
        self.record_with_model("", usage);
    }

    pub fn record_with_model(&mut self, canonical_model: &str, usage: &TokenUsage) {
        self.turns += 1;
        self.total.add_assign(usage);
        let prompt_tokens = usage.total_prompt();
        self.last_context_tokens = prompt_tokens;
        self.max_context_tokens = self.max_context_tokens.max(prompt_tokens);
        self.total_cost_usd += estimate_cost_usd(canonical_model, usage);
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn hit_rate_pct(&self) -> f64 {
        let prompt = self.total.total_prompt();
        if prompt == 0 {
            0.0
        } else {
            (self.total.cache_read as f64 / prompt as f64) * 100.0
        }
    }

    pub fn format_badge(&self) -> String {
        if self.turns == 0 {
            "cache: --".to_string()
        } else {
            format!("cache: {:.0}% ({}t)", self.hit_rate_pct(), self.turns)
        }
    }

    pub fn format_cost_badge(&self) -> String {
        if self.total_cost_usd <= 0.0 {
            "$0.000".to_string()
        } else if self.total_cost_usd < 0.01 {
            format!("${:.4}", self.total_cost_usd)
        } else {
            format!("${:.3}", self.total_cost_usd)
        }
    }
}

/// Estimates API-equivalent USD cost using reference rates from `bench/price_sheet.json`
/// (per 1M tokens; reasoning tokens billed at output rate; local models = $0).
pub fn estimate_cost_usd(canonical_model: &str, usage: &TokenUsage) -> f64 {
    let key = canonical_model.trim().to_ascii_lowercase();
    if key.is_empty() || key.starts_with("local-") {
        return 0.0;
    }
    let (in_rate, out_rate, cr_rate, cw_rate) = match key.as_str() {
        "opencode-go/deepseek-v4.1-flash" => (0.15, 0.60, 0.003, 0.0),
        "vercel/deepseek/deepseek-v4.1-flash-1214" => (0.25, 1.00, 0.005, 0.0),
        "vercel/deepseek/deepseek-v4.1-flash" => (0.30, 1.20, 0.007, 0.0),
        "opencode-go/glm-5.3-flash" | "vercel/zai/glm-5.3-flash" => (0.15, 0.50, 0.03, 0.0),
        "openai-codex/gpt-6.2-sol" | "openai/gpt-6.2-sol" => (2.00, 10.00, 0.10, 2.50),
        "openai-codex/gpt-6.3-astra" | "openai/gpt-6.3-astra" => (8.00, 40.00, 0.40, 0.0),
        "claude-agent/opus" | "vercel/anthropic/claude-opus-5.6" => (4.00, 20.00, 0.20, 5.00),
        "claude-agent/sonnet" | "vercel/anthropic/claude-sonnet-5.6" => (2.00, 10.00, 0.10, 2.50),
        other if other.contains("deepseek") => (0.20, 0.80, 0.005, 0.0),
        other if other.contains("gpt-6.3") => (8.00, 40.00, 0.40, 0.0),
        other if other.contains("gpt-6.2") => (2.00, 10.00, 0.10, 2.50),
        other if other.contains("glm-5.3") => (0.15, 0.50, 0.03, 0.0),
        _ => (0.50, 2.00, 0.05, 0.0),
    };
    let out_and_reason = usage.output.saturating_add(usage.reasoning) as f64;
    (usage.input as f64 * in_rate
        + out_and_reason * out_rate
        + usage.cache_read as f64 * cr_rate
        + usage.cache_write as f64 * cw_rate)
        / 1_000_000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_reference_cost_and_formats_badges() {
        let mut meter = CacheMeter::default();
        meter.record_with_model(
            "opencode-go/deepseek-v4.1-flash",
            &TokenUsage {
                input: 10_000,
                output: 2_000,
                reasoning: 500,
                cache_read: 90_000,
                cache_write: 0,
            },
        );
        // 10k*0.15 + 2.5k*0.60 + 90k*0.003 = 1500 + 1500 + 270 = 3270 / 1e6 = $0.00327
        assert!((meter.total_cost_usd - 0.00327).abs() < 1e-9);
        assert_eq!(meter.format_cost_badge(), "$0.0033");
        assert_eq!(meter.last_context_tokens, 100_000);
    }
}
