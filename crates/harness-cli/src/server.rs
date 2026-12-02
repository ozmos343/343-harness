use agy_session::models::{CanonicalMessage, Role, ToolCall};
use axum::{
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use chrono::Utc;
use router::adapters::ToolDefinition;
use router::pool::PoolRouter;
use serde::Deserialize;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::Mutex;
use tracing::{info, warn};

#[derive(Clone)]
struct AppState {
    router: Arc<Mutex<PoolRouter>>,
    api_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ChatCompletionRequest {
    #[serde(default)]
    model: Option<String>,
    messages: Vec<OpenAiMessage>,
    #[serde(default)]
    tools: Option<Vec<Value>>,
    #[serde(default)]
    stream: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct OpenAiMessage {
    role: String,
    #[serde(default)]
    content: Value,
    #[serde(default)]
    tool_call_id: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<Value>>,
}

#[derive(Debug, Deserialize)]
struct UsageQuery {
    #[serde(default)]
    period: Option<String>,
    #[serde(default)]
    provider: Option<String>,
}

#[derive(Debug, Deserialize)]
struct QuotaActionRequest {
    provider: String,
    action: String, // "pause" | "resume" | "reset" | "set_quota"
    #[serde(default)]
    quota_type: Option<String>,
    #[serde(default)]
    limit: Option<u64>,
}

fn check_auth(headers: &HeaderMap, expected: &Option<String>) -> Result<(), Response> {
    let Some(token) = expected else {
        return Ok(());
    };
    if token.is_empty() {
        return Ok(());
    }
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let provided = auth
        .strip_prefix("Bearer ")
        .or_else(|| auth.strip_prefix("bearer "))
        .unwrap_or("");
    if provided == token {
        Ok(())
    } else {
        Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({
                "error": {
                    "message": "Invalid or missing Bearer token",
                    "type": "authentication_error"
                }
            })),
        )
            .into_response())
    }
}

