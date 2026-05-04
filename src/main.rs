use inference_proxy_server::{AppState, build_router};
use sqlx::postgres::PgPoolOptions;
use std::sync::Arc;

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let admin_key = std::env::var("ADMIN_API_KEY").unwrap_or_default();
    let aws_region = std::env::var("AWS_REGION")
        .or_else(|_| std::env::var("AWS_DEFAULT_REGION"))
        .unwrap_or_else(|_| "us-east-1".into());
    let bedrock_bearer_token =
        std::env::var("BEDROCK_BEARER_TOKEN").expect("BEDROCK_BEARER_TOKEN must be set");
    let default_model_id = std::env::var("DEFAULT_MODEL_ID")
        .unwrap_or_else(|_| "openai.gpt-oss-20b-1:0".into());

    let pool = match std::env::var("DATABASE_URL") {
        Ok(url) => {
            let pool = PgPoolOptions::new()
                .max_connections(20)
                .connect(&url)
                .await
                .expect("Failed to connect to Postgres");

            tracing::info!("Database connected — API keys + audit logging enabled");
            Some(pool)
        }
        Err(_) => {
            tracing::warn!("DATABASE_URL not set — running without API key auth or audit logging");
            None
        }
    };

    if pool.is_some() && admin_key.is_empty() {
        panic!("ADMIN_API_KEY must be set when DATABASE_URL is configured");
    }

    let bedrock_endpoint = std::env::var("BEDROCK_ENDPOINT").unwrap_or_else(|_| {
        format!("https://bedrock-runtime.{aws_region}.amazonaws.com")
    });

    let state = Arc::new(AppState {
        db: pool,
        admin_key,
        aws_region,
        bedrock_bearer_token,
        bedrock_endpoint,
        default_model_id,
        http_client: reqwest::Client::new(),
    });

    let app = build_router(state);

    let bind_addr = std::env::var("BIND_ADDR").unwrap_or_else(|_| "0.0.0.0:3000".into());
    let listener = tokio::net::TcpListener::bind(&bind_addr).await.unwrap();
    tracing::info!("Listening on {bind_addr}");
    axum::serve(listener, app).await.unwrap();
}
