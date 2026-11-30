use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionSource {
    Native,
    AgyImport { original_path: Option<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments_json: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanonicalMessage {
    pub id: String,
    pub role: Role,
    pub content: String,
    #[serde(default)]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default)]
    pub tool_call_id: Option<String>,
    pub timestamp: String,
    #[serde(default)]
    pub provider_entry: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanState {
    pub summary: Option<String>,
    #[serde(default)]
    pub checklist: Vec<String>,
    #[serde(default)]
    pub touched_files: Vec<PathBuf>,
    #[serde(default)]
    pub artifact_paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderEvent {
    pub timestamp: String,
    pub entry_name: String,
    pub model: String,
    pub event_kind: String, // "selected" | "quota_429" | "auth_or_billing" | "timeout_5xx" | "bad_request_400" | "compacted"
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDoc {
    pub name: String,
    pub description: String,
    pub instructions: String,
    pub source_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanonicalSession {
    pub session_id: String,
    pub source: SessionSource,
    pub workspace_root: PathBuf,
    pub created_at: String,
    pub updated_at: String,
    pub system_prompt: String,
    #[serde(default)]
    pub active_skills: Vec<SkillDoc>,
    #[serde(default)]
    pub plan_state: PlanState,
    pub messages: Vec<CanonicalMessage>,
    #[serde(default)]
    pub provider_events: Vec<ProviderEvent>,
}
