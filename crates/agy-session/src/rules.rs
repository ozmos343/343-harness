use crate::models::SkillDoc;
use std::path::{Path, PathBuf};
use tracing::{debug, info};

pub fn load_system_rules(workspace_root: &Path) -> (String, Vec<SkillDoc>) {
    let mut rules_text = Vec::new();

    // 1. Load global GEMINI.md if present
    if let Some(home) = dirs::home_dir() {
        let global_rules = home.join(".gemini").join("GEMINI.md");
        if global_rules.exists() {
            if let Ok(content) = std::fs::read_to_string(&global_rules) {
                debug!("Loaded global rules from {:?}", global_rules);
                rules_text.push(format!("### Global User Guidelines:\n{}", content.trim()));
            }
        }
    }

    // 2. Load workspace AGENTS.md
    let ws_agents = workspace_root.join("AGENTS.md");
    if ws_agents.exists() {
        if let Ok(content) = std::fs::read_to_string(&ws_agents) {
            info!("Loaded workspace rules from {:?}", ws_agents);
            rules_text.push(format!("### Workspace Project Instructions (AGENTS.md):\n{}", content.trim()));
        }
    }

    // Default base prompt
    let base_prompt = if rules_text.is_empty() {
        "You are a fast, autonomous Rust coding harness on Windows. You solve development tasks using your available tools. Inspect workspace files, verify assumptions, apply surgical edits, and run commands to test your work.".to_string()
    } else {
        format!(
            "You are a fast, autonomous Rust coding harness on Windows. Solve development tasks accurately.\n\n{}",
            rules_text.join("\n\n")
        )
    };

    // 3. Discover available skills
    let skills = discover_skills(workspace_root);

    (base_prompt, skills)
}

pub fn discover_skills(workspace_root: &Path) -> Vec<SkillDoc> {
    let mut skills = Vec::new();

    // Check workspace skills: <workspace>/.gemini/skills or <workspace>/skills
    let ws_skills_dirs = [
        workspace_root.join(".gemini").join("skills"),
        workspace_root.join("skills"),
    ];

    for dir in ws_skills_dirs {
        if dir.is_dir() {
            scan_skill_directory(&dir, &mut skills);
        }
    }

    // Check global skills: ~/.gemini/antigravity/builtin/skills
    if let Some(home) = dirs::home_dir() {
        let global_skills = home.join(".gemini").join("antigravity").join("builtin").join("skills");
        if global_skills.is_dir() {
            scan_skill_directory(&global_skills, &mut skills);
        }
    }

    skills
}

fn scan_skill_directory(dir: &Path, out: &mut Vec<SkillDoc>) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let skill_md = path.join("SKILL.md");
                if skill_md.is_file() {
                    if let Ok(content) = std::fs::read_to_string(&skill_md) {
                        let doc = parse_skill_md(&skill_md, &content);
                        out.push(doc);
                    }
                }
            }
        }
    }
}

fn parse_skill_md(path: &Path, content: &str) -> SkillDoc {
    let mut name = path.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()).unwrap_or("unknown").to_string();
    let mut description = String::new();
    let mut body = content.to_string();

    // Parse simple YAML frontmatter if present: --- ... ---
    if content.starts_with("---") {
        if let Some(end) = content[3..].find("---") {
            let front = &content[3..3 + end];
            body = content[3 + end + 3..].trim().to_string();

            for line in front.lines() {
                let line = line.trim();
                if let Some(rest) = line.strip_prefix("name:") {
                    name = rest.trim().trim_matches('"').to_string();
                } else if let Some(rest) = line.strip_prefix("description:") {
                    description = rest.trim().trim_matches('"').to_string();
                }
            }
        }
    }

    SkillDoc {
        name,
        description,
        instructions: body,
        source_path: path.to_path_buf(),
    }
}
