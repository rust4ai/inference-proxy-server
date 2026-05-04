use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

#[derive(Serialize, FromRow)]
pub struct ApiKeyRecord {
    pub id: Uuid,
    pub name: String,
    pub key_prefix: String,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, FromRow)]
pub struct AuditLogRecord {
    pub id: Uuid,
    pub api_key_id: Uuid,
    pub model: String,
    pub input_tokens: Option<i32>,
    pub output_tokens: Option<i32>,
    pub status_code: i32,
    pub error_message: Option<String>,
    pub request_ip: Option<String>,
    pub created_at: DateTime<Utc>,
}

pub async fn insert_api_key(
    pool: &PgPool,
    name: &str,
    key_hash: &str,
    key_prefix: &str,
) -> Result<ApiKeyRecord, sqlx::Error> {
    sqlx::query_as::<_, ApiKeyRecord>(
        "INSERT INTO api_keys (name, key_hash, key_prefix) VALUES ($1, $2, $3)
         RETURNING id, name, key_prefix, is_active, created_at, revoked_at",
    )
    .bind(name)
    .bind(key_hash)
    .bind(key_prefix)
    .fetch_one(pool)
    .await
}

pub async fn list_api_keys(pool: &PgPool) -> Result<Vec<ApiKeyRecord>, sqlx::Error> {
    sqlx::query_as::<_, ApiKeyRecord>(
        "SELECT id, name, key_prefix, is_active, created_at, revoked_at
         FROM api_keys ORDER BY created_at DESC",
    )
    .fetch_all(pool)
    .await
}

pub async fn revoke_api_key(pool: &PgPool, id: Uuid) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE api_keys SET is_active = FALSE, revoked_at = now() WHERE id = $1 AND is_active = TRUE",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn insert_audit_log(
    pool: &PgPool,
    api_key_id: Uuid,
    model: &str,
    input_tokens: Option<i32>,
    output_tokens: Option<i32>,
    status_code: i32,
    error_message: Option<&str>,
    request_ip: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO audit_logs (api_key_id, model, input_tokens, output_tokens, status_code, error_message, request_ip)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(api_key_id)
    .bind(model)
    .bind(input_tokens)
    .bind(output_tokens)
    .bind(status_code)
    .bind(error_message)
    .bind(request_ip)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn get_audit_logs(
    pool: &PgPool,
    limit: i64,
    offset: i64,
    api_key_id: Option<Uuid>,
) -> Result<Vec<AuditLogRecord>, sqlx::Error> {
    if let Some(kid) = api_key_id {
        sqlx::query_as::<_, AuditLogRecord>(
            "SELECT id, api_key_id, model, input_tokens, output_tokens, status_code,
                    error_message, request_ip, created_at
             FROM audit_logs WHERE api_key_id = $1
             ORDER BY created_at DESC LIMIT $2 OFFSET $3",
        )
        .bind(kid)
        .bind(limit)
        .bind(offset)
        .fetch_all(pool)
        .await
    } else {
        sqlx::query_as::<_, AuditLogRecord>(
            "SELECT id, api_key_id, model, input_tokens, output_tokens, status_code,
                    error_message, request_ip, created_at
             FROM audit_logs
             ORDER BY created_at DESC LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(pool)
        .await
    }
}
