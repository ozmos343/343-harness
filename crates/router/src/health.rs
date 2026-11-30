use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tracing::{debug, info};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RouterState {
    pub entries: HashMap<String, EntryHealth>,
    #[serde(default)]
    pub keys: HashMap<String, EntryHealth>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EntryHealth {
    pub cooldown_until_unix: Option<u64>,
    pub consecutive_failures: u32,
    pub last_error: Option<String>,
    pub last_status: Option<u16>,
}


pub fn default_state_path() -> PathBuf {
    if let Some(appdata) = dirs::config_dir() {
        appdata.join("harness").join("state.json")
    } else if let Some(home) = dirs::home_dir() {
        home.join(".config").join("harness").join("state.json")
    } else {
        PathBuf::from("state.json")
    }
}

pub fn load_router_state(path: Option<&Path>) -> RouterState {
    let target = path.map(|p| p.to_path_buf()).unwrap_or_else(default_state_path);
    if !target.exists() {
        return RouterState::default();
    }

    match std::fs::read_to_string(&target) {
        Ok(content) => serde_json::from_str(&content).unwrap_or_default(),
        Err(e) => {
            debug!("Failed to read router state from {:?}: {}", target, e);
            RouterState::default()
        }
    }
}

pub fn save_router_state(state: &RouterState, path: Option<&Path>) -> Result<()> {
    let target = path.map(|p| p.to_path_buf()).unwrap_or_else(default_state_path);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create state directory at {:?}", parent))?;
    }

    let json = serde_json::to_string_pretty(state)?;
    std::fs::write(&target, json)
        .with_context(|| format!("Failed to write state file at {:?}", target))?;
    Ok(())
}

impl RouterState {
    pub fn is_key_cooling_down(&self, entry_name: &str, key_alias: &str) -> bool {
        let key_id = format!("{}:{}", entry_name, key_alias);
        if let Some(h) = self.keys.get(&key_id) {
            let now = chrono::Utc::now().timestamp() as u64;
            if let Some(until) = h.cooldown_until_unix {
                return now < until;
            }
        }
        false
    }

    pub fn record_key_failure(
        &mut self,
        entry_name: &str,
        key_alias: &str,
        cooldown_secs: u64,
        error: &str,
        status: Option<u16>,
    ) {
        let key_id = format!("{}:{}", entry_name, key_alias);
        let h = self.keys.entry(key_id).or_default();
        h.consecutive_failures += 1;
        let now = chrono::Utc::now().timestamp() as u64;
        let effective_cooldown = cooldown_secs * (1 << (h.consecutive_failures.min(5) - 1));
        h.cooldown_until_unix = Some(now + effective_cooldown);
        h.last_error = Some(error.to_string());
        h.last_status = status;
        info!(
            "[health] Key '{}' ({}) cooled down for {}s (failures: {})",
            key_alias, entry_name, effective_cooldown, h.consecutive_failures
        );
    }

    pub fn record_key_success(&mut self, entry_name: &str, key_alias: &str) {
        let key_id = format!("{}:{}", entry_name, key_alias);
        if let Some(h) = self.keys.get_mut(&key_id) {
            h.consecutive_failures = 0;
            h.cooldown_until_unix = None;
            h.last_error = None;
        }
    }

    pub fn is_available(&self, entry_name: &str, now_unix: u64) -> bool {
        if let Some(health) = self.entries.get(entry_name) {
            if let Some(until) = health.cooldown_until_unix {
                return now_unix >= until;
            }
        }
        true
    }

    pub fn remaining_cooldown_secs(&self, entry_name: &str, now_unix: u64) -> u64 {
        if let Some(health) = self.entries.get(entry_name) {
            if let Some(until) = health.cooldown_until_unix {
                if until > now_unix {
                    return until - now_unix;
                }
            }
        }
        0
    }

    pub fn record_success(&mut self, entry_name: &str) {
        let health = self.entries.entry(entry_name.to_string()).or_default();
        health.consecutive_failures = 0;
        health.cooldown_until_unix = None;
        health.last_error = None;
        health.last_status = Some(200);
    }

    pub fn record_failure(
        &mut self,
        entry_name: &str,
        status: Option<u16>,
        err: &str,
        cooldown_secs: u64,
        now_unix: u64,
    ) {
        let health = self.entries.entry(entry_name.to_string()).or_default();
        health.consecutive_failures += 1;
        health.last_error = Some(err.to_string());
        health.last_status = status;

        let multiplier = 2u64.pow(health.consecutive_failures.min(5));
        let total_cooldown = cooldown_secs.saturating_mul(multiplier);
        health.cooldown_until_unix = Some(now_unix + total_cooldown);

        info!(
            "Entry '{}' cooled down for {}s (failures: {}, status: {:?})",
            entry_name, total_cooldown, health.consecutive_failures, status
        );
    }
}
