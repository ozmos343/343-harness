use crate::config::PoolEntry;
use crate::error::ProviderError;
use agy_session::models::{CanonicalSession, ToolCall};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

pub mod anthropic;
pub mod gemini;
pub mod ollama;
pub mod openai;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompletionResponse {
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
    pub input_tokens: Option<usize>,
    pub output_tokens: Option<usize>,
}

#[async_trait]
pub trait ProviderAdapter: Send + Sync {
    async fn complete(
        &self,
        client: &reqwest::Client,
        entry: &PoolEntry,
        api_key: Option<&str>,
        session: &CanonicalSession,
        tools: &[ToolDefinition],
    ) -> Result<CompletionResponse, ProviderError>;
}
