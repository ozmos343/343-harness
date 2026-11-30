use thiserror::Error;

#[derive(Debug, Error)]
pub enum ProviderError {
    #[error("Rate limit / Quota exceeded (HTTP {status}): {message}")]
    RateLimitOrQuota {
        status: u16,
        retry_after: Option<u64>,
        message: String,
    },

    #[error("Server error (HTTP {status}): {message}")]
    ServerFault { status: u16, message: String },

    #[error("Auth or billing error (HTTP {status}): {message}")]
    AuthOrBilling { status: u16, message: String },

    #[error("Bad request (HTTP {status}): {message}")]
    BadRequest { status: u16, message: String },

    #[error("Network / Timeout error: {message}")]
    Network { message: String },

    #[error("Context window exceeded: {message}")]
    ContextExceeded { message: String },

    #[error("Provider error: {0}")]
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorAction {
    Failover {
        cooldown_secs: u64,
        is_quota: bool,
        event_kind: String,
        detail: String,
    },
    FatalClientError {
        detail: String,
    },
}

impl ProviderError {
    pub fn classify(&self, default_cooldown: u64, rate_limit_cooldown: u64) -> ErrorAction {
        match self {
            ProviderError::RateLimitOrQuota {
                status,
                retry_after,
                message,
            } => {
                let cooldown = retry_after.unwrap_or(rate_limit_cooldown);
                ErrorAction::Failover {
                    cooldown_secs: cooldown,
                    is_quota: true,
                    event_kind: "quota_429".to_string(),
                    detail: format!("Status {}: {}", status, message),
                }
            }
            ProviderError::ServerFault { status, message } => ErrorAction::Failover {
                cooldown_secs: default_cooldown,
                is_quota: false,
                event_kind: "timeout_5xx".to_string(),
                detail: format!("Server fault {}: {}", status, message),
            },
            ProviderError::Network { message } => ErrorAction::Failover {
                cooldown_secs: default_cooldown,
                is_quota: false,
                event_kind: "timeout_5xx".to_string(),
                detail: format!("Network/Timeout: {}", message),
            },
            ProviderError::AuthOrBilling { status, message } => ErrorAction::Failover {
                cooldown_secs: default_cooldown.max(3600), // Cool down for at least an hour
                is_quota: false,
                event_kind: "auth_or_billing".to_string(),
                detail: format!("Auth/Billing error {}: {}", status, message),
            },
            ProviderError::BadRequest { status, message } => ErrorAction::FatalClientError {
                detail: format!("Bad request {}: {}", status, message),
            },
            ProviderError::ContextExceeded { message } => ErrorAction::Failover {
                cooldown_secs: 60,
                is_quota: false,
                event_kind: "context_exceeded".to_string(),
                detail: message.clone(),
            },
            ProviderError::Other(msg) => ErrorAction::Failover {
                cooldown_secs: default_cooldown,
                is_quota: false,
                event_kind: "error".to_string(),
                detail: msg.clone(),
            },
        }
    }
}