fn extract_content_string(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| {
                if p.get("type").and_then(|t| t.as_str()) == Some("text") {
                    p.get("text").and_then(|t| t.as_str()).map(|s| s.to_string())
                } else {
                    p.as_str().map(|s| s.to_string())
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn convert_tools(raw_tools: Option<Vec<Value>>) -> Vec<ToolDefinition> {
    let Some(arr) = raw_tools else {
        return Vec::new();
    };
    arr.into_iter()
        .filter_map(|t| {
            let func = t.get("function").unwrap_or(&t);
            let name = func.get("name")?.as_str()?.to_string();
            let description = func
                .get("description")
                .and_then(|d| d.as_str())
                .unwrap_or("")
                .to_string();
            let parameters = func
                .get("parameters")
                .cloned()
                .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
            Some(ToolDefinition {
                name,
                description,
                parameters,
            })
        })
        .collect()
}

async fn handle_health(State(state): State<AppState>) -> Response {
    let mut r = state.router.lock().await;
    let ollama = r.ollama_liveness().await;
    let readiness = r.provider_readiness();
    let quotas = r.ledger.quota_statuses(&readiness);

    let providers: Vec<Value> = r
        .config
        .pool
        .iter()
        .map(|entry| {
            let q = quotas.iter().find(|qs| qs.provider == entry.name);
            json!({
                "name": entry.name,
                "protocol": entry.protocol,
                "priority": entry.priority,
                "configured": entry.is_configured(),
                "model_pin": if entry.model.is_empty() { Value::Null } else { json!(entry.model) },
                "in_rotation": q.map(|x| x.in_rotation).unwrap_or(false),
                "paused": q.map(|x| x.paused).unwrap_or(false),
                "cooling_down": q.map(|x| x.cooling_down).unwrap_or(false),
            })
        })
        .collect();

    Json(json!({
        "status": "ok",
        "service": "343-harness",
        "ollama_first": r.config.routing.ollama_first,
        "ollama": ollama,
        "providers": providers,
    }))
    .into_response()
}

async fn handle_models(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(resp) = check_auth(&headers, &state.api_token) {
        return resp;
    }

    let mut r = state.router.lock().await;
    let models = r.list_models().await;
    let now = Utc::now().timestamp();

    let data: Vec<Value> = models
        .into_iter()
        .map(|m| {
            json!({
                "id": m.id,
                "object": "model",
                "created": now,
                "owned_by": m.provider,
                "protocol": m.protocol,
                "context_length": m.context_length,
                "supports_tools": m.supports_tools,
                "pricing": {
                    "input_per_1m_usd": m.input_cost_per_m,
                    "output_per_1m_usd": m.output_cost_per_m,
                    "source": m.pricing_source,
                }
            })
        })
        .collect();

    Json(json!({
        "object": "list",
        "data": data,
    }))
    .into_response()
}

async fn handle_usage(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<UsageQuery>,
) -> Response {
    if let Err(resp) = check_auth(&headers, &state.api_token) {
        return resp;
    }

    let r = state.router.lock().await;
    let period = q.period.as_deref().unwrap_or("daily");
    let daily = r.ledger.daily_summary(q.provider.as_deref());
    let monthly = r.ledger.monthly_summary();
    let stats = r.ledger.compute_stats();

    Json(json!({
        "period": period,
        "totals": {
            "total_calls": stats.total_calls,
            "calls_today": stats.calls_today,
            "total_tokens": stats.total_tokens,
            "tokens_today": stats.tokens_today,
            "total_estimated_cost_usd": stats.total_estimated_cost_usd,
            "cost_today_usd": stats.cost_today,
        },
        "daily": daily,
        "monthly": monthly,
    }))
    .into_response()
}

async fn handle_quota(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(resp) = check_auth(&headers, &state.api_token) {
        return resp;
    }

    let r = state.router.lock().await;
    let readiness = r.provider_readiness();
    let statuses = r.ledger.quota_statuses(&readiness);

    Json(json!({
        "quotas": statuses,
    }))
    .into_response()
}

async fn handle_quota_action(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<QuotaActionRequest>,
) -> Response {
    if let Err(resp) = check_auth(&headers, &state.api_token) {
        return resp;
    }

    let r = state.router.lock().await;
    match req.action.as_str() {
        "pause" => {
            r.ledger.pause(&req.provider);
            Json(json!({ "ok": true, "provider": req.provider, "action": "paused" })).into_response()
        }
        "resume" => {
            r.ledger.resume(&req.provider);
            Json(json!({ "ok": true, "provider": req.provider, "action": "resumed" })).into_response()
        }
        "reset" => {
            r.ledger.reset_cooldown(&req.provider);
            Json(json!({ "ok": true, "provider": req.provider, "action": "cooldown_reset" }))
                .into_response()
        }
        "set_quota" => {
            let qt = req.quota_type.as_deref().unwrap_or("daily_tokens");
            let lim = req.limit.unwrap_or(0);
            let ok = r.ledger.set_quota(&req.provider, qt, lim);
            Json(json!({ "ok": ok, "provider": req.provider, "quota_type": qt, "limit": lim }))
                .into_response()
        }
        other => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": format!("Unknown quota action '{}'", other) })),
        )
            .into_response(),
    }
}

async fn handle_chat_completions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<ChatCompletionRequest>,
) -> Response {
    if let Err(resp) = check_auth(&headers, &state.api_token) {
        return resp;
    }

    let client_name = headers
        .get("x-harness-client")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("http")
        .to_string();
    let user_name = headers
        .get("x-harness-user")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("anonymous")
        .to_string();

    let mut system_parts = Vec::new();
    let mut canonical_msgs = Vec::new();
    let now_rfc = Utc::now().to_rfc3339();

    for (idx, m) in req.messages.into_iter().enumerate() {
        let text = extract_content_string(&m.content);
        match m.role.as_str() {
            "system" => {
                if !text.is_empty() {
                    system_parts.push(text);
                }
            }
            "user" => canonical_msgs.push(CanonicalMessage {
                id: format!("req_{}", idx),
                role: Role::User,
                content: text,
                tool_calls: Vec::new(),
                tool_call_id: None,
                timestamp: now_rfc.clone(),
                provider_entry: None,
            }),
            "assistant" => {
                let tcs: Vec<ToolCall> = m
                    .tool_calls
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|tc| {
                        let id = tc.get("id")?.as_str()?.to_string();
                        let func = tc.get("function")?;
                        let name = func.get("name")?.as_str()?.to_string();
                        let args_val = match func.get("arguments") {
                            Some(Value::String(s)) => {
                                serde_json::from_str(s).unwrap_or(Value::Null)
                            }
                            Some(other) => other.clone(),
                            None => Value::Null,
                        };
                        Some(ToolCall {
                            id,
                            name,
                            arguments_json: args_val,
                        })
                    })
                    .collect();
                canonical_msgs.push(CanonicalMessage {
                    id: format!("req_{}", idx),
                    role: Role::Assistant,
                    content: text,
                    tool_calls: tcs,
                    tool_call_id: None,
                    timestamp: now_rfc.clone(),
                    provider_entry: None,
                });
            }
            "tool" => canonical_msgs.push(CanonicalMessage {
                id: format!("req_{}", idx),
                role: Role::Tool,
                content: text,
                tool_calls: Vec::new(),
                tool_call_id: m.tool_call_id,
                timestamp: now_rfc.clone(),
                provider_entry: None,
            }),
            _ => {}
        }
    }

    let system_prompt = system_parts.join("\n\n");
    let tools = convert_tools(req.tools);

    let result = {
        let mut r = state.router.lock().await;
        r.chat_completion(
            canonical_msgs,
            system_prompt,
            req.model.as_deref(),
            &tools,
            &client_name,
            &user_name,
        )
        .await
    };

    match result {
        Ok(routed) => {
            let completion_id = format!("chatcmpl-{}", uuid::Uuid::new_v4());
            let created = Utc::now().timestamp();
            let total_tokens = routed.prompt_tokens + routed.completion_tokens;

            let tool_calls_json: Option<Vec<Value>> = if routed.response.tool_calls.is_empty() {
                None
            } else {
                Some(
                    routed
                        .response
                        .tool_calls
                        .iter()
                        .map(|tc| {
                            json!({
                                "id": tc.id,
                                "type": "function",
                                "function": {
                                    "name": tc.name,
                                    "arguments": tc.arguments_json.to_string(),
                                }
                            })
                        })
                        .collect(),
                )
            };

            let finish_reason = if tool_calls_json.is_some() {
                "tool_calls"
            } else {
                "stop"
            };

            if req.stream.unwrap_or(false) {
                // Valid OpenAI-compatible SSE envelope so streaming clients work out of the box
                let mut delta = json!({
                    "role": "assistant",
                    "content": routed.response.content,
                });
                if let Some(tcs) = tool_calls_json {
                    delta["tool_calls"] = json!(tcs);
                }

                let chunk1 = json!({
                    "id": completion_id,
                    "object": "chat.completion.chunk",
                    "created": created,
                    "model": routed.model,
                    "choices": [{
                        "index": 0,
                        "delta": delta,
                        "finish_reason": Value::Null
                    }]
                });
                let chunk2 = json!({
                    "id": completion_id,
                    "object": "chat.completion.chunk",
                    "created": created,
                    "model": routed.model,
                    "choices": [{
                        "index": 0,
                        "delta": {},
                        "finish_reason": finish_reason
                    }],
                    "usage": {
                        "prompt_tokens": routed.prompt_tokens,
                        "completion_tokens": routed.completion_tokens,
                        "total_tokens": total_tokens
                    }
                });

                let sse_body = format!(
                    "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                    chunk1, chunk2
                );

                let mut resp = (StatusCode::OK, sse_body).into_response();
                resp.headers_mut().insert(
                    "content-type",
                    HeaderValue::from_static("text/event-stream"),
                );
                attach_harness_headers(&mut resp, &routed.provider_entry, &routed.model, &routed.key_alias);
                return resp;
            }

            let mut msg_obj = json!({
                "role": "assistant",
                "content": routed.response.content,
            });
            if let Some(tcs) = tool_calls_json {
                msg_obj["tool_calls"] = json!(tcs);
            }

            let body = json!({
                "id": completion_id,
                "object": "chat.completion",
                "created": created,
                "model": routed.model,
                "choices": [{
                    "index": 0,
                    "message": msg_obj,
                    "finish_reason": finish_reason
                }],
                "usage": {
                    "prompt_tokens": routed.prompt_tokens,
                    "completion_tokens": routed.completion_tokens,
                    "total_tokens": total_tokens
                }
            });

            let mut resp = Json(body).into_response();
            attach_harness_headers(&mut resp, &routed.provider_entry, &routed.model, &routed.key_alias);
            resp
        }
        Err(e) => {
            warn!("[serve] Inference failed: {}", e);
            (
                StatusCode::BAD_GATEWAY,
                Json(json!({
                    "error": {
                        "message": e.to_string(),
                        "type": "upstream_error"
                    }
                })),
            )
                .into_response()
        }
    }
}

