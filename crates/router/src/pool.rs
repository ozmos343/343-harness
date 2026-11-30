use crate::adapters::anthropic::AnthropicAdapter;
use crate::adapters::gemini::GeminiAdapter;
use crate::adapters::openai::OpenAIAdapter;
use crate::adapters::{CompletionResponse, ProviderAdapter, ToolDefinition};
use crate::compactor::compact_session_if_needed;
use crate::config::{PoolEntry, RouterConfig};
use crate::error::{ErrorAction, ProviderError};
use crate::health::{load_router_state, save_router_state, RouterState};
use crate::ollama::OllamaRouter;
use agy_session::models::{CanonicalSession, ProviderEvent};
use anyhow::{anyhow, Result};
use chrono::Utc;
use reqwest::Client;
use std::sync::Arc;
use tracing::{debug, info, warn};

use crate::ledger::Ledger;

pub struct PoolRouter {
    pub config: RouterConfig,
    pub state: RouterState,
    pub ledger: Ledger,
    client: Client,
    openai_adapter: Arc<OpenAIAdapter>,
    anthropic_adapter: Arc<AnthropicAdapter>,
    gemini_adapter: Arc<GeminiAdapter>,
    pub ollama: Option<OllamaRouter>,
    pub pinned_entry: Option<String>,
}

impl PoolRouter {
    pub fn new(config: RouterConfig) -> Self {
        let state = load_router_state(None);
        let client = Client::builder()
            .timeout(std::time::Duration::from_secs(120))
            .build()
            .unwrap_or_default();

        let ollama = config
            .local_classifier
            .clone()
            .map(OllamaRouter::new);

        let ledger = Ledger::load(None);

        Self {
            config,
            state,
            ledger,
            client,
            openai_adapter: Arc::new(OpenAIAdapter),
            anthropic_adapter: Arc::new(AnthropicAdapter),
            gemini_adapter: Arc::new(GeminiAdapter),
            ollama,
            pinned_entry: None,
        }
    }

    pub fn select_candidate(
        &self,
        force_entry: Option<&str>,
        requires_tools: bool,
    ) -> Result<&PoolEntry> {
        let now = Utc::now().timestamp() as u64;

        if let Some(target) = force_entry.or(self.pinned_entry.as_deref()) {
            if let Some(entry) = self.config.pool.iter().find(|e| e.name == target) {
                return Ok(entry);
            }
            return Err(anyhow!("Requested provider entry '{}' not found in pool", target));
        }

        let mut available: Vec<&PoolEntry> = self
            .config
            .pool
            .iter()
            .filter(|entry| {
                if requires_tools && !entry.supports_tools {
                    return false;
                }
                // Check if API key is required and present
                if let Some(ref env_var) = entry.api_key_env {
                    if std::env::var(env_var).unwrap_or_default().trim().is_empty() {
                        return false;
                    }
                }
                // Check cooldown
                self.state.is_available(&entry.name, now)
            })
            .collect();

        if available.is_empty() {
            return Err(anyhow!(
                "All provider entries are exhausted, in cooldown, or missing API keys"
            ));
        }

        // Sort by priority ascending (10 before 20)
        available.sort_by_key(|e| e.priority);
        Ok(available[0])
    }

