use axum::{extract::State, http::HeaderMap, Json};
use tracing::info;

use crate::{
    error::AppError,
    models::{IngestRequest, IngestResponse},
    routes::chat::verify_service_key,
    services::rag,
    AppState,
};

pub async fn post_ingest(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<IngestRequest>,
) -> Result<Json<IngestResponse>, AppError> {
    verify_service_key(state.service_api_key.as_deref(), &headers)?;

    let Some(pool) = state.db.as_ref() else {
        return Err(AppError::Config(
            "DATABASE_URL is not configured — RAG ingestion requires Postgres".to_string(),
        ));
    };

    let mut docs = Vec::new();
    let mut active_blog_ids = Vec::new();

    if payload.include_built_in {
        docs.extend(rag::built_in_documents());
    }
    if payload.include_blogs {
        let blog_docs = rag::load_published_blog_documents(pool).await?;
        active_blog_ids = blog_docs.iter().map(|d| d.source_id.clone()).collect();
        docs.extend(blog_docs);
    }
    docs.extend(payload.documents);

    let total_documents = docs.len();
    let stats = rag::upsert_documents(pool, &docs).await?;
    let pruned = if payload.include_blogs {
        rag::prune_removed_blog_documents(pool, &active_blog_ids).await?
    } else {
        0
    };

    info!(
        total_documents,
        ingested = stats.ingested,
        skipped = stats.skipped,
        chunks_created = stats.chunks_created,
        pruned,
        "Completed RAG ingestion"
    );

    Ok(Json(IngestResponse {
        ok: true,
        total_documents,
        ingested: stats.ingested,
        skipped: stats.skipped,
        chunks_created: stats.chunks_created,
        pruned,
    }))
}
