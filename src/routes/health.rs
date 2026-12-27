use axum::{extract::State, Json};

use crate::{db, models::HealthResponse, AppState};

pub async fn health_check(State(state): State<AppState>) -> Json<HealthResponse> {
    let db_configured = state.db.is_some();
    let db_connected = match state.db.as_ref() {
        Some(pool) => db::ping(pool).await,
        None => false,
    };

    let redis_configured = state.redis.is_some();
    let redis_connected = match state.redis.as_ref() {
        Some(store) => store.ping().await,
        None => false,
    };

    Json(HealthResponse {
        ok: true,
        service: "kizhi-rust-ai",
        version: env!("CARGO_PKG_VERSION"),
        groq_configured: state.groq.is_configured(),
        preferred_model: state.groq.preferred_model().to_string(),
        auth_enabled: state.service_api_key.is_some(),
        db_configured,
        db_connected,
        redis_configured,
        redis_connected,
    })
}
