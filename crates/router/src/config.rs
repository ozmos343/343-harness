use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouterConfig {
    #[serde(default)]
    pub routing: RoutingConfig,
    #[serde(default)]
    pub pool: Vec<PoolEntry>,
    #[serde(default)]
    pub local_classifier: Option<LocalClassifierConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutingConfig {
    #[serde(default = "default_cooldown_secs")]
    pub default_cooldown_secs: u64,
    #[serde(default = "default_rate_limit_cooldown_secs")]
    pub rate_limit_cooldown_secs: u64,
    #[serde(default = "default_compact_threshold_ratio")]
    pub compact_threshold_ratio: f32,
    #[serde(default = "default_keep_recent_messages")]
    pub keep_recent_messages: usize,
}

fn default_cooldown_secs() -> u64 {
    300
}
fn default_rate_limit_cooldown_secs() -> u64 {
    90
}
fn default_compact_threshold_ratio() -> f32 {
    0.80
}
fn default_keep_recent_messages() -> usize {
    12
}

impl Default for RoutingConfig {
    fn default() -> Self {
        Self {
            default_cooldown_secs: default_cooldown_secs(),
            rate_limit_cooldown_secs: default_rate_limit_cooldown_secs(),
            compact_threshold_ratio: default_compact_threshold_ratio(),
            keep_recent_messages: default_keep_recent_messages(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalClassifierConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_ollama_url")]
    pub base_url: String,
    #[serde(default = "default_ollama_model")]
    pub model: String,
    #[serde(default = "default_ollama_purpose")]
    pub purpose: String, // "intent_routing" | "compaction_summarizer"
}

fn default_true() -> bool {
    true
}
fn default_ollama_url() -> String {
    "http://127.0.0.1:11434".to_string()
}
fn default_ollama_model() -> String {
    "phi4-mini:latest".to_string()
}
fn default_ollama_purpose() -> String {
    "intent_routing".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PoolEntry {
    pub name: String,
    pub protocol: String, // "openai" | "anthropic" | "gemini" | "ollama"
    pub base_url: String,
    #[serde(default)]
    pub api_key_env: Option<String>,
    pub model: String,
    #[serde(default = "default_context_window")]
    pub context_window: usize,
    #[serde(default = "default_true")]
    pub supports_tools: bool,
    #[serde(default = "default_priority")]
    pub priority: u32,
}

fn default_context_window() -> usize {
    128000
}
fn default_priority() -> u32 {
    100
}

pub fn default_config_path() -> PathBuf {
    if let Some(appdata) = dirs::config_dir() {
        appdata.join("harness").join("providers.toml")
    } else if let Some(home) = dirs::home_dir() {
        home.join(".config").join("harness").join("providers.toml")
    } else {
        PathBuf::from("providers.toml")
    }
}

pub fn load_router_config(custom_path: Option<&Path>) -> Result<RouterConfig> {
    let path = match custom_path {
        Some(p) => p.to_path_buf(),
        None => {
            let p = default_config_path();
            if !p.exists() {
                // If default does not exist, check local workspace providers.toml
                let local = PathBuf::from("providers.toml");
                if local.exists() {
                    local
                } else {
                    return Ok(generate_sample_config());
                }
            } else {
                p
            }
        }
    };

    if !path.exists() {
        return Ok(generate_sample_config());
    }

    let content = std::fs::read_to_string(&path)
        .with_context(|| format!("Failed to read provider config from {:?}", path))?;
    let config: RouterConfig = toml::from_str(&content)
        .with_context(|| format!("Failed to parse TOML in {:?}", path))?;

    Ok(config)
}

pub fn generate_sample_config() -> RouterConfig {
    RouterConfig {
        routing: RoutingConfig::default(),
        local_classifier: Some(LocalClassifierConfig {
            enabled: true,
            base_url: "http://127.0.0.1:11434".to_string(),
            model: "phi4-mini:latest".to_string(),
            purpose: "intent_routing".to_string(),
        }),
        pool: vec![
            PoolEntry {
                name: "gemini-flash".to_string(),
                protocol: "gemini".to_string(),
                base_url: "https://generativelanguage.googleapis.com/v1beta".to_string(),
                api_key_env: Some("GEMINI_API_KEY".to_string()),
                model: "gemini-2.5-flash".to_string(),
                context_window: 1000000,
                supports_tools: true,
                priority: 10,
            },
            PoolEntry {
                name: "anthropic-claude".to_string(),
                protocol: "anthropic".to_string(),
                base_url: "https://api.anthropic.com/v1".to_string(),
                api_key_env: Some("ANTHROPIC_API_KEY".to_string()),
                model: "claude-3-5-sonnet-20241022".to_string(),
                context_window: 200000,
                supports_tools: true,
                priority: 20,
            },
            PoolEntry {
                name: "local-ollama-fallback".to_string(),
                protocol: "ollama".to_string(),
                base_url: "http://127.0.0.1:11434/v1".to_string(),
                api_key_env: None,
                model: "llama3.1:8b".to_string(),
                context_window: 16000,
                supports_tools: true,
                priority: 90,
            },
        ],
    }
}
