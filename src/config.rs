use std::env;

use crate::error::AppError;

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub host: String,
    pub port: u16,
    pub groq_api_key: Option<String>,
    pub groq_model: String,
    pub service_api_key: Option<String>,
    pub cors_allowed_origins: Vec<String>,
    pub database_url: Option<String>,
    pub db_max_connections: u32,
    pub run_migrations: bool,
    pub redis_url: Option<String>,
    pub redis_session_ttl_secs: u64,
    pub rate_limit_max_per_minute: u64,
}

impl AppConfig {
    pub fn from_env() -> Result<Self, AppError> {
        let host = env::var("HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
        let port = env::var("PORT")
            .unwrap_or_else(|_| "8090".to_string())
            .parse::<u16>()
            .map_err(|_| AppError::Config("PORT must be a valid u16 integer".to_string()))?;

        let groq_api_key = read_non_empty_env("GROQ_API_KEY");
        let groq_model = read_non_empty_env("GROQ_MODEL")
            .unwrap_or_else(|| "qwen/qwen3.8-27b".to_string());
        let service_api_key = read_non_empty_env("AI_SERVICE_API_KEY");

        let cors_allowed_origins = env::var("CORS_ALLOWED_ORIGINS")
            .unwrap_or_else(|_| "http://localhost:3000,https://www.kodetomates.in".to_string())
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect();

        let database_url = read_non_empty_env("DATABASE_URL");
        let db_max_connections = env::var("DB_MAX_CONNECTIONS")
            .unwrap_or_else(|_| "5".to_string())
            .parse::<u32>()
            .map_err(|_| {
                AppError::Config("DB_MAX_CONNECTIONS must be a valid positive integer".to_string())
            })?
            .max(1);

        let run_migrations = matches!(
            env::var("RUN_MIGRATIONS")
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase()
                .as_str(),
            "true" | "1" | "yes"
        );

        let redis_url = read_non_empty_env("REDIS_URL");
        let redis_session_ttl_secs = env::var("REDIS_SESSION_TTL_SECS")
            .unwrap_or_else(|_| "86400".to_string())
            .parse::<u64>()
            .map_err(|_| {
                AppError::Config("REDIS_SESSION_TTL_SECS must be a positive integer".to_string())
            })?
            .max(60);

        let rate_limit_max_per_minute = env::var("RATE_LIMIT_MAX_PER_MINUTE")
            .unwrap_or_else(|_| "20".to_string())
            .parse::<u64>()
            .map_err(|_| {
                AppError::Config(
                    "RATE_LIMIT_MAX_PER_MINUTE must be a positive integer".to_string(),
                )
            })?
            .max(1);

        Ok(Self {
            host,
            port,
            groq_api_key,
            groq_model,
            service_api_key,
            cors_allowed_origins,
            database_url,
            db_max_connections,
            run_migrations,
            redis_url,
            redis_session_ttl_secs,
            rate_limit_max_per_minute,
        })
    }
}

fn read_non_empty_env(key: &str) -> Option<String> {
    env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}
