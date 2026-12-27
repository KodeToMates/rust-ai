use std::{convert::Infallible, time::Instant};

use axum::{
    extract::State,
    http::HeaderMap,
    response::sse::{Event, KeepAlive, Sse},
    Json,
};
use futures_util::{stream, Stream, StreamExt};
use serde_json::json;
use tokio::sync::mpsc;
use tracing::{debug, warn};
use uuid::Uuid;

use crate::{
    db::{self, NewMessage},
    error::AppError,
    models::{ChatRequest, ChatResponse},
    services::{
        actions::determine_action_links,
        llm::{truncate_chars, ThinkFilter, MAX_MESSAGE_CHARS},
        rag,
    },
    AppState,
};

pub async fn post_chat(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<ChatRequest>,
) -> Result<Json<ChatResponse>, AppError> {
    verify_service_key(state.service_api_key.as_deref(), &headers)?;

    let trimmed = payload.message.trim();
    if trimmed.is_empty() {
        return Err(AppError::BadRequest("Message cannot be empty.".to_string()));
    }
    let user_message = truncate_chars(trimmed, MAX_MESSAGE_CHARS);

    let client_ip = extract_client_ip(&headers);
    if let Some(redis) = state.redis.as_ref() {
        redis.check_rate_limit(&client_ip).await?;
    }

    let conversation_id = payload.conversation_id.unwrap_or_else(Uuid::new_v4);
    let session_id = payload.session_id.as_deref().unwrap_or("anonymous");

    let effective_history = if payload.history.is_empty() && payload.conversation_id.is_some() {
        if let Some(redis) = state.redis.as_ref() {
            redis.load_history(conversation_id).await
        } else {
            Vec::new()
        }
    } else {
        payload.history
    };

    let retrieved_chunks = match state.db.as_ref() {
        Some(pool) => rag::retrieve_relevant_chunks(pool, &user_message).await,
        None => Vec::new(),
    };
    let rag_context = rag::format_rag_context(&retrieved_chunks);
    let sources = rag::chunks_to_sources(&retrieved_chunks);
    let rag_top_score = retrieved_chunks.first().map(|c| c.score);

    let completion = state
        .groq
        .chat(&user_message, &effective_history, rag_context.as_deref())
        .await?;
    let action_links = determine_action_links(&user_message, &completion.reply);

    if let Some(redis) = state.redis.as_ref() {
        redis
            .append_turn(conversation_id, &user_message, &completion.reply)
            .await;
    }

    let message_id = persist_turn(
        &state,
        conversation_id,
        session_id,
        &user_message,
        &completion.reply,
        &completion.model,
        &action_links,
        &sources,
        completion.prompt_tokens.map(|v| v as i32),
        completion.completion_tokens.map(|v| v as i32),
        Some(completion.latency_ms.min(i32::MAX as u64) as i32),
    )
    .await;

    debug!(
        %conversation_id,
        session_id,
        ?message_id,
        ?rag_top_score,
        sources_count = sources.len(),
        model = %completion.model,
        latency_ms = completion.latency_ms,
        "Handled /v1/chat request"
    );

    Ok(Json(ChatResponse {
        reply: completion.reply,
        model: completion.model,
        action_links,
        sources,
        conversation_id,
        message_id,
        latency_ms: completion.latency_ms,
        prompt_tokens: completion.prompt_tokens,
        completion_tokens: completion.completion_tokens,
    }))
}

