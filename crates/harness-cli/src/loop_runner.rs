use crate::ui::{print_pool_status, print_ledger_summary};
use agy_session::models::{CanonicalMessage, CanonicalSession, Role, ToolCall};
use agy_session::storage::save_session;
use colored::*;
use router::compactor::compact_session_if_needed;
use router::pool::PoolRouter;
use tools::registry::ToolRegistry;
use chrono::Utc;
use std::io::{self, Write};
use tracing::{info, warn};

pub async fn run_interactive_loop(
    mut session: CanonicalSession,
    mut router: PoolRouter,
    registry: ToolRegistry,
    initial_prompt: Option<String>,
) -> anyhow::Result<()> {
    println!("\n{} {}", "Session:".bold(), session.session_id.bright_cyan());
    println!("{} {}", "Workspace:".bold(), session.workspace_root.display());
    println!("{} {}\n", "System rules loaded:".bold(), session.system_prompt.lines().count());

    println!("Type your instructions below. Commands: /provider <name>, /status, /ledger, /compact, /skills, /exit\n");

    let mut next_prompt = initial_prompt;

    loop {
        let input = if let Some(p) = next_prompt.take() {
            p
        } else {
            let active_provider = router.pinned_entry.as_deref().unwrap_or("auto-pool");
            print!("{}[{}]> ", "harness".bright_green().bold(), active_provider.bright_yellow());
            io::stdout().flush()?;

            let mut line = String::new();
            if io::stdin().read_line(&mut line)? == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            trimmed.to_string()
        };

        // Handle slash commands
        if input.starts_with('/') {
            let parts: Vec<&str> = input.split_whitespace().collect();
            match parts[0] {
                "/exit" | "/quit" => {
                    let _ = save_session(&session);
                    println!("Exiting session. State saved.");
                    break;
                }
                "/status" => {
                    print_pool_status(&router.config, &router.state, router.pinned_entry.as_deref());
                    print_ledger_summary(&router.ledger);
                    continue;
                }
                "/ledger" => {
                    print_ledger_summary(&router.ledger);
                    continue;
                }
                "/provider" => {
                    if parts.len() > 1 {
                        let name = parts[1];
                        if router.config.pool.iter().any(|e| e.name == name) {
                            router.pinned_entry = Some(name.to_string());
                            println!("Pinned active provider to: {}", name.bright_green());
                        } else {
                            println!("Provider '{}' not found in config pool.", name.red());
                        }
                    } else {
                        router.pinned_entry = None;
                        println!("Reset provider to automatic pool priority.");
                    }
                    continue;
                }
                "/compact" => {
                    println!("Forcing context compaction...");
                    let compacted = compact_session_if_needed(
                        &mut session,
                        128000,
                        &router.config.routing,
                        router.ollama.as_ref(),
                    ).await;
                    if compacted {
                        println!("{}", "Session successfully compacted.".green());
                        let _ = save_session(&session);
                    } else {
                        println!("Session history does not require compaction.");
                    }
                    continue;
                }
                "/skills" => {
                    println!("\nLoaded Skills ({}):", session.active_skills.len());
                    for skill in &session.active_skills {
                        println!("  - {}: {}", skill.name.bold(), skill.description);
                    }
                    println!();
                    continue;
                }
                _ => {
                    println!("Unknown command: {}. Available: /provider, /status, /compact, /skills, /exit", parts[0]);
                    continue;
                }
            }
        }

        // Add user message
        session.messages.push(CanonicalMessage {
            id: format!("usr_{}", Utc::now().timestamp_millis()),
            role: Role::User,
            content: input.clone(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            timestamp: Utc::now().to_rfc3339(),
            provider_entry: None,
        });

        // Run agent tool execution loop for this turn
        let tools_def = registry.get_definitions();
        let max_tool_iterations = 25;
        let mut iteration = 0;

        while iteration < max_tool_iterations {
            iteration += 1;

            print!("{}", "Thinking... ".dimmed());
            io::stdout().flush()?;

            let res = router.complete(&mut session, &tools_def, None).await;
            print!("\r               \r"); // clear thinking prompt

            let (completion, used_entry) = match res {
                Ok(pair) => pair,
                Err(e) => {
                    println!("{} {}", "[Error]".red().bold(), e);
                    break;
                }
            };

            // Print thoughts / content if any
            if !completion.content.is_empty() {
                println!("\n{}:\n{}", format!("[{}]", used_entry).bright_blue(), completion.content);
            }

            if completion.tool_calls.is_empty() {
                // Done with turn
                session.messages.push(CanonicalMessage {
                    id: format!("ast_{}", Utc::now().timestamp_millis()),
                    role: Role::Assistant,
                    content: completion.content,
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                    timestamp: Utc::now().to_rfc3339(),
                    provider_entry: Some(used_entry),
                });
                break;
            }

            // Append assistant message with tool calls
            session.messages.push(CanonicalMessage {
                id: format!("ast_{}", Utc::now().timestamp_millis()),
                role: Role::Assistant,
                content: completion.content,
                tool_calls: completion.tool_calls.clone(),
                tool_call_id: None,
                timestamp: Utc::now().to_rfc3339(),
                provider_entry: Some(used_entry),
            });

            // Execute each tool call
            for tc in completion.tool_calls {
                println!("{} {}({})", "-> Tool:".bright_yellow().bold(), tc.name.bold(), tc.arguments_json);

                let exec_res = registry.execute(&tc.name, tc.arguments_json.clone(), &session.workspace_root).await;

                let output_snippet = if exec_res.output.len() > 300 {
                    format!("{}... [truncated]", &exec_res.output[..300])
                } else {
                    exec_res.output.clone()
                };

                if exec_res.success {
                    println!("   {} {}", "[Output]".green(), output_snippet);
                } else {
                    println!("   {} {}", "[Failed]".red(), output_snippet);
                }

                session.messages.push(CanonicalMessage {
                    id: format!("tool_{}", Utc::now().timestamp_millis()),
                    role: Role::Tool,
                    content: exec_res.output,
                    tool_calls: Vec::new(),
                    tool_call_id: Some(tc.id),
                    timestamp: Utc::now().to_rfc3339(),
                    provider_entry: None,
                });
            }
        }

        // Save session after turn
        let saved_path = save_session(&session)?;
        println!("{}", format!("[State saved to {:?}]", saved_path.file_name().unwrap_or_default()).dimmed());
    }

    Ok(())
}
