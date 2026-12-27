use axum::{extract::State, http::HeaderMap, Json};

use crate::{
    db,
    error::AppError,
    models::{FeedbackRequest, FeedbackResponse},
    routes::chat::verify_service_key,
    services::llm::truncate_chars,
    AppState,
};

const MAX_NOTE_CHARS: usize = 500;

pub async fn post_feedback(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<FeedbackRequest>,
) -> Result<Json<FeedbackResponse>, AppError> {
    verify_service_key(state.service_api_key.as_deref(), &headers)?;

    if payload.rating != 1 && payload.rating != -1 {
        return Err(AppError::BadRequest(
            "rating must be 1 (thumbs up) or -1 (thumbs down)".to_string(),
        ));
    }

    let Some(pool) = state.db.as_ref() else {
        return Err(AppError::Config(
            "DATABASE_URL is not configured — feedback persistence is unavailable".to_string(),
        ));
    };

    let clean_note = payload
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, MAX_NOTE_CHARS));

    let feedback_id = db::record_feedback(
        pool,
        payload.message_id,
        payload.rating,
        clean_note.as_deref(),
    )
    .await?;

    Ok(Json(FeedbackResponse {
        ok: true,
        feedback_id,
    }))
}