pub async fn post_chat_stream(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<ChatRequest>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, AppError> {
    verify_service_key(state.service_api_key.as_deref(), &headers)?;

    let trimmed = payload.message.trim();
    if trimmed.is_empty() {
        return Err(AppError::BadRequest("Message cannot be empty.".to_string()));
    }
    let user_message = truncate_chars(trimmed, MAX_MESSAGE_CHARS);

    let client_ip = extract_client_ip(&headers);
    if let Some(redis) = state.redis.as_ref() {
        redis.check_rate_limit(&client_ip).await?;
    }

    let conversation_id = payload.conversation_id.unwrap_or_else(Uuid::new_v4);
    let session_id = payload
        .session_id
        .unwrap_or_else(|| "anonymous".to_string());

    let effective_history = if payload.history.is_empty() && payload.conversation_id.is_some() {
        if let Some(redis) = state.redis.as_ref() {
            redis.load_history(conversation_id).await
        } else {
            Vec::new()
        }
    } else {
        payload.history
    };

    let retrieved_chunks = match state.db.as_ref() {
        Some(pool) => rag::retrieve_relevant_chunks(pool, &user_message).await,
        None => Vec::new(),
    };
    let rag_context = rag::format_rag_context(&retrieved_chunks);
    let sources = rag::chunks_to_sources(&retrieved_chunks);
    let rag_top_score = retrieved_chunks.first().map(|c| c.score);

    let started = Instant::now();
    let (model, groq_res) = state
        .groq
        .open_chat_stream(&user_message, &effective_history, rag_context.as_deref())
        .await?;

    let initial_links = determine_action_links(&user_message, "");
    let (tx, rx) = mpsc::channel::<Event>(32);
    let state_clone = state.clone();

    tokio::spawn(async move {
        let _ = tx
            .send(make_event(
                "meta",
                json!({
                    "conversationId": conversation_id,
                    "model": model,
                    "actionLinks": initial_links,
                    "sources": sources,
                    "backend": "rust-ai-stream",
                }),
            ))
            .await;

        let mut byte_stream = groq_res.bytes_stream();
        let mut line_buf = String::new();
        let mut think_filter = ThinkFilter::default();
        let mut full_reply = String::new();
        let mut stream_failed = false;

        while let Some(chunk_res) = byte_stream.next().await {
            let bytes = match chunk_res {
                Ok(b) => b,
                Err(err) => {
                    warn!(%conversation_id, error = %err, "Groq SSE stream interrupted");
                    let _ = tx
                        .send(make_event(
                            "error",
                            json!({ "error": format!("Stream interrupted: {err}") }),
                        ))
                        .await;
                    stream_failed = true;
                    break;
                }
            };

            line_buf.push_str(&String::from_utf8_lossy(&bytes));

            while let Some(nl_pos) = line_buf.find('\n') {
                let raw_line = line_buf[..nl_pos].trim().to_string();
                line_buf.drain(..=nl_pos);

                let Some(data) = raw_line.strip_prefix("data:") else {
                    continue;
                };
                let data = data.trim();
                if data.is_empty() || data == "[DONE]" {
                    continue;
                }

                let Ok(parsed) = serde_json::from_str::<serde_json::Value>(data) else {
                    continue;
                };
                let Some(delta) = parsed
                    .pointer("/choices/0/delta/content")
                    .and_then(|v| v.as_str())
                else {
                    continue;
                };

                let visible = think_filter.push(delta);
                if !visible.is_empty() {
                    full_reply.push_str(&visible);
                    if tx
                        .send(make_event("delta", json!({ "text": visible })))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }
        }

        if stream_failed {
            return;
        }

        let tail = think_filter.finish();
        if !tail.is_empty() {
            full_reply.push_str(&tail);
            let _ = tx
                .send(make_event("delta", json!({ "text": tail })))
                .await;
        }

        let final_reply = full_reply.trim().to_string();
        if final_reply.is_empty() {
            let _ = tx
                .send(make_event(
                    "error",
                    json!({ "error": "Groq returned an empty streaming response." }),
                ))
                .await;
            return;
        }

        let latency_ms = started.elapsed().as_millis() as u64;
        let final_links = determine_action_links(&user_message, &final_reply);

        if let Some(redis) = state_clone.redis.as_ref() {
            redis
                .append_turn(conversation_id, &user_message, &final_reply)
                .await;
        }

        let message_id = persist_turn(
            &state_clone,
            conversation_id,
            &session_id,
            &user_message,
            &final_reply,
            &model,
            &final_links,
            &sources,
            None,
            None,
            Some(latency_ms.min(i32::MAX as u64) as i32),
        )
        .await;

        debug!(
            %conversation_id,
            session_id = %session_id,
            ?message_id,
            ?rag_top_score,
            sources_count = sources.len(),
            model = %model,
            latency_ms,
            "Completed /v1/chat/stream"
        );

        let _ = tx
            .send(make_event(
                "done",
                json!({
                    "reply": final_reply,
                    "model": model,
                    "actionLinks": final_links,
                    "sources": sources,
                    "conversationId": conversation_id,
                    "messageId": message_id,
                    "latencyMs": latency_ms,
                }),
            ))
            .await;
    });

    let event_stream = stream::unfold(rx, |mut receiver| async move {
        receiver.recv().await.map(|event| (Ok(event), receiver))
    });

    Ok(Sse::new(event_stream).keep_alive(KeepAlive::default()))
}

fn make_event(name: &str, payload: serde_json::Value) -> Event {
    Event::default()
        .event(name)
        .data(payload.to_string())
}

#[allow(clippy::too_many_arguments)]
async fn persist_turn(
    state: &AppState,
    conversation_id: Uuid,
    session_id: &str,
    user_message: &str,
    assistant_reply: &str,
    model: &str,
    action_links: &[crate::models::ActionLink],
    sources: &[crate::models::SourceRef],
    prompt_tokens: Option<i32>,
    completion_tokens: Option<i32>,
    latency_ms: Option<i32>,
) -> Option<i64> {
    let pool = state.db.as_ref()?;

    if let Err(err) = db::ensure_conversation(pool, conversation_id, session_id).await {
        warn!(%conversation_id, error = %err, "Failed to upsert ai.conversations");
        return None;
    }

    if let Err(err) = db::record_message(
        pool,
        NewMessage {
            conversation_id,
            role: "user",
            content: user_message,
            model: None,
            action_links: &[],
            sources: &[],
            prompt_tokens: None,
            completion_tokens: None,
            latency_ms: None,
        },
    )
    .await
    {
        warn!(%conversation_id, error = %err, "Failed to persist user message");
    }

    match db::record_message(
        pool,
        NewMessage {
            conversation_id,
            role: "assistant",
            content: assistant_reply,
            model: Some(model),
            action_links,
            sources,
            prompt_tokens,
            completion_tokens,
            latency_ms,
        },
    )
    .await
    {
        Ok(id) => Some(id),
        Err(err) => {
            warn!(%conversation_id, error = %err, "Failed to persist assistant message");
            None
        }
    }
}

pub(crate) fn verify_service_key(
    expected: Option<&str>,
    headers: &HeaderMap,
) -> Result<(), AppError> {
    let Some(expected_key) = expected else {
        return Ok(());
    };

    let provided = headers
        .get("x-ai-service-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or("");

    if constant_time_eq(expected_key.as_bytes(), provided.as_bytes()) {
        Ok(())
    } else {
        Err(AppError::Unauthorized(
            "Missing or invalid X-AI-Service-Key header".to_string(),
        ))
    }
}

fn extract_client_ip(headers: &HeaderMap) -> String {
    if let Some(forwarded) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
        if let Some(first) = forwarded
            .split(',')
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return first.to_string();
        }
    }
    if let Some(real_ip) = headers.get("x-real-ip").and_then(|v| v.to_str().ok()) {
        let trimmed = real_ip.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "local".to_string()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}
