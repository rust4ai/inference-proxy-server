use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    middleware,
    routing::{delete, get, post},
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

use crate::{AppState, auth, bedrock, db};

pub fn inference_routes(state: Arc<AppState>) -> Router<Arc<AppState>> {
    Router::new()
        .route("/chat/completions", post(chat_completions))
        .layer(middleware::from_fn_with_state(state, auth::require_api_key))
}

pub fn admin_routes(state: Arc<AppState>) -> Router<Arc<AppState>> {
    Router::new()
        .route("/api-keys", post(create_api_key))
        .route("/api-keys", get(list_api_keys))
        .route("/api-keys/{id}", delete(revoke_api_key))
        .route("/audit-logs", get(get_audit_logs))
        .layer(middleware::from_fn_with_state(state, auth::require_admin_key))
}

// ── Chat completions (passthrough to Bedrock OpenAI-compatible endpoint) ──

async fn chat_completions(
    State(state): State<Arc<AppState>>,
    req: axum::extract::Request,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let api_key_id = req.extensions().get::<Uuid>().copied();

    let remote_ip = req
        .headers()
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    let raw_bytes = axum::body::to_bytes(req.into_body(), 1024 * 1024)
        .await
        .map_err(|_| error_response(StatusCode::BAD_REQUEST, "body too large"))?;

    let mut body: serde_json::Value = serde_json::from_slice(&raw_bytes)
        .map_err(|e| error_response(StatusCode::BAD_REQUEST, &e.to_string()))?;

    // Inject default model if not specified
    if body.get("model").and_then(|m| m.as_str()).is_none() {
        body["model"] = serde_json::Value::String(state.default_model_id.clone());
    }

    let model_id = body["model"].as_str().unwrap_or(&state.default_model_id).to_string();

    let result = bedrock::chat_completions(
        &state.http_client,
        &state.bedrock_endpoint,
        &state.bedrock_bearer_token,
        &body,
    )
    .await;

    match result {
        Ok((status, resp)) => {
            let input_tokens = resp["usage"]["prompt_tokens"].as_i64().map(|v| v as i32);
            let output_tokens = resp["usage"]["completion_tokens"].as_i64().map(|v| v as i32);

            let http_status = if status.is_success() { 200 } else { status.as_u16() as i32 };
            let error_msg = if !status.is_success() {
                Some(resp.to_string())
            } else {
                None
            };

            // Audit log (fire and forget, only if DB + key present)
            if let (Some(db), Some(key_id)) = (state.db.clone(), api_key_id) {
                let ip_clone = remote_ip.clone();
                tokio::spawn(async move {
                    let _ = db::insert_audit_log(
                        &db,
                        key_id,
                        &model_id,
                        input_tokens,
                        output_tokens,
                        http_status,
                        error_msg.as_deref(),
                        ip_clone.as_deref(),
                    )
                    .await;
                });
            }

            if status.is_success() {
                Ok(Json(resp))
            } else {
                Err(error_response(
                    StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
                    &resp.to_string(),
                ))
            }
        }
        Err(e) => {
            if let (Some(db), Some(key_id)) = (state.db.clone(), api_key_id) {
                let ip_clone = remote_ip.clone();
                let err_msg = e.to_string();
                let model_id = model_id.clone();
                tokio::spawn(async move {
                    let _ = db::insert_audit_log(
                        &db,
                        key_id,
                        &model_id,
                        None,
                        None,
                        502,
                        Some(&err_msg),
                        ip_clone.as_deref(),
                    )
                    .await;
                });
            }
            Err(error_response(StatusCode::BAD_GATEWAY, &e.to_string()))
        }
    }
}

// ── Admin routes ──

#[derive(Deserialize)]
struct CreateKeyRequest {
    name: String,
}

#[derive(Serialize)]
struct CreateKeyResponse {
    key: String,
    #[serde(flatten)]
    record: db::ApiKeyRecord,
}

async fn create_api_key(
    State(state): State<Arc<AppState>>,
    Json(body): Json<CreateKeyRequest>,
) -> Result<(StatusCode, Json<CreateKeyResponse>), (StatusCode, Json<serde_json::Value>)> {
    let raw_key = auth::generate_key();
    let key_hash = auth::hash_key(&raw_key);
    let key_prefix = &raw_key[..8];

    let db = state.db.as_ref()
        .ok_or_else(|| error_response(StatusCode::SERVICE_UNAVAILABLE, "database not configured"))?;
    let record = db::insert_api_key(db, &body.name, &key_hash, key_prefix)
        .await
        .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))?;

    Ok((
        StatusCode::CREATED,
        Json(CreateKeyResponse {
            key: raw_key,
            record,
        }),
    ))
}

async fn list_api_keys(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Vec<db::ApiKeyRecord>>, (StatusCode, Json<serde_json::Value>)> {
    let db = state.db.as_ref()
        .ok_or_else(|| error_response(StatusCode::SERVICE_UNAVAILABLE, "database not configured"))?;
    let keys = db::list_api_keys(db)
        .await
        .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))?;
    Ok(Json(keys))
}

async fn revoke_api_key(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, (StatusCode, Json<serde_json::Value>)> {
    let db = state.db.as_ref()
        .ok_or_else(|| error_response(StatusCode::SERVICE_UNAVAILABLE, "database not configured"))?;
    let revoked = db::revoke_api_key(db, id)
        .await
        .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))?;

    if revoked {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(error_response(StatusCode::NOT_FOUND, "key not found or already revoked"))
    }
}

#[derive(Deserialize)]
struct AuditQuery {
    limit: Option<i64>,
    offset: Option<i64>,
    api_key_id: Option<Uuid>,
}

async fn get_audit_logs(
    State(state): State<Arc<AppState>>,
    Query(q): Query<AuditQuery>,
) -> Result<Json<Vec<db::AuditLogRecord>>, (StatusCode, Json<serde_json::Value>)> {
    let db = state.db.as_ref()
        .ok_or_else(|| error_response(StatusCode::SERVICE_UNAVAILABLE, "database not configured"))?;
    let logs = db::get_audit_logs(
        db,
        q.limit.unwrap_or(100),
        q.offset.unwrap_or(0),
        q.api_key_id,
    )
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))?;
    Ok(Json(logs))
}

fn error_response(
    status: StatusCode,
    message: &str,
) -> (StatusCode, Json<serde_json::Value>) {
    (
        status,
        Json(serde_json::json!({
            "error": {
                "message": message,
                "type": "proxy_error",
            }
        })),
    )
}
