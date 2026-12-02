use anyhow::{Context, Result};
use chrono::{Datelike, TimeZone, Utc};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tracing::{debug, info};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LedgerRecord {
    pub id: i64,
    pub timestamp: i64,
    pub client: String,
    pub user: String,
    pub provider_entry: String,
    pub key_alias: String,
    pub model: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub estimated_cost_usd: f64,
    pub status: String,
    pub turn_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProviderUsageSummary {
    pub total_calls: u64,
    pub successful_calls: u64,
    pub rate_limit_429_calls: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub estimated_cost_usd: f64,
    pub key_breakdown: BTreeMap<String, KeyUsageSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct KeyUsageSummary {
    pub total_calls: u64,
    pub successful_calls: u64,
    pub rate_limit_429_calls: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub estimated_cost_usd: f64,
    pub last_used: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LedgerStats {
    pub total_calls: u64,
    pub total_prompt_tokens: u64,
    pub total_completion_tokens: u64,
    pub total_tokens: u64,
    pub total_estimated_cost_usd: f64,
    pub calls_today: u64,
    pub tokens_today: u64,
    pub cost_today: f64,
    pub by_provider: BTreeMap<String, ProviderUsageSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyProviderSummary {
    pub provider: String,
    pub requests: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub cost_usd: f64,
    pub errors: u64,
    pub token_quota: u64,
    pub request_quota: u64,
    pub pct_tokens: Option<f64>,
    pub pct_requests: Option<f64>,
    pub paused: bool,
    pub cooling_down: bool,
    pub cooldown_remaining_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonthlyProviderSummary {
    pub provider: String,
    pub requests: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub cost_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaStatus {
    pub provider: String,
    pub in_rotation: bool,
    pub ready: bool,
    pub paused: bool,
    pub cooling_down: bool,
    pub cooldown_remaining_secs: u64,
    pub exhausted: bool,
    pub daily_tokens: u64,
    pub token_quota: u64,
    pub pct_tokens: Option<f64>,
    pub daily_requests: u64,
    pub request_quota: u64,
    pub pct_requests: Option<f64>,
    pub monthly_tokens: u64,
    pub monthly_token_quota: u64,
}

/// SQLite-backed usage ledger & quota tracker ported from tcpbot's `TokenLedger.rb`
/// and extended for multi-client, multi-key tracking.
#[derive(Clone)]
pub struct Ledger {
    conn: Arc<Mutex<Connection>>,
    pub db_path: PathBuf,
}

/// Default daily/monthly free-tier quotas (0 = unlimited).
const DEFAULT_QUOTAS: &[(&str, u64, u64, u64)] = &[
    ("groq", 500_000, 14_400, 0),
    ("openrouter", 0, 200, 0),
    ("gemini", 1_000_000, 1_500, 0),
    ("cerebras", 1_000_000, 14_400, 0),
    ("mistral", 150_000, 1_000, 0),
    ("nvidia", 100_000, 500, 0),
    ("cohere", 100_000, 1_000, 0),
    ("cloudflare", 100_000, 1_000, 0),
    ("ollama", 0, 0, 0),
];

pub fn default_ledger_path(workspace: Option<&Path>) -> PathBuf {
    if let Some(ws) = workspace {
        let ws_ledger = ws.join(".harness").join("ledger.sqlite3");
        if ws_ledger.exists() {
            return ws_ledger;
        }
    }

    if let Some(appdata) = dirs::config_dir() {
        appdata.join("harness").join("ledger.sqlite3")
    } else if let Some(home) = dirs::home_dir() {
        home.join(".config").join("harness").join("ledger.sqlite3")
    } else {
        PathBuf::from("ledger.sqlite3")
    }
}

fn start_of_utc_day() -> i64 {
    let now = Utc::now();
    Utc.with_ymd_and_hms(now.year(), now.month(), now.day(), 0, 0, 0)
        .single()
        .map(|d| d.timestamp())
        .unwrap_or(0)
}

fn start_of_utc_month() -> i64 {
    let now = Utc::now();
    Utc.with_ymd_and_hms(now.year(), now.month(), 1, 0, 0, 0)
        .single()
        .map(|d| d.timestamp())
        .unwrap_or(0)
}

impl Ledger {
    pub fn open(path: Option<&Path>) -> Result<Self> {
        let target = path
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| default_ledger_path(None));

        if let Some(parent) = target.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("Failed to create ledger directory at {:?}", parent))?;
            }
        }

        let conn = Connection::open(&target)
            .with_context(|| format!("Failed to open SQLite ledger at {:?}", target))?;

        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA busy_timeout = 5000;
             PRAGMA synchronous = NORMAL;

             CREATE TABLE IF NOT EXISTS ai_usage_ledger (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 timestamp INTEGER NOT NULL,
                 client TEXT NOT NULL DEFAULT 'cli',
                 user TEXT NOT NULL DEFAULT 'local',
                 provider TEXT NOT NULL,
                 key_alias TEXT NOT NULL DEFAULT 'default',
                 model TEXT NOT NULL,
                 prompt_tokens INTEGER NOT NULL DEFAULT 0,
                 completion_tokens INTEGER NOT NULL DEFAULT 0,
                 total_tokens INTEGER NOT NULL DEFAULT 0,
                 cost_usd REAL NOT NULL DEFAULT 0.0,
                 status TEXT NOT NULL DEFAULT 'success',
                 turn_type TEXT NOT NULL DEFAULT 'agent_step'
             );

             CREATE INDEX IF NOT EXISTS idx_ledger_ts_prov
                 ON ai_usage_ledger (provider, timestamp);

             CREATE TABLE IF NOT EXISTS ai_quotas (
                 provider TEXT PRIMARY KEY,
                 daily_tokens INTEGER NOT NULL DEFAULT 0,
                 daily_requests INTEGER NOT NULL DEFAULT 0,
                 monthly_tokens INTEGER NOT NULL DEFAULT 0,
                 paused INTEGER NOT NULL DEFAULT 0,
                 cooldown_until INTEGER NOT NULL DEFAULT 0
             );",
        )
        .context("Failed to initialize SQLite ledger schema")?;

        let ledger = Self {
            conn: Arc::new(Mutex::new(conn)),
            db_path: target,
        };
        ledger.seed_default_quotas();
        Ok(ledger)
    }

    /// Backwards-compatible loader (falls back to in-memory SQLite only if disk open fails).
    pub fn load(path: Option<&Path>) -> Self {
        match Self::open(path) {
            Ok(l) => l,
            Err(e) => {
                debug!("Failed to open SQLite ledger ({}), using in-memory fallback", e);
                let conn = Connection::open_in_memory().expect("in-memory sqlite");
                let _ = conn.execute_batch(
                    "CREATE TABLE ai_usage_ledger (
                        id INTEGER PRIMARY KEY AUTOINCREMENT,
                        timestamp INTEGER NOT NULL,
                        client TEXT NOT NULL DEFAULT 'cli',
                        user TEXT NOT NULL DEFAULT 'local',
                        provider TEXT NOT NULL,
                        key_alias TEXT NOT NULL DEFAULT 'default',
                        model TEXT NOT NULL,
                        prompt_tokens INTEGER NOT NULL DEFAULT 0,
                        completion_tokens INTEGER NOT NULL DEFAULT 0,
                        total_tokens INTEGER NOT NULL DEFAULT 0,
                        cost_usd REAL NOT NULL DEFAULT 0.0,
                        status TEXT NOT NULL DEFAULT 'success',
                        turn_type TEXT NOT NULL DEFAULT 'agent_step'
                    );
                    CREATE TABLE ai_quotas (
                        provider TEXT PRIMARY KEY,
                        daily_tokens INTEGER NOT NULL DEFAULT 0,
                        daily_requests INTEGER NOT NULL DEFAULT 0,
                        monthly_tokens INTEGER NOT NULL DEFAULT 0,
                        paused INTEGER NOT NULL DEFAULT 0,
                        cooldown_until INTEGER NOT NULL DEFAULT 0
                    );",
                );
                let l = Self {
                    conn: Arc::new(Mutex::new(conn)),
                    db_path: PathBuf::from(":memory:"),
                };
                l.seed_default_quotas();
                l
            }
        }
    }

    /// No-op for SQLite (writes are committed immediately). Kept for API compatibility.
    pub fn save(&self, _path: Option<&Path>) -> Result<()> {
        Ok(())
    }

    fn seed_default_quotas(&self) {
        if let Ok(conn) = self.conn.lock() {
            for &(prov, d_tok, d_req, m_tok) in DEFAULT_QUOTAS {
                let _ = conn.execute(
                    "INSERT OR IGNORE INTO ai_quotas (provider, daily_tokens, daily_requests, monthly_tokens, paused, cooldown_until)
                     VALUES (?1, ?2, ?3, ?4, 0, 0)",
                    params![prov, d_tok as i64, d_req as i64, m_tok as i64],
                );
            }
        }
    }

    /// Record an inference call with full client/user attribution and optional cost override.
    #[allow(clippy::too_many_arguments)]
    pub fn record_full(
        &self,
        client: &str,
        user: &str,
        provider_entry: &str,
        model: &str,
        key_alias: &str,
        prompt_tokens: u64,
        completion_tokens: u64,
        cost_override_usd: Option<f64>,
        status: &str,
        turn_type: &str,
    ) {
        let prov = provider_entry.to_lowercase();
        let now = Utc::now().timestamp();
        let total_tokens = prompt_tokens + completion_tokens;
        let cost = cost_override_usd.unwrap_or_else(|| estimate_cost(model, prompt_tokens, completion_tokens));

        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "INSERT INTO ai_usage_ledger
                 (timestamp, client, user, provider, key_alias, model, prompt_tokens, completion_tokens, total_tokens, cost_usd, status, turn_type)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    now,
                    client,
                    user,
                    prov,
                    key_alias,
                    model,
                    prompt_tokens as i64,
                    completion_tokens as i64,
                    total_tokens as i64,
                    cost,
                    status,
                    turn_type
                ],
            );
        }
    }

    /// Backwards-compatible CLI record method.
    pub fn record(
        &mut self,
        provider_entry: &str,
        model: &str,
        key_alias: &str,
        prompt_tokens: u64,
        completion_tokens: u64,
        status: &str,
        turn_type: &str,
    ) {
        self.record_full(
            "cli",
            "local",
            provider_entry,
            model,
            key_alias,
            prompt_tokens,
            completion_tokens,
            None,
            status,
            turn_type,
        );
    }

    /// Check whether a provider is eligible for rotation based on pause, cooldown, daily/monthly quotas.
    pub fn available_for_rotation(&self, provider: &str) -> bool {
        let prov = provider.to_lowercase();
        if prov == "ollama" || prov.starts_with("local-ollama") {
            return true;
        }

        let conn = match self.conn.lock() {
            Ok(c) => c,
            Err(_) => return true,
        };

        let quota_row: Option<(i64, i64, i64, i64, i64)> = conn
            .query_row(
                "SELECT daily_tokens, daily_requests, monthly_tokens, paused, cooldown_until FROM ai_quotas WHERE provider = ?1",
                params![prov],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .ok();

        let Some((daily_tok_limit, daily_req_limit, monthly_tok_limit, paused, cooldown_until)) = quota_row else {
            return true;
        };

        if paused == 1 {
            return false;
        }

        let now = Utc::now().timestamp();
        if cooldown_until > now {
            return false;
        }

        let day_start = start_of_utc_day();
        if daily_tok_limit > 0 {
            let used: i64 = conn
                .query_row(
                    "SELECT COALESCE(SUM(total_tokens), 0) FROM ai_usage_ledger WHERE provider = ?1 AND timestamp >= ?2",
                    params![prov, day_start],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if used >= daily_tok_limit {
                return false;
            }
        }

        if daily_req_limit > 0 {
            let reqs: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM ai_usage_ledger WHERE provider = ?1 AND timestamp >= ?2",
                    params![prov, day_start],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if reqs >= daily_req_limit {
                return false;
            }
        }

        if monthly_tok_limit > 0 {
            let month_start = start_of_utc_month();
            let used: i64 = conn
                .query_row(
                    "SELECT COALESCE(SUM(total_tokens), 0) FROM ai_usage_ledger WHERE provider = ?1 AND timestamp >= ?2",
                    params![prov, month_start],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if used >= monthly_tok_limit {
                return false;
            }
        }

        true
    }

    pub fn trigger_cooldown(&self, provider: &str, seconds: u64, reason: &str) {
        let prov = provider.to_lowercase();
        let until = Utc::now().timestamp() + seconds as i64;
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "INSERT INTO ai_quotas (provider, cooldown_until) VALUES (?1, ?2)
                 ON CONFLICT(provider) DO UPDATE SET cooldown_until = excluded.cooldown_until",
                params![prov, until],
            );
            info!(
                "[ledger] Provider '{}' entered cooldown for {}s ({})",
                prov, seconds, reason
            );
        }
    }

    pub fn reset_cooldown(&self, provider: &str) {
        let prov = provider.to_lowercase();
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "UPDATE ai_quotas SET cooldown_until = 0 WHERE provider = ?1",
                params![prov],
            );
        }
    }

    pub fn pause(&self, provider: &str) {
        let prov = provider.to_lowercase();
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "INSERT INTO ai_quotas (provider, paused) VALUES (?1, 1)
                 ON CONFLICT(provider) DO UPDATE SET paused = 1",
                params![prov],
            );
        }
    }

    pub fn resume(&self, provider: &str) {
        let prov = provider.to_lowercase();
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "UPDATE ai_quotas SET paused = 0, cooldown_until = 0 WHERE provider = ?1",
                params![prov],
            );
        }
    }

    pub fn set_quota(&self, provider: &str, quota_type: &str, limit: u64) -> bool {
        let prov = provider.to_lowercase();
        let col = match quota_type.to_lowercase().as_str() {
            "tokens" | "daily_tokens" => "daily_tokens",
            "requests" | "daily_requests" => "daily_requests",
            "monthly" | "monthly_tokens" => "monthly_tokens",
            _ => return false,
        };
        let sql = format!(
            "INSERT INTO ai_quotas (provider, {col}) VALUES (?1, ?2)
             ON CONFLICT(provider) DO UPDATE SET {col} = excluded.{col}"
        );
        if let Ok(conn) = self.conn.lock() {
            conn.execute(&sql, params![prov, limit as i64]).is_ok()
        } else {
            false
        }
    }

    pub fn daily_summary(&self, provider_filter: Option<&str>) -> Vec<DailyProviderSummary> {
        let conn = match self.conn.lock() {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        let day_start = start_of_utc_day();
        let now = Utc::now().timestamp();

        let sql = if provider_filter.is_some() {
            "SELECT provider, COUNT(*), COALESCE(SUM(prompt_tokens), 0), COALESCE(SUM(completion_tokens), 0),
                    COALESCE(SUM(total_tokens), 0), COALESCE(SUM(cost_usd), 0.0),
                    SUM(CASE WHEN status != 'success' THEN 1 ELSE 0 END)
             FROM ai_usage_ledger WHERE timestamp >= ?1 AND provider = ?2
             GROUP BY provider ORDER BY SUM(total_tokens) DESC"
        } else {
            "SELECT provider, COUNT(*), COALESCE(SUM(prompt_tokens), 0), COALESCE(SUM(completion_tokens), 0),
                    COALESCE(SUM(total_tokens), 0), COALESCE(SUM(cost_usd), 0.0),
                    SUM(CASE WHEN status != 'success' THEN 1 ELSE 0 END)
             FROM ai_usage_ledger WHERE timestamp >= ?1
             GROUP BY provider ORDER BY SUM(total_tokens) DESC"
        };

        let mut stmt = match conn.prepare(sql) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };

        let rows: Vec<(String, i64, i64, i64, i64, f64, i64)> = if let Some(p) = provider_filter {
            stmt.query_map(params![day_start, p.to_lowercase()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))
            })
            .ok()
            .map(|it| it.flatten().collect())
            .unwrap_or_default()
        } else {
            stmt.query_map(params![day_start], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))
            })
            .ok()
            .map(|it| it.flatten().collect())
            .unwrap_or_default()
        };

        rows.into_iter()
            .map(|(prov, reqs, p_tok, c_tok, t_tok, cost, errs)| {
                let (tok_q, req_q, paused, cd_until): (i64, i64, i64, i64) = conn
                    .query_row(
                        "SELECT daily_tokens, daily_requests, paused, cooldown_until FROM ai_quotas WHERE provider = ?1",
                        params![prov],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )
                    .unwrap_or((0, 0, 0, 0));

                let pct_tokens = if tok_q > 0 {
                    Some(((t_tok as f64 / tok_q as f64) * 1000.0).round() / 10.0)
                } else {
                    None
                };
                let pct_requests = if req_q > 0 {
                    Some(((reqs as f64 / req_q as f64) * 1000.0).round() / 10.0)
                } else {
                    None
                };
                let cooling_down = cd_until > now;
                let cooldown_remaining_secs = if cooling_down { (cd_until - now) as u64 } else { 0 };

                DailyProviderSummary {
                    provider: prov,
                    requests: reqs.max(0) as u64,
                    prompt_tokens: p_tok.max(0) as u64,
                    completion_tokens: c_tok.max(0) as u64,
                    total_tokens: t_tok.max(0) as u64,
                    cost_usd: cost,
                    errors: errs.max(0) as u64,
                    token_quota: tok_q.max(0) as u64,
                    request_quota: req_q.max(0) as u64,
                    pct_tokens,
                    pct_requests,
                    paused: paused == 1,
                    cooling_down,
                    cooldown_remaining_secs,
                }
            })
            .collect()
    }

    pub fn monthly_summary(&self) -> Vec<MonthlyProviderSummary> {
        let conn = match self.conn.lock() {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        let month_start = start_of_utc_month();

        let mut stmt = match conn.prepare(
            "SELECT provider, COUNT(*), COALESCE(SUM(prompt_tokens), 0), COALESCE(SUM(completion_tokens), 0),
                    COALESCE(SUM(total_tokens), 0), COALESCE(SUM(cost_usd), 0.0)
             FROM ai_usage_ledger WHERE timestamp >= ?1
             GROUP BY provider ORDER BY SUM(total_tokens) DESC",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };

        stmt.query_map(params![month_start], |r| {
            Ok(MonthlyProviderSummary {
                provider: r.get(0)?,
                requests: r.get::<_, i64>(1)?.max(0) as u64,
                prompt_tokens: r.get::<_, i64>(2)?.max(0) as u64,
                completion_tokens: r.get::<_, i64>(3)?.max(0) as u64,
                total_tokens: r.get::<_, i64>(4)?.max(0) as u64,
                cost_usd: r.get(5)?,
            })
        })
        .ok()
        .map(|it| it.flatten().collect())
        .unwrap_or_default()
    }

    pub fn quota_statuses(&self, providers: &[(String, bool)]) -> Vec<QuotaStatus> {
        let conn = match self.conn.lock() {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        let now = Utc::now().timestamp();
        let day_start = start_of_utc_day();
        let month_start = start_of_utc_month();

        providers
            .iter()
            .map(|(prov_name, ready)| {
                let prov = prov_name.to_lowercase();
                let (tok_q, req_q, month_q, paused, cd_until): (i64, i64, i64, i64, i64) = conn
                    .query_row(
                        "SELECT daily_tokens, daily_requests, monthly_tokens, paused, cooldown_until FROM ai_quotas WHERE provider = ?1",
                        params![prov],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                    )
                    .unwrap_or((0, 0, 0, 0, 0));

                let (daily_reqs, daily_toks): (i64, i64) = conn
                    .query_row(
                        "SELECT COUNT(*), COALESCE(SUM(total_tokens), 0) FROM ai_usage_ledger WHERE provider = ?1 AND timestamp >= ?2",
                        params![prov, day_start],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .unwrap_or((0, 0));

                let monthly_toks: i64 = conn
                    .query_row(
                        "SELECT COALESCE(SUM(total_tokens), 0) FROM ai_usage_ledger WHERE provider = ?1 AND timestamp >= ?2",
                        params![prov, month_start],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);

                let is_paused = paused == 1;
                let cooling_down = cd_until > now;
                let cooldown_remaining_secs = if cooling_down { (cd_until - now) as u64 } else { 0 };

                let pct_tokens = if tok_q > 0 {
                    Some(((daily_toks as f64 / tok_q as f64) * 1000.0).round() / 10.0)
                } else {
                    None
                };
                let pct_requests = if req_q > 0 {
                    Some(((daily_reqs as f64 / req_q as f64) * 1000.0).round() / 10.0)
                } else {
                    None
                };

                let exhausted = (tok_q > 0 && daily_toks >= tok_q)
                    || (req_q > 0 && daily_reqs >= req_q)
                    || (month_q > 0 && monthly_toks >= month_q);

                let in_rotation = !is_paused && !cooling_down && !exhausted && *ready;

                QuotaStatus {
                    provider: prov_name.clone(),
                    in_rotation,
                    ready: *ready,
                    paused: is_paused,
                    cooling_down,
                    cooldown_remaining_secs,
                    exhausted,
                    daily_tokens: daily_toks.max(0) as u64,
                    token_quota: tok_q.max(0) as u64,
                    pct_tokens,
                    daily_requests: daily_reqs.max(0) as u64,
                    request_quota: req_q.max(0) as u64,
                    pct_requests,
                    monthly_tokens: monthly_toks.max(0) as u64,
                    monthly_token_quota: month_q.max(0) as u64,
                }
            })
            .collect()
    }

    pub fn compute_stats(&self) -> LedgerStats {
        let mut stats = LedgerStats::default();
        let conn = match self.conn.lock() {
            Ok(c) => c,
            Err(_) => return stats,
        };
        let day_start = start_of_utc_day();

        let mut stmt = match conn.prepare(
            "SELECT timestamp, provider, key_alias, prompt_tokens, completion_tokens, total_tokens, cost_usd, status
             FROM ai_usage_ledger",
        ) {
            Ok(s) => s,
            Err(_) => return stats,
        };

        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?.max(0) as u64,
                r.get::<_, i64>(4)?.max(0) as u64,
                r.get::<_, i64>(5)?.max(0) as u64,
                r.get::<_, f64>(6)?,
                r.get::<_, String>(7)?,
            ))
        });

        if let Ok(iter) = rows {
            for (ts, provider, key_alias, p_tok, c_tok, t_tok, cost, status) in iter.flatten() {
                stats.total_calls += 1;
                stats.total_prompt_tokens += p_tok;
                stats.total_completion_tokens += c_tok;
                stats.total_tokens += t_tok;
                stats.total_estimated_cost_usd += cost;

                if ts >= day_start {
                    stats.calls_today += 1;
                    stats.tokens_today += t_tok;
                    stats.cost_today += cost;
                }

                let prov = stats.by_provider.entry(provider).or_default();
                prov.total_calls += 1;
                if status == "success" {
                    prov.successful_calls += 1;
                } else if status.contains("429") || status.contains("rate_limit") {
                    prov.rate_limit_429_calls += 1;
                }
                prov.prompt_tokens += p_tok;
                prov.completion_tokens += c_tok;
                prov.total_tokens += t_tok;
                prov.estimated_cost_usd += cost;

                let key_sum = prov.key_breakdown.entry(key_alias).or_default();
                key_sum.total_calls += 1;
                if status == "success" {
                    key_sum.successful_calls += 1;
                } else if status.contains("429") || status.contains("rate_limit") {
                    key_sum.rate_limit_429_calls += 1;
                }
                key_sum.prompt_tokens += p_tok;
                key_sum.completion_tokens += c_tok;
                key_sum.total_tokens += t_tok;
                key_sum.estimated_cost_usd += cost;
                key_sum.last_used = Utc.timestamp_opt(ts, 0).single().map(|d| d.to_rfc3339());
            }
        }

        stats
    }
}

