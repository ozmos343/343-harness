use crate::definition::{Tool, ToolExecutionResult};
use async_trait::async_trait;
use regex::Regex;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

pub struct GlobSearchTool;

#[async_trait]
impl Tool for GlobSearchTool {
    fn name(&self) -> &str {
        "glob_search"
    }

    fn description(&self) -> &str {
        "Search for files matching a filename wildcard pattern (e.g., '*.rs', 'Cargo.*')."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "pattern": { "type": "string", "description": "Filename pattern to match" },
                "path": { "type": "string", "description": "Starting directory (default: workspace root)" }
            },
            "required": ["pattern"]
        })
    }

    async fn execute(&self, args: Value, workspace_root: &Path) -> ToolExecutionResult {
        let pattern = match args.get("pattern").and_then(|v| v.as_str()) {
            Some(p) => p,
            None => return ToolExecutionResult::error("Missing 'pattern' argument"),
        };
        let path_str = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
        let start_dir = resolve_path(workspace_root, path_str);

        let regex_pattern = format!(
            "(?i)^{}$",
            regex::escape(pattern)
                .replace("\\*", ".*")
                .replace("\\?", ".")
        );
        let re = match Regex::new(&regex_pattern) {
            Ok(r) => r,
            Err(e) => return ToolExecutionResult::error(format!("Invalid glob pattern: {}", e)),
        };

        let mut matches = Vec::new();
        for entry in WalkDir::new(&start_dir)
            .into_iter()
            .filter_entry(|e| {
                let name = e.file_name().to_string_lossy();
                !name.starts_with(".git") && name != "target" && name != "node_modules"
            })
            .flatten()
        {
            if entry.file_type().is_file() {
                let file_name = entry.file_name().to_string_lossy();
                if re.is_match(&file_name) {
                    let rel = entry.path().strip_prefix(workspace_root).unwrap_or(entry.path());
                    matches.push(rel.display().to_string());
                }
            }
        }

        if matches.is_empty() {
            ToolExecutionResult::success("No matching files found.")
        } else {
            ToolExecutionResult::success(matches.join("\n"))
        }
    }
}

pub struct GrepSearchTool;

#[async_trait]
impl Tool for GrepSearchTool {
    fn name(&self) -> &str {
        "grep_search"
    }

    fn description(&self) -> &str {
        "Search file contents for a regex pattern."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "pattern": { "type": "string", "description": "Regex pattern to search for" },
                "path": { "type": "string", "description": "Directory or file to search (default: workspace root)" }
            },
            "required": ["pattern"]
        })
    }

    async fn execute(&self, args: Value, workspace_root: &Path) -> ToolExecutionResult {
        let pattern = match args.get("pattern").and_then(|v| v.as_str()) {
            Some(p) => p,
            None => return ToolExecutionResult::error("Missing 'pattern' argument"),
        };
        let path_str = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
        let start_dir = resolve_path(workspace_root, path_str);

        let re = match Regex::new(pattern) {
            Ok(r) => r,
            Err(e) => return ToolExecutionResult::error(format!("Invalid regex: {}", e)),
        };

        let mut matches = Vec::new();
        let max_matches = 100;

        for entry in WalkDir::new(&start_dir)
            .into_iter()
            .filter_entry(|e| {
                let name = e.file_name().to_string_lossy();
                !name.starts_with(".git") && name != "target" && name != "node_modules"
            })
            .flatten()
        {
            if entry.file_type().is_file() {
                if let Ok(content) = fs::read_to_string(entry.path()) {
                    let rel = entry.path().strip_prefix(workspace_root).unwrap_or(entry.path());
                    for (line_idx, line) in content.lines().enumerate() {
                        if re.is_match(line) {
                            let truncated_line = if line.len() > 120 {
                                format!("{}...", &line[..120])
                            } else {
                                line.to_string()
                            };
                            matches.push(format!("{}:{}: {}", rel.display(), line_idx + 1, truncated_line.trim()));
                            if matches.len() >= max_matches {
                                matches.push("... (max 100 results reached)".to_string());
                                break;
                            }
                        }
                    }
                }
            }
            if matches.len() >= max_matches {
                break;
            }
        }

        if matches.is_empty() {
            ToolExecutionResult::success("No matches found.")
        } else {
            ToolExecutionResult::success(matches.join("\n"))
        }
    }
}

fn resolve_path(root: &Path, p: &str) -> PathBuf {
    let raw = Path::new(p);
    if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        root.join(raw)
    }
}
