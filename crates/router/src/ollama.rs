use crate::config::LocalClassifierConfig;
use agy_session::models::CanonicalMessage;
use anyhow::{Context, Result};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tracing::{debug, info, warn};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TaskComplexity {
    SimpleQuery,
    SearchLookup,
    DeepCoding,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntentClassification {
    pub complexity: TaskComplexity,
    pub recommended_tier: String, // "fast" | "capable"
    pub reason: String,
}

pub struct OllamaRouter {
    config: LocalClassifierConfig,
    client: Client,
}

impl OllamaRouter {
    pub fn new(config: LocalClassifierConfig) -> Self {
        Self {
            config,
            client: Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()
                .unwrap_or_default(),
        }
    }

    pub async fn classify_intent(&self, prompt: &str) -> IntentClassification {
        if !self.config.enabled {
            return self.heuristic_fallback(prompt);
        }

        let base = self.config.base_url.trim_end_matches('/');
        let url = format!("{}/api/generate", base);

        let system_instruction = "You are a fast task router for a coding agent. Classify the user prompt as either:
FAST (for simple questions, file lookups, short diffs, formatting, or single-step edits)
CAPABLE (for multi-file architecture, complex refactoring, full feature implementation, or deep debugging).
Reply ONLY in JSON: {\"tier\": \"FAST\"|\"CAPABLE\", \"reason\": \"<brief>\"}";

        let body = json!({
            "model": self.config.model,
            "prompt": format!("{}\n\nUser Prompt: {}", system_instruction, prompt),
            "stream": false,
            "format": "json"
        });

        match self.client.post(&url).json(&body).send().await {
            Ok(res) if res.status().is_success() => {
                if let Ok(res_json) = res.json::<serde_json::Value>().await {
                    if let Some(resp_str) = res_json.get("response").and_then(|r| r.as_str()) {
                        if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(resp_str) {
                            let tier = parsed.get("tier").and_then(|t| t.as_str()).unwrap_or("CAPABLE");
                            let reason = parsed.get("reason").and_then(|r| r.as_str()).unwrap_or("Ollama classification").to_string();

                            let complexity = if tier == "FAST" {
                                TaskComplexity::SimpleQuery
                            } else {
                                TaskComplexity::DeepCoding
                            };

                            info!("Local Ollama routed task to tier '{}': {}", tier, reason);
                            return IntentClassification {
                                complexity,
                                recommended_tier: if tier == "FAST" { "fast".to_string() } else { "capable".to_string() },
                                reason,
                            };
                        }
                    }
                }
                self.heuristic_fallback(prompt)
            }
            Ok(_) => {
                self.heuristic_fallback(prompt)
            }
            Err(e) => {
                debug!("Ollama router unavailable ({}), using heuristic fallback", e);
                self.heuristic_fallback(prompt)
            }
        }
    }

    pub async fn summarize_messages(&self, messages: &[CanonicalMessage]) -> Result<String> {
        let base = self.config.base_url.trim_end_matches('/');
        let url = format!("{}/api/generate", base);

        let mut lines = Vec::new();
        for m in messages {
            lines.push(format!("{:?}: {}", m.role, m.content));
        }
        let transcript = lines.join("\n");

        let prompt = format!(
            "Summarize the following agent conversation history into 4-6 concise bullet points focusing on decisions, files modified, and unfinished tasks:\n\n{}",
            transcript
        );

        let body = json!({
            "model": self.config.model,
            "prompt": prompt,
            "stream": false
        });

        let res = self.client.post(&url).json(&body).send().await
            .context("Failed to connect to local Ollama for compaction")?;
        let res_json: serde_json::Value = res.json().await?;

        let summary = res_json.get("response")
            .and_then(|r| r.as_str())
            .unwrap_or("History summarized by local router.")
            .to_string();

        Ok(summary)
    }

    fn heuristic_fallback(&self, prompt: &str) -> IntentClassification {
        let lower = prompt.to_lowercase();
        if lower.contains("refactor") || lower.contains("architect") || lower.contains("spec") || lower.contains("implement") {
            IntentClassification {
                complexity: TaskComplexity::DeepCoding,
                recommended_tier: "capable".to_string(),
                reason: "Keyword heuristic detected complex implementation".to_string(),
            }
        } else {
            IntentClassification {
                complexity: TaskComplexity::SimpleQuery,
                recommended_tier: "fast".to_string(),
                reason: "Default heuristic selection".to_string(),
            }
        }
    }
}
