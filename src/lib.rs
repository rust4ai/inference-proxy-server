pub mod auth;
pub mod bedrock;
pub mod db;
pub mod routes;

use axum::Router;
use std::sync::Arc;
use tower_http::trace::TraceLayer;

pub struct AppState {
    pub db: Option<sqlx::PgPool>,
    pub admin_key: String,
    pub aws_region: String,
    pub bedrock_bearer_token: String,
    pub bedrock_endpoint: String,
    pub default_model_id: String,
    pub http_client: reqwest::Client,
}

pub fn build_router(state: Arc<AppState>) -> Router {
    let mut app = Router::new().nest("/v1", routes::inference_routes(state.clone()));

    if state.db.is_some() {
        app = app.nest("/admin", routes::admin_routes(state.clone()));
    }

    app.layer(TraceLayer::new_for_http()).with_state(state)
}
