use colored::*;
use router::health::RouterState;
use router::config::RouterConfig;
use chrono::Utc;

pub fn print_banner() {
    println!("{}", "=========================================================".bright_cyan());
    println!("{}", "  HARNESS: Local Multi-Provider Rust Coding Agent (Windows) ".bold().bright_white());
    println!("{}", "=========================================================".bright_cyan());
}

pub fn print_pool_status(config: &RouterConfig, state: &RouterState, pinned: Option<&str>) {
    let now = Utc::now().timestamp() as u64;

    println!("\n{}", "--- Provider Pool Status ---".bold());
    println!("{:<22} {:<10} {:<8} {:<12} {:<10}", "NAME", "PROTOCOL", "PRIORITY", "COOLDOWN", "STATUS");
    println!("{}", "-".repeat(66));

    for entry in &config.pool {
        let is_pinned = pinned == Some(&entry.name);
        let name_display = if is_pinned {
            format!("* {}", entry.name).bright_yellow().bold()
        } else {
            entry.name.clone().normal()
        };

        let health = state.entries.get(&entry.name);
        let remaining = state.remaining_cooldown_secs(&entry.name, now);

        let cooldown_str = if remaining > 0 {
            format!("{}s remaining", remaining).bright_red()
        } else {
            "Ready".bright_green()
        };

        let status_str = match health {
            Some(h) if remaining > 0 => format!("Cooldown (fails: {})", h.consecutive_failures).red(),
            Some(h) if h.consecutive_failures == 0 => "Healthy (200 OK)".green(),
            _ => "Idle".normal(),
        };

        println!("{:<22} {:<10} {:<8} {:<12} {:<10}", name_display, entry.protocol, entry.priority, cooldown_str, status_str);
    }

    if let Some(ref classifier) = config.local_classifier {
        let status = if classifier.enabled { "Enabled".green() } else { "Disabled".yellow() };
        println!("\nLocal Ollama Router: {} ({}, model: {})", status, classifier.base_url, classifier.model);
    }
    println!();
}
