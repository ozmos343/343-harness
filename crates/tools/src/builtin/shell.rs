use crate::definition::{Tool, ToolExecutionResult};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::process::Command;
use tracing::info;

pub struct RunShellTool;

#[async_trait]
impl Tool for RunShellTool {
    fn name(&self) -> &str {
        "run_shell"
    }

    fn description(&self) -> &str {
        "Execute a shell command inside the workspace using Windows PowerShell/pwsh."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": "The command line string to run" },
                "cwd": { "type": "string", "description": "Optional working directory (defaults to workspace root)" },
                "timeout_secs": { "type": "integer", "description": "Timeout in seconds (default: 60)" }
            },
            "required": ["command"]
        })
    }

    async fn execute(&self, args: Value, workspace_root: &Path) -> ToolExecutionResult {
        let command_str = match args.get("command").and_then(|v| v.as_str()) {
            Some(c) => c,
            None => return ToolExecutionResult::error("Missing 'command' argument"),
        };

        let cwd_str = args.get("cwd").and_then(|v| v.as_str());
        let cwd_path = match cwd_str {
            Some(p) => {
                let path = Path::new(p);
                if path.is_absolute() {
                    path.to_path_buf()
                } else {
                    workspace_root.join(path)
                }
            }
            None => workspace_root.to_path_buf(),
        };

        let timeout_secs = args
            .get("timeout_secs")
            .and_then(|v| v.as_u64())
            .unwrap_or(60);

        info!("Executing shell command in {:?}: {}", cwd_path, command_str);

        // Detect pwsh vs powershell vs cmd
        let (shell_bin, shell_args) = if is_executable_available("pwsh.exe") {
            ("pwsh.exe", vec!["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", command_str])
        } else if is_executable_available("powershell.exe") {
            ("powershell.exe", vec!["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", command_str])
        } else {
            ("cmd.exe", vec!["/C", command_str])
        };

        let mut child = match Command::new(shell_bin)
            .args(&shell_args)
            .current_dir(&cwd_path)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => return ToolExecutionResult::error(format!("Failed to spawn shell: {}", e)),
        };

        let mut stdout_handle = child.stdout.take();
        let mut stderr_handle = child.stderr.take();

        let timeout_fut = tokio::time::sleep(Duration::from_secs(timeout_secs));
        tokio::select! {
            wait_res = child.wait() => {
                match wait_res {
                    Ok(status) => {
                        use tokio::io::AsyncReadExt;
                        let mut stdout_bytes = Vec::new();
                        let mut stderr_bytes = Vec::new();
                        if let Some(mut out) = stdout_handle {
                            let _ = out.read_to_end(&mut stdout_bytes).await;
                        }
                        if let Some(mut err) = stderr_handle {
                            let _ = err.read_to_end(&mut stderr_bytes).await;
                        }

                        let stdout = String::from_utf8_lossy(&stdout_bytes).trim().to_string();
                        let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_string();
                        let code = status.code().unwrap_or(-1);

                        let mut full_output = Vec::new();
                        if !stdout.is_empty() {
                            full_output.push(stdout);
                        }
                        if !stderr.is_empty() {
                            full_output.push(format!("[STDERR]\n{}", stderr));
                        }
                        full_output.push(format!("[Process exited with code {}]", code));

                        if status.success() {
                            ToolExecutionResult::success(full_output.join("\n\n"))
                        } else {
                            ToolExecutionResult::error(full_output.join("\n\n"))
                        }
                    }
                    Err(e) => ToolExecutionResult::error(format!("Shell wait failed: {}", e)),
                }
            }
            _ = timeout_fut => {
                let _ = child.kill().await;
                ToolExecutionResult::error(format!("Command timed out after {} seconds.", timeout_secs))
            }
        }
    }
}

fn is_executable_available(bin: &str) -> bool {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if dir.join(bin).is_file() {
                return true;
            }
        }
    }
    false
}
