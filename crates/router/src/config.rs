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
pub struct KeyConfig {
    pub key: String,
    #[serde(default)]
    pub alias: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PoolEntry {
    pub name: String,
    pub protocol: String, // "openai" | "anthropic" | "gemini" | "ollama"
    pub base_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub api_keys: Vec<String>,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub api_key_envs: Vec<String>,
    #[serde(default)]
    pub key_aliases: std::collections::HashMap<String, String>,
    pub model: String,
    #[serde(default = "default_context_window")]
    pub context_window: usize,
    #[serde(default = "default_true")]
    pub supports_tools: bool,
    #[serde(default = "default_priority")]
    pub priority: u32,
}

impl PoolEntry {
    /// Return all candidate API keys configured for this entry (from literals and env vars)
    pub fn resolved_keys(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();

        // 1. Literal api_keys list
        for (idx, k) in self.api_keys.iter().enumerate() {
            if !k.is_empty() {
                let alias = self.key_aliases.get(k)
                    .or_else(|| self.key_aliases.get(&format!("key_{}", idx)))
                    .cloned()
                    .unwrap_or_else(|| format!("{}_key{}", self.name, idx + 1));
                out.push((k.clone(), alias));
            }
        }

        // 2. Single literal api_key
        if let Some(ref k) = self.api_key {
            if !k.is_empty() && !out.iter().any(|(existing, _)| existing == k) {
                let alias = self.key_aliases.get(k).cloned().unwrap_or_else(|| format!("{}_key", self.name));
                out.push((k.clone(), alias));
            }
        }

        // 3. Multiple env vars
        for var in &self.api_key_envs {
            if let Ok(val) = std::env::var(var) {
                if !val.is_empty() && !out.iter().any(|(existing, _)| existing == &val) {
                    out.push((val, var.clone()));
                }
            }
        }

        // 4. Single env var
        if let Some(ref var) = self.api_key_env {
            if let Ok(val) = std::env::var(var) {
                if !val.is_empty() && !out.iter().any(|(existing, _)| existing == &val) {
                    out.push((val, var.clone()));
                }
            }
        }

        out
    }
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
            let local_harness = PathBuf::from(".harness").join("providers.toml");
            let local = PathBuf::from("providers.toml");
            let default_p = default_config_path();
            if local_harness.exists() {
                local_harness
            } else if local.exists() {
                local
            } else if default_p.exists() {
                default_p
            } else {
                return Ok(generate_sample_config());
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
                api_key: None,
                api_keys: Vec::new(),
                api_key_envs: Vec::new(),
                key_aliases: std::collections::HashMap::new(),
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
                api_key: None,
                api_keys: Vec::new(),
                api_key_envs: Vec::new(),
                key_aliases: std::collections::HashMap::new(),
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
                api_key: None,
                api_keys: Vec::new(),
                api_key_envs: Vec::new(),
                key_aliases: std::collections::HashMap::new(),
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
