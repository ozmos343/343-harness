use super::{CompletionResponse, ProviderAdapter, ToolDefinition};
use crate::config::PoolEntry;
use crate::error::ProviderError;
use agy_session::models::{CanonicalMessage, CanonicalSession, Role, ToolCall};
use async_trait::async_trait;
use serde_json::{json, Value};
use tracing::{debug, warn};

pub struct AnthropicAdapter;

#[async_trait]
impl ProviderAdapter for AnthropicAdapter {
    async fn complete(
        &self,
        client: &reqwest::Client,
        entry: &PoolEntry,
        api_key: Option<&str>,
        session: &CanonicalSession,
        tools: &[ToolDefinition],
    ) -> Result<CompletionResponse, ProviderError> {
        let base = entry.base_url.trim_end_matches('/');
        let url = if base.ends_with("/messages") {
            base.to_string()
        } else {
            format!("{}/messages", base)
        };

        let mut req_messages: Vec<Value> = Vec::new();
        let mut pending_user_blocks: Vec<Value> = Vec::new();

        // Anthropic requires strictly alternating user and assistant messages.
        // Tool results are packaged inside a user message.
        for msg in &session.messages {
            match msg.role {
                Role::System => {
                    // System prompt is handled top-level in Anthropic
                }
                Role::User => {
                    if !pending_user_blocks.is_empty() {
                        req_messages.push(json!({
                            "role": "user",
                            "content": pending_user_blocks.clone()
                        }));
                        pending_user_blocks.clear();
                    }
                    req_messages.push(json!({
                        "role": "user",
                        "content": msg.content
                    }));
                }
                Role::Assistant => {
                    if !pending_user_blocks.is_empty() {
                        req_messages.push(json!({
                            "role": "user",
                            "content": pending_user_blocks.clone()
                        }));
                        pending_user_blocks.clear();
                    }

                    let mut content_blocks = Vec::new();
                    if !msg.content.is_empty() {
                        content_blocks.push(json!({
                            "type": "text",
                            "text": msg.content
                        }));
                    }
                    for tc in &msg.tool_calls {
                        content_blocks.push(json!({
                            "type": "tool_use",
                            "id": tc.id,
                            "name": tc.name,
                            "input": tc.arguments_json
                        }));
                    }
                    req_messages.push(json!({
                        "role": "assistant",
                        "content": content_blocks
                    }));
                }
                Role::Tool => {
                    pending_user_blocks.push(json!({
                        "type": "tool_result",
                        "tool_use_id": msg.tool_call_id.clone().unwrap_or_else(|| "call_0".to_string()),
                        "content": msg.content
                    }));
                }
            }
        }

        if !pending_user_blocks.is_empty() {
            req_messages.push(json!({
                "role": "user",
                "content": pending_user_blocks
            }));
        }

        // Ensure messages list is non-empty and starts with user
        if req_messages.is_empty() {
            req_messages.push(json!({
                "role": "user",
                "content": "Begin task."
            }));
        }

        let mut body = json!({
            "model": entry.model,
            "max_tokens": 8192,
            "messages": req_messages,
        });

        if !session.system_prompt.is_empty() {
            body["system"] = json!(session.system_prompt);
        }

        if entry.supports_tools && !tools.is_empty() {
            let tools_json: Vec<Value> = tools
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "input_schema": t.parameters
                    })
                })
                .collect();
            body["tools"] = json!(tools_json);
        }

        let mut req = client
            .post(&url)
            .header("anthropic-version", "2023-06-01")
            .json(&body);

        if let Some(key) = api_key {
            req = req.header("x-api-key", key);
        }

        debug!("Sending Anthropic request to {}", url);

        let res = req.send().await.map_err(|e| ProviderError::Network {
            message: e.to_string(),
        })?;

        let status = res.status().as_u16();
        let headers = res.headers().clone();

        if !res.status().is_success() {
            let text = res.text().await.unwrap_or_default();
            let retry_after = headers
                .get("retry-after")
                .and_then(|h| h.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok());

            if status == 429 || status == 529 || text.contains("rate_limit_error") || text.contains("overloaded_error") {
                return Err(ProviderError::RateLimitOrQuota {
                    status,
                    retry_after,
                    message: text,
                });
            } else if status >= 500 {
                return Err(ProviderError::ServerFault {
                    status,
                    message: text,
                });
            } else if status == 401 || status == 403 {
                return Err(ProviderError::AuthOrBilling {
                    status,
                    message: text,
                });
            } else if status == 400 {
                return Err(ProviderError::BadRequest {
                    status,
                    message: text,
                });
            } else {
                return Err(ProviderError::Other(format!(
                    "HTTP {}: {}",
                    status, text
                )));
            }
        }

        let res_json: Value = res.json().await.map_err(|e| ProviderError::Other(e.to_string()))?;

        let mut text_parts = Vec::new();
        let mut tool_calls = Vec::new();

        if let Some(content_arr) = res_json.get("content").and_then(|c| c.as_array()) {
            for block in content_arr {
                let block_type = block.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if block_type == "text" {
                    if let Some(t) = block.get("text").and_then(|v| v.as_str()) {
                        text_parts.push(t);
                    }
                } else if block_type == "tool_use" {
                    let id = block.get("id").and_then(|v| v.as_str()).unwrap_or("call_gen").to_string();
                    let name = block.get("name").and_then(|v| v.as_str()).unwrap_or("unknown").to_string();
                    let input = block.get("input").cloned().unwrap_or(Value::Null);

                    tool_calls.push(ToolCall {
                        id,
                        name,
                        arguments_json: input,
                    });
                }
            }
        }

        let input_tokens = res_json
            .get("usage")
            .and_then(|u| u.get("input_tokens"))
            .and_then(|v| v.as_u64())
            .map(|v| v as usize);

        let output_tokens = res_json
            .get("usage")
            .and_then(|u| u.get("output_tokens"))
            .and_then(|v| v.as_u64())
            .map(|v| v as usize);

        Ok(CompletionResponse {
            content: text_parts.join("\n"),
            tool_calls,
            input_tokens,
            output_tokens,
        })
    }
}