/// Estimates token count from text using standard 3.8 chars/token ratio (ported from tcpbot).
pub fn estimate_tokens(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    ((text.len() as f64) / 3.8).ceil() as u64
}

pub fn mask_key(key: &str) -> String {
    if key.len() <= 8 {
        return "****".to_string();
    }
    format!("{}...{}", &key[..4], &key[key.len() - 4..])
}

/// Pricing table (USD per 1M tokens) for providers that do not advertise pricing in `/models`.
pub fn estimate_cost(model: &str, in_tokens: u64, out_tokens: u64) -> f64 {
    let m = model.to_lowercase();
    if m.ends_with(":free") || m.contains("local") {
        return 0.0;
    }
    let (in_per_m, out_per_m) = match m.as_str() {
        s if s.contains("flash-lite") => (0.10, 0.40),
        s if s.contains("flash") => (0.15, 0.60),
        s if s.contains("gemini") && s.contains("pro") => (1.25, 5.00),
        s if s.contains("sonnet") => (3.00, 15.00),
        s if s.contains("haiku") => (0.80, 4.00),
        s if s.contains("llama-3.3-70b") || s.contains("llama3.3") => (0.59, 0.79),
        s if s.contains("llama-3.1-8b") || s.contains("llama3.1-8b") => (0.05, 0.08),
        s if s.contains("codestral") => (0.30, 0.90),
        s if s.contains("mistral-small") => (0.10, 0.30),
        s if s.contains("mistral-large") => (2.00, 6.00),
        s if s.contains("deepseek") => (0.14, 0.28),
        _ => (0.50, 1.50),
    };

    let cost_in = (in_tokens as f64 / 1_000_000.0) * in_per_m;
    let cost_out = (out_tokens as f64 / 1_000_000.0) * out_per_m;
    cost_in + cost_out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sqlite_ledger_and_quotas() {
        let mut ledger = Ledger::open(Some(Path::new(":memory:"))).unwrap();
        assert!(ledger.available_for_rotation("groq"));
        ledger.set_quota("groq", "daily_requests", 2);
        ledger.record("groq", "test-model", "k1", 100, 50, "success", "test");
        assert!(ledger.available_for_rotation("groq"));
        ledger.record("groq", "test-model", "k1", 100, 50, "success", "test");
        assert!(!ledger.available_for_rotation("groq"));

        ledger.pause("openrouter");
        assert!(!ledger.available_for_rotation("openrouter"));
        ledger.resume("openrouter");
        assert!(ledger.available_for_rotation("openrouter"));

        let summary = ledger.daily_summary(Some("groq"));
        assert_eq!(summary.len(), 1);
        assert_eq!(summary[0].requests, 2);
        assert_eq!(summary[0].total_tokens, 300);
    }
}
