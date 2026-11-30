use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use tracing::warn;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiscoveredKind {
    Agy,
    NativeHarness,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredSession {
    pub session_id: String,
    pub kind: DiscoveredKind,
    pub source_path: PathBuf,
    pub updated_at: Option<String>,
    pub title: Option<String>,
    pub preview: Option<String>,
    pub message_count: usize,
}

pub fn list_agy_sessions(workspace_root: Option<&Path>) -> Vec<DiscoveredSession> {
    let mut sessions = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();

    // 1. Check workspace .harness/sessions
    if let Some(ws) = workspace_root {
        let harness_dir = ws.join(".harness").join("sessions");
        if harness_dir.is_dir() {
            if let Ok(entries) = std::fs::read_dir(harness_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) == Some("json") {
                        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                            let session_id = stem.to_string();
                            seen_ids.insert(session_id.clone());
                            let preview = extract_harness_preview(&path);
                            sessions.push(DiscoveredSession {
                                session_id,
                                kind: DiscoveredKind::NativeHarness,
                                source_path: path,
                                updated_at: preview.0,
                                title: preview.1,
                                preview: preview.2,
                                message_count: preview.3,
                            });
                        }
                    }
                }
            }
        }
    }

    // 2. Discover agy brain sessions
    let home = dirs::home_dir();
    if let Some(ref home_dir) = home {
        let agy_brain = home_dir.join(".gemini").join("antigravity").join("brain");
        if agy_brain.is_dir() {
            if let Ok(entries) = std::fs::read_dir(agy_brain) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        if let Some(id_str) = path.file_name().and_then(|s| s.to_str()) {
                            if seen_ids.insert(id_str.to_string()) {
                                let (updated, title, preview, count) = inspect_agy_brain_dir(&path);
                                sessions.push(DiscoveredSession {
                                    session_id: id_str.to_string(),
                                    kind: DiscoveredKind::Agy,
                                    source_path: path,
                                    updated_at: updated,
                                    title,
                                    preview,
                                    message_count: count,
                                });
                            }
                        }
                    }
                }
            }
        }

        // 3. Discover agy conversations (<id>.db)
        let agy_conv = home_dir.join(".gemini").join("antigravity").join("conversations");
        if agy_conv.is_dir() {
            if let Ok(entries) = std::fs::read_dir(agy_conv) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) == Some("db") {
                        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                            if seen_ids.insert(stem.to_string()) {
                                sessions.push(DiscoveredSession {
                                    session_id: stem.to_string(),
                                    kind: DiscoveredKind::Agy,
                                    source_path: path,
                                    updated_at: None,
                                    title: None,
                                    preview: Some("(Stored in SQLite conversations.db)".to_string()),
                                    message_count: 0,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    // Sort newest/updated first
    sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    sessions
}

fn inspect_agy_brain_dir(brain_dir: &Path) -> (Option<String>, Option<String>, Option<String>, usize) {
    let transcript_path = brain_dir
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");

    if !transcript_path.exists() {
        return (None, None, None, 0);
    }

    let file = match File::open(&transcript_path) {
        Ok(f) => f,
        Err(_) => return (None, None, None, 0),
    };

    let reader = BufReader::new(file);
    let mut updated_at = None;
    let mut title = None;
    let mut first_user_preview = None;
    let mut count = 0;

    for line_res in reader.lines() {
        let line = match line_res {
            Ok(l) => l,
            Err(_) => continue,
        };
        if line.trim().is_empty() {
            continue;
        }
        count += 1;

        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) {
            if let Some(ts) = val.get("created_at").and_then(|v| v.as_str()) {
                updated_at = Some(ts.to_string());
            }

            if first_user_preview.is_none() {
                let source = val.get("source").and_then(|v| v.as_str()).unwrap_or("");
                let msg_type = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if source == "USER_EXPLICIT" || msg_type == "USER_INPUT" {
                    if let Some(content) = val.get("content").and_then(|v| v.as_str()) {
                        let clean = clean_user_content(content);
                        let snippet = clean.lines().next().unwrap_or(&clean);
                        let truncated = if snippet.len() > 80 {
                            format!("{}...", &snippet[..80])
                        } else {
                            snippet.to_string()
                        };
                        title = Some(truncated.clone());
                        first_user_preview = Some(truncated);
                    }
                }
            }
        }
    }

    (updated_at, title, first_user_preview, count)
}

fn clean_user_content(content: &str) -> String {
    let mut s = content.to_string();
    if let Some(start) = s.find("<USER_REQUEST>") {
        if let Some(end) = s.find("</USER_REQUEST>") {
            s = s[start + "<USER_REQUEST>".len()..end].trim().to_string();
        }
    }
    s.trim().to_string()
}

fn extract_harness_preview(path: &Path) -> (Option<String>, Option<String>, Option<String>, usize) {
    if let Ok(content) = std::fs::read_to_string(path) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) {
            let updated = val.get("updated_at").and_then(|v| v.as_str()).map(|s| s.to_string());
            let summary = val.get("plan_state")
                .and_then(|p| p.get("summary"))
                .and_then(|s| s.as_str())
                .map(|s| s.to_string());
            let msgs = val.get("messages").and_then(|m| m.as_array());
            let count = msgs.map(|a| a.len()).unwrap_or(0);
            let first_user = msgs.and_then(|arr| {
                arr.iter().find(|m| m.get("role").and_then(|r| r.as_str()) == Some("user"))
            }).and_then(|m| m.get("content")).and_then(|c| c.as_str());

            let preview = first_user.map(|c| {
                let lines: Vec<&str> = c.lines().collect();
                let first = lines.first().unwrap_or(&"");
                if first.len() > 80 {
                    format!("{}...", &first[..80])
                } else {
                    first.to_string()
                }
            });

            return (updated, summary, preview, count);
        }
    }
    (None, None, None, 0)
}
