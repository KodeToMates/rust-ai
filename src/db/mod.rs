use std::{str::FromStr, time::Duration};

use sqlx::{
    postgres::{PgConnectOptions, PgPoolOptions},
    PgPool,
};
use tracing::info;
use uuid::Uuid;

use crate::{
    error::AppError,
    models::{ActionLink, SourceRef},
};

const MIGRATION_0001_VERSION: &str = "0001_init_ai_schema";
const MIGRATION_0001_SQL: &str = include_str!("../../migrations/0001_init_ai_schema.sql");

/// Connect to Neon PostgreSQL using PgBouncer-safe settings (`statement_cache_capacity = 0`).
pub async fn connect_pool(database_url: &str, max_connections: u32) -> Result<PgPool, AppError> {
    let options = PgConnectOptions::from_str(database_url)
        .map_err(|e| AppError::Config(format!("Invalid DATABASE_URL: {e}")))?
        .statement_cache_capacity(0);

    PgPoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(10))
        .idle_timeout(Duration::from_secs(180))
        .connect_with(options)
        .await
        .map_err(|e| AppError::Internal(format!("Failed to connect to Postgres: {e}")))
}

/// Applies `ai` schema migrations tracked exclusively in `ai._schema_migrations`
/// so Spring Boot's `public.flyway_schema_history` is never touched.
pub async fn run_ai_migrations(pool: &PgPool) -> Result<(), AppError> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| AppError::Internal(format!("Migration transaction start failed: {e}")))?;

    sqlx::query("CREATE SCHEMA IF NOT EXISTS ai")
        .execute(&mut *tx)
        .await
        .map_err(|e| AppError::Internal(format!("Failed to ensure ai schema: {e}")))?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS ai._schema_migrations (
            version TEXT PRIMARY KEY,
            applied_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )
        "#,
    )
    .execute(&mut *tx)
    .await
    .map_err(|e| AppError::Internal(format!("Failed to create ai._schema_migrations: {e}")))?;

    let already_applied: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM ai._schema_migrations WHERE version = $1)",
    )
    .bind(MIGRATION_0001_VERSION)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| AppError::Internal(format!("Failed checking migration state: {e}")))?;

    if !already_applied {
        sqlx::raw_sql(MIGRATION_0001_SQL)
            .execute(&mut *tx)
            .await
            .map_err(|e| {
                AppError::Internal(format!("Failed running {MIGRATION_0001_VERSION}: {e}"))
            })?;

        sqlx::query("INSERT INTO ai._schema_migrations (version) VALUES ($1)")
            .bind(MIGRATION_0001_VERSION)
            .execute(&mut *tx)
            .await
            .map_err(|e| AppError::Internal(format!("Failed recording migration version: {e}")))?;

        info!(version = MIGRATION_0001_VERSION, "Applied ai schema migration");
    }

    tx.commit()
        .await
        .map_err(|e| AppError::Internal(format!("Migration commit failed: {e}")))?;

    Ok(())
}

pub async fn ping(pool: &PgPool) -> bool {
    sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(pool)
        .await
        .is_ok()
}

pub async fn ensure_conversation(
    pool: &PgPool,
    conversation_id: Uuid,
    session_id: &str,
) -> Result<(), AppError> {
    sqlx::query(
        r#"
        INSERT INTO ai.conversations (id, session_id)
        VALUES ($1, $2)
        ON CONFLICT (id) DO UPDATE SET updated_at = NOW()
        "#,
    )
    .bind(conversation_id)
    .bind(session_id)
    .execute(pool)
    .await
    .map_err(|e| AppError::Internal(format!("Failed to upsert conversation: {e}")))?;

    Ok(())
}

pub struct NewMessage<'a> {
    pub conversation_id: Uuid,
    pub role: &'a str,
    pub content: &'a str,
    pub model: Option<&'a str>,
    pub action_links: &'a [ActionLink],
    pub sources: &'a [SourceRef],
    pub prompt_tokens: Option<i32>,
    pub completion_tokens: Option<i32>,
    pub latency_ms: Option<i32>,
}

pub async fn record_message(pool: &PgPool, msg: NewMessage<'_>) -> Result<i64, AppError> {
    let action_links_json = serde_json::to_value(msg.action_links)
        .map_err(|e| AppError::Internal(format!("Failed to serialize action_links: {e}")))?;
    let sources_json = serde_json::to_value(msg.sources)
        .map_err(|e| AppError::Internal(format!("Failed to serialize sources: {e}")))?;

    let id: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO ai.messages (
            conversation_id,
            role,
            content,
            model,
            action_links,
            sources,
            prompt_tokens,
            completion_tokens,
            latency_ms
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
        RETURNING id
        "#,
    )
    .bind(msg.conversation_id)
    .bind(msg.role)
    .bind(msg.content)
    .bind(msg.model)
    .bind(action_links_json)
    .bind(sources_json)
    .bind(msg.prompt_tokens)
    .bind(msg.completion_tokens)
    .bind(msg.latency_ms)
    .fetch_one(pool)
    .await
    .map_err(|e| AppError::Internal(format!("Failed to insert message: {e}")))?;

    Ok(id)
}

pub async fn record_feedback(
    pool: &PgPool,
    message_id: i64,
    rating: i16,
    note: Option<&str>,
) -> Result<i64, AppError> {
    let id: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO ai.feedback (message_id, rating, note)
        VALUES ($1, $2, $3)
        RETURNING id
        "#,
    )
    .bind(message_id)
    .bind(rating)
    .bind(note)
    .fetch_one(pool)
    .await
    .map_err(|e| {
        if let sqlx::Error::Database(db_err) = &e {
            if db_err.code().as_deref() == Some("23503") {
                return AppError::BadRequest(format!("Unknown messageId: {message_id}"));
            }
        }
        AppError::Internal(format!("Failed to insert feedback: {e}"))
    })?;

    Ok(id)
}