fn attach_harness_headers(resp: &mut Response, provider: &str, model: &str, key_alias: &str) {
    if let Ok(v) = HeaderValue::from_str(provider) {
        resp.headers_mut().insert("x-harness-provider", v);
    }
    if let Ok(v) = HeaderValue::from_str(model) {
        resp.headers_mut().insert("x-harness-model", v);
    }
    if let Ok(v) = HeaderValue::from_str(key_alias) {
        resp.headers_mut().insert("x-harness-key", v);
    }
}

pub async fn run_server(
    router: PoolRouter,
    host: &str,
    port: u16,
    api_token: Option<String>,
) -> anyhow::Result<()> {
    let state = AppState {
        router: Arc::new(Mutex::new(router)),
        api_token: api_token.filter(|t| !t.trim().is_empty()),
    };

    let app = Router::new()
        .route("/health", get(handle_health))
        .route("/v1/models", get(handle_models))
        .route("/v1/chat/completions", post(handle_chat_completions))
        .route("/usage", get(handle_usage))
        .route("/quota", get(handle_quota))
        .route("/quota/action", post(handle_quota_action))
        .with_state(state);

    let addr: SocketAddr = format!("{}:{}", host, port).parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!("343-harness inference service listening on http://{}", addr);
    println!("  POST /v1/chat/completions  (OpenAI-compatible, model optional)");
    println!("  GET  /v1/models            (live negotiated models + pricing)");
    println!("  GET  /usage                (SQLite daily/monthly usage)");
    println!("  GET  /quota                (provider rotation & quota status)");
    println!("  GET  /health               (harness + Ollama liveness)");
    info!("Listening on http://{}", addr);

    axum::serve(listener, app).await?;
    Ok(())
}
