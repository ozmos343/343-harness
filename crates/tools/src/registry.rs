use crate::builtin::{
    GlobSearchTool, GrepSearchTool, ListDirTool, PatchFileTool, ReadFileTool, RunShellTool,
    UpdateFocusTool, UpdateStepsTool, WriteFileTool,
};
use crate::definition::{Tool, ToolExecutionResult};
use crate::gate::{ApprovalRequirement, PermissionGate, PermissionPolicy};
use crate::mcp::{discover_mcp_configs, McpProcessClient, McpToolWrapper};
use router::adapters::ToolDefinition;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use tracing::{debug, info, warn};

pub struct ToolRegistry {
    tools: HashMap<String, Arc<dyn Tool>>,
    gate: PermissionGate,
}

impl ToolRegistry {
    pub fn new(policy: PermissionPolicy) -> Self {
        let mut registry = Self {
            tools: HashMap::new(),
            gate: PermissionGate::new(policy),
        };

        registry.register_builtin();
        registry
    }

    fn register_builtin(&mut self) {
        self.register_tool(Arc::new(ReadFileTool));
        self.register_tool(Arc::new(WriteFileTool));
        self.register_tool(Arc::new(PatchFileTool));
        self.register_tool(Arc::new(ListDirTool));
        self.register_tool(Arc::new(GlobSearchTool));
        self.register_tool(Arc::new(GrepSearchTool));
        self.register_tool(Arc::new(RunShellTool));
        self.register_tool(Arc::new(UpdateStepsTool));
        self.register_tool(Arc::new(UpdateFocusTool));
    }

    pub fn register_tool(&mut self, tool: Arc<dyn Tool>) {
        self.tools.insert(tool.name().to_string(), tool);
    }

    pub async fn load_mcp_servers(&mut self, workspace_root: &Path) {
        let configs = discover_mcp_configs(workspace_root);
        for (server_name, cfg) in configs {
            info!("Attempting to connect to MCP server '{}'...", server_name);
            match McpProcessClient::spawn(&cfg, workspace_root).await {
                Ok(client) => {
                    let client_arc = Arc::new(client);
                    match client_arc.list_tools().await {
                        Ok(tools) => {
                            for (t_name, t_desc, t_schema) in tools {
                                let prefixed_name = format!("{}_{}", server_name, t_name);
                                info!("Registered MCP tool: {}", prefixed_name);
                                self.register_tool(Arc::new(McpToolWrapper {
                                    name: prefixed_name,
                                    description: t_desc,
                                    input_schema: t_schema,
                                    client: client_arc.clone(),
                                }));
                            }
                        }
                        Err(e) => {
                            warn!("Failed to list tools for MCP server '{}': {}", server_name, e);
                        }
                    }
                }
                Err(e) => {
                    debug!("Could not start MCP server '{}': {}", server_name, e);
                }
            }
        }
    }

    pub fn get_definitions(&self) -> Vec<ToolDefinition> {
        self.tools
            .values()
            .map(|t| ToolDefinition {
                name: t.name().to_string(),
                description: t.description().to_string(),
                parameters: t.schema(),
            })
            .collect()
    }

    pub fn evaluate_permission(
        &self,
        name: &str,
        args: &Value,
        workspace_root: &Path,
    ) -> ApprovalRequirement {
        self.gate.evaluate(name, args, workspace_root)
    }

    pub fn set_always_allow_session(&self) {
        self.gate.set_always_allow_session();
    }

    /// Execute a tool directly after an event-driven frontend (CLI/TUI/Web UI) has approved it.
    pub async fn execute_approved(
        &self,
        name: &str,
        args: Value,
        workspace_root: &Path,
    ) -> ToolExecutionResult {
        let tool = match self.tools.get(name) {
            Some(t) => t.clone(),
            None => {
                return ToolExecutionResult::error(format!("Tool '{}' not found", name));
            }
        };
        tool.execute(args, workspace_root).await
    }

    pub async fn execute(
        &self,
        name: &str,
        args: Value,
        workspace_root: &Path,
    ) -> ToolExecutionResult {
        let tool = match self.tools.get(name) {
            Some(t) => t.clone(),
            None => {
                return ToolExecutionResult::error(format!("Tool '{}' not found", name));
            }
        };

        if !self.gate.check_permission(name, &args, workspace_root) {
            return ToolExecutionResult::error("Permission denied by user");
        }

        tool.execute(args, workspace_root).await
    }
}
