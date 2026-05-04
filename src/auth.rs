use axum::{
    extract::{Request, State},
    http::StatusCode,
    middleware::Next,
    response::Response,
};
use sha2::{Digest, Sha256};
use std::sync::Arc;

use crate::AppState;

/// Hash an API key for storage/lookup (never store plaintext).
pub fn hash_key(key: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(key.as_bytes());
    hex::encode(hasher.finalize())
}

/// Generate a new API key: "ipx-<32 hex chars>"
pub fn generate_key() -> String {
    let bytes: [u8; 16] = rand::random();
    format!("ipx-{}", hex::encode(bytes))
}

/// Extract Bearer token from Authorization header.
pub fn extract_bearer(req: &Request) -> Option<&str> {
    req.headers()
        .get("authorization")?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

/// Middleware: require valid API key, inject api_key_id into request extensions.
/// If no database configured, skip auth entirely.
pub async fn require_api_key(
    State(state): State<Arc<AppState>>,
    mut req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let Some(db) = &state.db else {
        return Ok(next.run(req).await);
    };

    let token = extract_bearer(&req).ok_or(StatusCode::UNAUTHORIZED)?;
    let key_hash = hash_key(token);

    let row: Option<(uuid::Uuid,)> = sqlx::query_as(
        "SELECT id FROM api_keys WHERE key_hash = $1 AND is_active = TRUE",
    )
    .bind(&key_hash)
    .fetch_optional(db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let (api_key_id,) = row.ok_or(StatusCode::UNAUTHORIZED)?;
    req.extensions_mut().insert(api_key_id);
    Ok(next.run(req).await)
}

/// Middleware: require admin API key.
pub async fn require_admin_key(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let token = extract_bearer(&req).ok_or(StatusCode::UNAUTHORIZED)?;
    if token != state.admin_key {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(next.run(req).await)
}
