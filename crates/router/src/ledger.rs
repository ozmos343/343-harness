use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tracing::{debug, info};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LedgerRecord {
    pub id: String,
    pub timestamp: String,
    pub provider_entry: String,
    pub model: String,
    pub key_alias: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub estimated_cost_usd: f64,
    pub status: String, // "success", "rate_limit_429", "error_5xx", "client_error_400"
    pub turn_type: String, // "agent_step", "classifier", "compaction"
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Ledger {
    pub records: Vec<LedgerRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProviderUsageSummary {
    pub total_calls: u64,
    pub successful_calls: u64,
    pub rate_limit_429_calls: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub estimated_cost_usd: f64,
    pub key_breakdown: HashMap<String, KeyUsageSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct KeyUsageSummary {
    pub total_calls: u64,
    pub successful_calls: u64,
    pub rate_limit_429_calls: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub estimated_cost_usd: f64,
    pub last_used: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LedgerStats {
    pub total_calls: u64,
    pub total_prompt_tokens: u64,
    pub total_completion_tokens: u64,
    pub total_tokens: u64,
    pub total_estimated_cost_usd: f64,
    pub calls_today: u64,
    pub tokens_today: u64,
    pub cost_today: f64,
    pub by_provider: HashMap<String, ProviderUsageSummary>,
}

pub fn default_ledger_path(workspace: Option<&Path>) -> PathBuf {
    if let Some(ws) = workspace {
        let ws_ledger = ws.join(".harness").join("ledger.json");
        if ws_ledger.exists() {
            return ws_ledger;
        }
    }

    let global_path = if let Some(appdata) = dirs::config_dir() {
        appdata.join("harness").join("ledger.json")
    } else if let Some(home) = dirs::home_dir() {
        home.join(".config").join("harness").join("ledger.json")
    } else {
        PathBuf::from("ledger.json")
    };

    if global_path.exists() {
        return global_path;
    }

    if let Some(ws) = workspace {
        return ws.join(".harness").join("ledger.json");
    }

    global_path
}

impl Ledger {
    pub fn load(path: Option<&Path>) -> Self {
        let target = path.map(|p| p.to_path_buf()).unwrap_or_else(|| default_ledger_path(None));
        if !target.exists() {
            return Self::default();
        }

        match std::fs::read_to_string(&target) {
            Ok(content) => serde_json::from_str(&content).unwrap_or_default(),
            Err(e) => {
                debug!("Failed to read ledger from {:?}: {}", target, e);
                Self::default()
            }
        }
    }

    pub fn save(&self, path: Option<&Path>) -> Result<()> {
        let target = path.map(|p| p.to_path_buf()).unwrap_or_else(|| default_ledger_path(None));
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("Failed to create ledger directory at {:?}", parent))?;
        }

        let serialized = serde_json::to_string_pretty(self)
            .context("Failed to serialize ledger to JSON")?;
        std::fs::write(&target, serialized)
            .with_context(|| format!("Failed to write ledger to {:?}", target))?;
        Ok(())
    }

    pub fn record(
        &mut self,
        provider_entry: &str,
        model: &str,
        key_alias: &str,
        prompt_tokens: u64,
        completion_tokens: u64,
        status: &str,
        turn_type: &str,
    ) {
        let total_tokens = prompt_tokens + completion_tokens;
        let estimated_cost_usd = estimate_cost(model, prompt_tokens, completion_tokens);

        let rec = LedgerRecord {
            id: format!("rec_{}", Utc::now().timestamp_millis()),
            timestamp: Utc::now().to_rfc3339(),
            provider_entry: provider_entry.to_string(),
            model: model.to_string(),
            key_alias: key_alias.to_string(),
            prompt_tokens,
            completion_tokens,
            total_tokens,
            estimated_cost_usd,
            status: status.to_string(),
            turn_type: turn_type.to_string(),
        };

        self.records.push(rec);
    }

    pub fn compute_stats(&self) -> LedgerStats {
        let mut stats = LedgerStats::default();
        let today_prefix = Utc::now().format("%Y-%m-%d").to_string();

        for r in &self.records {
            stats.total_calls += 1;
            stats.total_prompt_tokens += r.prompt_tokens;
            stats.total_completion_tokens += r.completion_tokens;
            stats.total_tokens += r.total_tokens;
            stats.total_estimated_cost_usd += r.estimated_cost_usd;

            let is_today = r.timestamp.starts_with(&today_prefix);
            if is_today {
                stats.calls_today += 1;
                stats.tokens_today += r.total_tokens;
                stats.cost_today += r.estimated_cost_usd;
            }

            let prov = stats.by_provider.entry(r.provider_entry.clone()).or_default();
            prov.total_calls += 1;
            if r.status == "success" {
                prov.successful_calls += 1;
            } else if r.status.contains("429") || r.status.contains("rate_limit") {
                prov.rate_limit_429_calls += 1;
            }
            prov.prompt_tokens += r.prompt_tokens;
            prov.completion_tokens += r.completion_tokens;
            prov.total_tokens += r.total_tokens;
            prov.estimated_cost_usd += r.estimated_cost_usd;

            let key_sum = prov.key_breakdown.entry(r.key_alias.clone()).or_default();
            key_sum.total_calls += 1;
            if r.status == "success" {
                key_sum.successful_calls += 1;
            } else if r.status.contains("429") || r.status.contains("rate_limit") {
                key_sum.rate_limit_429_calls += 1;
            }
            key_sum.prompt_tokens += r.prompt_tokens;
            key_sum.completion_tokens += r.completion_tokens;
            key_sum.total_tokens += r.total_tokens;
            key_sum.estimated_cost_usd += r.estimated_cost_usd;
            key_sum.last_used = Some(r.timestamp.clone());
        }

        stats
    }
}

pub fn mask_key(key: &str) -> String {
    if key.len() <= 8 {
        return "****".to_string();
    }
    format!("{}...{}", &key[..4], &key[key.len() - 4..])
}

/// Rough pricing estimation per 1M tokens (USD)
pub fn estimate_cost(model: &str, in_tokens: u64, out_tokens: u64) -> f64 {
    let (in_per_m, out_per_m) = match model {
        m if m.contains("gemini-2.0-flash") || m.contains("gemini-1.5-flash") => (0.10, 0.40),
        m if m.contains("gemini-1.5-pro") || m.contains("gemini-2.5-pro") => (1.25, 5.00),
        m if m.contains("claude-3-5-sonnet") => (3.00, 15.00),
        m if m.contains("claude-3-5-haiku") => (0.80, 4.00),
        m if m.contains("llama-3.3-70b") => (0.59, 0.79), // Groq pricing
        m if m.contains("mixtral-8x7b") => (0.24, 0.24),  // Groq pricing
        m if m.contains("codestral") => (0.30, 0.90),      // Mistral Codestral
        m if m.contains("mistral-large") => (2.00, 6.00),
        m if m.contains("deepseek-chat") || m.contains("deepseek-coder") => (0.14, 0.28),
        _ => (0.50, 1.50), // generic average estimate
    };

    let cost_in = (in_tokens as f64 / 1_000_000.0) * in_per_m;
    let cost_out = (out_tokens as f64 / 1_000_000.0) * out_per_m;
    cost_in + cost_out
}
