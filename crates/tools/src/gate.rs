use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PermissionPolicy {
    Auto, // Allow everything (--yes)
    Ask,  // Prompt for writes/shell
    Deny, // Block shell and external writes
}

pub struct PermissionGate {
    policy: PermissionPolicy,
    always_allowed_shell: Arc<AtomicBool>,
}

impl PermissionGate {
    pub fn new(policy: PermissionPolicy) -> Self {
        Self {
            policy,
            always_allowed_shell: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn check_permission(
        &self,
        tool_name: &str,
        args: &Value,
        workspace_root: &Path,
    ) -> bool {
        if self.policy == PermissionPolicy::Auto {
            return true;
        }

        match tool_name {
            "read_file" | "list_dir" | "glob_search" | "grep_search" => true,
            "write_file" | "patch_file" => {
                if let Some(path_str) = args.get("path").and_then(|v| v.as_str()) {
                    let path = Path::new(path_str);
                    if path.is_absolute() && !path.starts_with(workspace_root) {
                        return self.prompt_user(format!(
                            "Tool '{}' wants to write outside workspace: {:?}",
                            tool_name, path
                        ));
                    }
                }
                true
            }
            "run_shell" => {
                if self.policy == PermissionPolicy::Deny {
                    return false;
                }
                if self.always_allowed_shell.load(Ordering::Relaxed) {
                    return true;
                }
                let cmd = args.get("command").and_then(|v| v.as_str()).unwrap_or("");
                self.prompt_shell(cmd)
            }
            _ => true,
        }
    }

    fn prompt_user(&self, message: String) -> bool {
        print!("{} [y/n]: ", message);
        let _ = io::stdout().flush();
        let mut line = String::new();
        if io::stdin().read_line(&mut line).is_ok() {
            let answer = line.trim().to_lowercase();
            return answer == "y" || answer == "yes";
        }
        false
    }

    fn prompt_shell(&self, cmd: &str) -> bool {
        print!("\n[Permission] Agent wants to execute shell:\n  pwsh> {}\nAllow? [y=yes / n=no / a=always for this session]: ", cmd);
        let _ = io::stdout().flush();
        let mut line = String::new();
        if io::stdin().read_line(&mut line).is_ok() {
            let answer = line.trim().to_lowercase();
            if answer == "a" || answer == "always" {
                self.always_allowed_shell.store(true, Ordering::Relaxed);
                return true;
            }
            return answer == "y" || answer == "yes";
        }
        false
    }
}