    pub async fn complete(
        &mut self,
        session: &mut CanonicalSession,
        tools: &[ToolDefinition],
        force_entry: Option<&str>,
    ) -> Result<(CompletionResponse, String)> {
        let mut tried_entries = std::collections::HashSet::new();

        loop {
            let candidate = match self.select_candidate(
                if tried_entries.is_empty() { force_entry } else { None },
                !tools.is_empty(),
            ) {
                Ok(c) => c.clone(),
                Err(e) => {
                    return Err(anyhow!(
                        "Inference failed across all available pool entries: {}",
                        e
                    ));
                }
            };

            if tried_entries.contains(&candidate.name) {
                return Err(anyhow!(
                    "All eligible pool candidates were exhausted in this turn."
                ));
            }
            tried_entries.insert(candidate.name.clone());

            // 1. Check & compact session if needed for this candidate's context window
            compact_session_if_needed(
                session,
                candidate.context_window,
                &self.config.routing,
                self.ollama.as_ref(),
            )
            .await;

            let keys = candidate.resolved_keys();
            let keys_to_try: Vec<(Option<String>, String)> = if keys.is_empty() {
                vec![(None, "none".to_string())]
            } else {
                keys.into_iter().map(|(k, a)| (Some(k), a)).collect()
            };

            let adapter: Arc<dyn ProviderAdapter> = match candidate.protocol.as_str() {
                "anthropic" => self.anthropic_adapter.clone(),
                "gemini" => self.gemini_adapter.clone(),
                _ => self.openai_adapter.clone(), // openai, groq, mistral, openrouter, ollama
            };

            let mut all_keys_rate_limited = true;

            for (api_key_opt, key_alias) in &keys_to_try {
                if self.state.is_key_cooling_down(&candidate.name, key_alias) {
                    debug!(
                        "[router] Key '{}' for entry '{}' is currently cooling down. Trying next key.",
                        key_alias, candidate.name
                    );
                    continue;
                }

                all_keys_rate_limited = false;

                info!(
                    "Routing turn to entry '{}' (protocol: {}, model: {}, key: {})",
                    candidate.name, candidate.protocol, candidate.model, key_alias
                );

                let res = adapter
                    .complete(
                        &self.client,
                        &candidate,
                        api_key_opt.as_deref(),
                        session,
                        tools,
                    )
                    .await;

                let now = Utc::now().timestamp() as u64;

                match res {
                    Ok(response) => {
                        self.state.record_success(&candidate.name);
                        self.state.record_key_success(&candidate.name, key_alias);
                        let _ = save_router_state(&self.state, None);

                        let in_tokens = response.input_tokens.unwrap_or(0) as u64;
                        let out_tokens = response.output_tokens.unwrap_or(0) as u64;

                        self.ledger.record(
                            &candidate.name,
                            &candidate.model,
                            key_alias,
                            in_tokens,
                            out_tokens,
                            "success",
                            "agent_step",
                        );
                        let _ = self.ledger.save(None);

                        session.provider_events.push(ProviderEvent {
                            timestamp: Utc::now().to_rfc3339(),
                            entry_name: candidate.name.clone(),
                            model: candidate.model.clone(),
                            event_kind: "selected".to_string(),
                            detail: format!(
                                "Success (key: {}, in_tokens: {:?}, out_tokens: {:?})",
                                key_alias, response.input_tokens, response.output_tokens
                            ),
                        });

                        return Ok((response, candidate.name));
                    }
                    Err(err) => {
                        let action = err.classify(
                            self.config.routing.default_cooldown_secs,
                            self.config.routing.rate_limit_cooldown_secs,
                        );

                        match action {
                            ErrorAction::Failover {
                                cooldown_secs,
                                is_quota: _,
                                event_kind,
                                detail,
                            } => {
                                warn!(
                                    "[router] Entry '{}' with key '{}' hit failover error ({}) -> cooling down key for {}s",
                                    candidate.name, key_alias, detail, cooldown_secs
                                );

                                self.state.record_key_failure(
                                    &candidate.name,
                                    key_alias,
                                    cooldown_secs,
                                    &detail,
                                    None,
                                );
                                let _ = save_router_state(&self.state, None);

                                self.ledger.record(
                                    &candidate.name,
                                    &candidate.model,
                                    key_alias,
                                    0,
                                    0,
                                    "rate_limit_429",
                                    "agent_step",
                                );
                                let _ = self.ledger.save(None);

                                session.provider_events.push(ProviderEvent {
                                    timestamp: Utc::now().to_rfc3339(),
                                    entry_name: candidate.name.clone(),
                                    model: candidate.model.clone(),
                                    event_kind,
                                    detail: format!("Key '{}' failed: {}", key_alias, detail),
                                });

                                // Rotate to next key for this candidate!
                                continue;
                            }
                            ErrorAction::FatalClientError { detail } => {
                                warn!(
                                    "[router] Entry '{}' returned bad request error: {}",
                                    candidate.name, detail
                                );
                                self.ledger.record(
                                    &candidate.name,
                                    &candidate.model,
                                    key_alias,
                                    0,
                                    0,
                                    "client_error_400",
                                    "agent_step",
                                );
                                let _ = self.ledger.save(None);
                                return Err(anyhow!("Provider rejected request: {}", detail));
                            }
                        }
                    }
                }
            }

            if all_keys_rate_limited {
                warn!(
                    "[router] All keys for entry '{}' are currently cooling down. Failing over to next pool entry.",
                    candidate.name
                );
            }

            let now = Utc::now().timestamp() as u64;
            self.state.record_failure(
                &candidate.name,
                None,
                "All keys exhausted or rate limited",
                self.config.routing.rate_limit_cooldown_secs,
                now,
            );
            let _ = save_router_state(&self.state, None);        }
    }
}
