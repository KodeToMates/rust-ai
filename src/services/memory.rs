use std::time::{SystemTime, UNIX_EPOCH};

use redis::{aio::ConnectionManager, AsyncCommands};
use serde::{Deserialize, Serialize};
use tracing::warn;
use uuid::Uuid;

use crate::{error::AppError, models::IncomingMessage};

const MAX_CACHED_MESSAGES: usize = 8;
const RATE_LIMIT_WINDOW_SECS: i64 = 70;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct CachedTurn {
    role: String,
    content: String,
}

#[derive(Clone)]
pub struct RedisStore {
    manager: ConnectionManager,
    session_ttl_secs: u64,
    rate_limit_max_per_minute: u64,
}

impl RedisStore {
    pub async fn connect(
        redis_url: &str,
        session_ttl_secs: u64,
        rate_limit_max_per_minute: u64,
    ) -> Result<Self, AppError> {
        let client = redis::Client::open(redis_url)
            .map_err(|e| AppError::Config(format!("Invalid REDIS_URL: {e}")))?;

        let manager = ConnectionManager::new(client)
            .await
            .map_err(|e| AppError::Internal(format!("Failed to connect to Redis: {e}")))?;

        Ok(Self {
            manager,
            session_ttl_secs,
            rate_limit_max_per_minute,
        })
    }

    pub async fn ping(&self) -> bool {
        let mut conn = self.manager.clone();
        redis::cmd("PING")
            .query_async::<String>(&mut conn)
            .await
            .is_ok()
    }

    /// Fixed-window per-client rate limiter backed by Upstash Redis.
    /// Fails open with a warning if Redis is transiently unreachable.
    pub async fn check_rate_limit(&self, client_key: &str) -> Result<(), AppError> {
        let minute_bucket = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() / 60)
            .unwrap_or(0);

        let sanitized_key = sanitize_key_segment(client_key);
        let key = format!("kizhi:rl:{sanitized_key}:{minute_bucket}");
        let mut conn = self.manager.clone();

        let count: u64 = match conn.incr(&key, 1u64).await {
            Ok(c) => c,
            Err(err) => {
                warn!(error = %err, "Redis rate-limit check failed — failing open");
                return Ok(());
            }
        };

        if count == 1 {
            let _: Result<bool, _> = conn.expire(&key, RATE_LIMIT_WINDOW_SECS).await;
        }

        if count > self.rate_limit_max_per_minute {
            return Err(AppError::RateLimited(format!(
                "Too many requests — limit is {} messages per minute. Please wait a moment.",
                self.rate_limit_max_per_minute
            )));
        }

        Ok(())
    }

    pub async fn load_history(&self, conversation_id: Uuid) -> Vec<IncomingMessage> {
        let key = conversation_key(conversation_id);
        let mut conn = self.manager.clone();

        let raw: Option<String> = match conn.get(&key).await {
            Ok(val) => val,
            Err(err) => {
                warn!(%conversation_id, error = %err, "Failed reading Redis session memory");
                return Vec::new();
            }
        };

        let Some(json) = raw else {
            return Vec::new();
        };

        let turns: Vec<CachedTurn> = match serde_json::from_str(&json) {
            Ok(t) => t,
            Err(err) => {
                warn!(%conversation_id, error = %err, "Corrupt Redis session JSON — ignoring");
                return Vec::new();
            }
        };

        turns
            .into_iter()
            .map(|t| IncomingMessage {
                id: None,
                sender: None,
                role: Some(t.role),
                text: None,
                content: Some(t.content),
            })
            .collect()
    }

    pub async fn append_turn(
        &self,
        conversation_id: Uuid,
        user_message: &str,
        assistant_reply: &str,
    ) {
        let key = conversation_key(conversation_id);
        let mut conn = self.manager.clone();

        let mut turns: Vec<CachedTurn> = match conn.get::<_, Option<String>>(&key).await {
            Ok(Some(json)) => serde_json::from_str(&json).unwrap_or_default(),
            _ => Vec::new(),
        };

        turns.push(CachedTurn {
            role: "user".to_string(),
            content: user_message.to_string(),
        });
        turns.push(CachedTurn {
            role: "assistant".to_string(),
            content: assistant_reply.to_string(),
        });

        trim_turns(&mut turns, MAX_CACHED_MESSAGES);

        let Ok(encoded) = serde_json::to_string(&turns) else {
            return;
        };

        let res: Result<(), _> = conn.set_ex(&key, encoded, self.session_ttl_secs).await;
        if let Err(err) = res {
            warn!(%conversation_id, error = %err, "Failed updating Redis session memory");
        }
    }
}

fn conversation_key(conversation_id: Uuid) -> String {
    format!("kizhi:conv:{conversation_id}")
}

fn sanitize_key_segment(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '-' | '_'))
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "local".to_string()
    } else {
        cleaned
    }
}

fn trim_turns(turns: &mut Vec<CachedTurn>, max: usize) {
    if turns.len() > max {
        let drop_count = turns.len() - max;
        turns.drain(0..drop_count);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_rate_limit_key_segment() {
        assert_eq!(sanitize_key_segment("203.0.113.10"), "203.0.113.10");
        assert_eq!(sanitize_key_segment("bad key\r\n!!"), "badkey");
        assert_eq!(sanitize_key_segment("   "), "local");
    }

    #[test]
    fn trims_cached_turns_to_sliding_window() {
        let mut turns: Vec<CachedTurn> = (0..10)
            .map(|i| CachedTurn {
                role: if i % 2 == 0 { "user" } else { "assistant" }.to_string(),
                content: format!("msg-{i}"),
            })
            .collect();
        trim_turns(&mut turns, 8);
        assert_eq!(turns.len(), 8);
        assert_eq!(turns[0].content, "msg-2");
        assert_eq!(turns[7].content, "msg-9");
    }
}
