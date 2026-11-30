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
use tracing::{info, warn};

pub struct PoolRouter {
    pub config: RouterConfig,
    pub state: RouterState,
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

        Self {
            config,
            state,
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

            let api_key = candidate
                .api_key_env
                .as_ref()
                .and_then(|var| std::env::var(var).ok());

            let adapter: Arc<dyn ProviderAdapter> = match candidate.protocol.as_str() {
                "anthropic" => self.anthropic_adapter.clone(),
                "gemini" => self.gemini_adapter.clone(),
                _ => self.openai_adapter.clone(), // openai, ollama, etc.
            };

            info!(
                "Routing turn to entry '{}' (protocol: {}, model: {})",
                candidate.name, candidate.protocol, candidate.model
            );

            let res = adapter
                .complete(
                    &self.client,
                    &candidate,
                    api_key.as_deref(),
                    session,
                    tools,
                )
                .await;

            let now = Utc::now().timestamp() as u64;

            match res {
                Ok(response) => {
                    self.state.record_success(&candidate.name);
                    let _ = save_router_state(&self.state, None);

                    session.provider_events.push(ProviderEvent {
                        timestamp: Utc::now().to_rfc3339(),
                        entry_name: candidate.name.clone(),
                        model: candidate.model.clone(),
                        event_kind: "selected".to_string(),
                        detail: format!(
                            "Success (in_tokens: {:?}, out_tokens: {:?})",
                            response.input_tokens, response.output_tokens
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
                            is_quota,
                            event_kind,
                            detail,
                        } => {
                            warn!(
                                "[router] Entry '{}' failed ({}) -> failing over (cooling down for {}s)",
                                candidate.name, detail, cooldown_secs
                            );

                            self.state.record_failure(
                                &candidate.name,
                                None,
                                &detail,
                                cooldown_secs,
                                now,
                            );
                            let _ = save_router_state(&self.state, None);

                            session.provider_events.push(ProviderEvent {
                                timestamp: Utc::now().to_rfc3339(),
                                entry_name: candidate.name.clone(),
                                model: candidate.model.clone(),
                                event_kind,
                                detail,
                            });

                            // Continue loop to failover to next candidate!
                        }
                        ErrorAction::FatalClientError { detail } => {
                            warn!(
                                "[router] Entry '{}' returned bad request error: {}",
                                candidate.name, detail
                            );
                            return Err(anyhow!("Client request error (HTTP 400): {}", detail));
                        }
                    }
                }
            }
        }
    }
}
