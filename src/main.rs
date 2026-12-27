mod config;
mod db;
mod error;
mod models;
mod routes;
mod services;

use std::{net::SocketAddr, time::Duration};

use axum::{
    http::{HeaderValue, Method, StatusCode},
    routing::{get, post},
    Router,
};
use sqlx::PgPool;
use tower_http::{
    cors::{Any, CorsLayer},
    timeout::TimeoutLayer,
    trace::TraceLayer,
};
use tracing::{info, warn};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use crate::{
    config::AppConfig,
    services::{llm::GroqClient, memory::RedisStore},
};

#[derive(Clone)]
pub struct AppState {
    pub groq: GroqClient,
    pub service_api_key: Option<String>,
    pub db: Option<PgPool>,
    pub redis: Option<RedisStore>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Load .env if present (never fatal when missing, e.g., in container deployments)
    let _ = dotenvy::dotenv();

    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,kizhi_rust_ai=debug".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();

    let cfg = AppConfig::from_env()?;
    let groq = GroqClient::new(cfg.groq_api_key.clone(), cfg.groq_model.clone())?;

    if !groq.is_configured() {
        warn!("GROQ_API_KEY is not set — /health works, /v1/chat will return 500 until configured.");
    }
    if cfg.service_api_key.is_none() {
        warn!("AI_SERVICE_API_KEY is not set — /v1/* endpoints are open for local development.");
    }

    let db_pool = match cfg.database_url.as_deref() {
        Some(url) => {
            let pool = db::connect_pool(url, cfg.db_max_connections).await?;
            info!(
                max_connections = cfg.db_max_connections,
                "Connected to Neon Postgres pool"
            );
            if cfg.run_migrations {
                db::run_ai_migrations(&pool).await?;
            }
            Some(pool)
        }
        None => {
            warn!("DATABASE_URL is not set — running stateless without ai schema persistence.");
            None
        }
    };

    let redis_store = match cfg.redis_url.as_deref() {
        Some(url) => match RedisStore::connect(
            url,
            cfg.redis_session_ttl_secs,
            cfg.rate_limit_max_per_minute,
        )
        .await
        {
            Ok(store) => {
                info!(
                    ttl_secs = cfg.redis_session_ttl_secs,
                    rate_limit_per_min = cfg.rate_limit_max_per_minute,
                    "Connected to Upstash Redis"
                );
                Some(store)
            }
            Err(err) => {
                warn!(error = %err, "Failed to connect to Redis — continuing without Redis cache/rate limit.");
                None
            }
        },
        None => {
            warn!("REDIS_URL is not set — running without Redis session cache or rate limiting.");
            None
        }
    };

    let state = AppState {
        groq,
        service_api_key: cfg.service_api_key.clone(),
        db: db_pool,
        redis: redis_store,
    };

    let cors = build_cors_layer(&cfg.cors_allowed_origins);

    let app = Router::new()
        .route("/health", get(routes::health::health_check))
        .route("/v1/chat", post(routes::chat::post_chat))
        .route("/v1/chat/stream", post(routes::chat::post_chat_stream))
        .route("/v1/feedback", post(routes::feedback::post_feedback))
        .route("/internal/ingest", post(routes::ingest::post_ingest))
        .with_state(state)
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            Duration::from_secs(30),
        ))
        .layer(TraceLayer::new_for_http())
        .layer(cors);

    let addr: SocketAddr = format!("{}:{}", cfg.host, cfg.port).parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    info!(%addr, model = %cfg.groq_model, "Kizhi Rust AI REST server listening");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    Ok(())
}

fn build_cors_layer(origins: &[String]) -> CorsLayer {
    if origins.iter().any(|o| o == "*") {
        return CorsLayer::new()
            .allow_origin(Any)
            .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
            .allow_headers(Any);
    }

    let parsed: Vec<HeaderValue> = origins
        .iter()
        .filter_map(|o| HeaderValue::from_str(o).ok())
        .collect();

    CorsLayer::new()
        .allow_origin(parsed)
        .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
        .allow_headers(Any)
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        let _ = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    info!("Shutdown signal received — stopping Kizhi Rust AI server");
}
