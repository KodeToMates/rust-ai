use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};

use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tracing::{debug, warn};

use crate::{error::AppError, models::IncomingMessage};

const GROQ_BASE_URL: &str = "https://api.groq.com/openai/v1";
const PREFERRED_MODEL_ORDER: &[&str] = &[
    "qwen/qwen3.8-27b",
    "openai/gpt-oss-120b",
    "openai/gpt-oss-20b",
];
const MODEL_CACHE_TTL: Duration = Duration::from_secs(300);
pub const MAX_MESSAGE_CHARS: usize = 1500;
const MAX_HISTORY_MESSAGES: usize = 8;

const SYSTEM_PROMPT: &str = include_str!("../../prompts/kizhi_system.txt");

#[derive(Debug, Clone, Serialize)]
pub struct LlmMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone)]
pub struct LlmCompletion {
    pub reply: String,
    pub model: String,
    pub prompt_tokens: Option<u32>,
    pub completion_tokens: Option<u32>,
    pub latency_ms: u64,
}

#[derive(Default)]
struct ModelCache {
    working_model: Option<String>,
    active_models: Vec<String>,
    last_fetched: Option<Instant>,
}

#[derive(Clone)]
pub struct GroqClient {
    http: Client,
    api_key: Option<String>,
    configured_model: String,
    cache: Arc<RwLock<ModelCache>>,
}

#[derive(Debug, Deserialize)]
struct ModelsResponse {
    data: Vec<ModelInfo>,
}

#[derive(Debug, Deserialize)]
struct ModelInfo {
    id: String,
    active: Option<bool>,
}

#[derive(Debug, Serialize)]
struct ChatCompletionRequest<'a> {
    model: &'a str,
    messages: &'a [LlmMessage],
    temperature: f32,
    max_tokens: u32,
    top_p: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<ChatChoice>,
    usage: Option<Usage>,
}

#[derive(Debug, Deserialize)]
struct ChatChoice {
    message: ChatChoiceMessage,
}

#[derive(Debug, Deserialize)]
struct ChatChoiceMessage {
    content: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Usage {
    prompt_tokens: Option<u32>,
    completion_tokens: Option<u32>,
}

impl GroqClient {
    pub fn new(api_key: Option<String>, configured_model: String) -> Result<Self, AppError> {
        let http = Client::builder()
            .timeout(Duration::from_secs(25))
            .build()
            .map_err(|e| AppError::Internal(format!("Failed to build HTTP client: {e}")))?;

        Ok(Self {
            http,
            api_key,
            configured_model,
            cache: Arc::new(RwLock::new(ModelCache::default())),
        })
    }

    pub fn is_configured(&self) -> bool {
        self.api_key.is_some()
    }

    pub fn preferred_model(&self) -> &str {
        &self.configured_model
    }

    pub async fn chat(
        &self,
        user_message: &str,
        history: &[IncomingMessage],
        rag_context: Option<&str>,
    ) -> Result<LlmCompletion, AppError> {
        let api_key = self
            .api_key
            .as_deref()
            .ok_or_else(|| AppError::Config("GROQ_API_KEY is not configured".to_string()))?;

        let started = Instant::now();
        let combined_system = match rag_context.map(str::trim).filter(|s| !s.is_empty()) {
            Some(ctx) => format!("{}\n\n{ctx}", SYSTEM_PROMPT.trim()),
            None => SYSTEM_PROMPT.trim().to_string(),
        };
        let messages = build_messages(&combined_system, history, user_message);
        let live_models = self.get_live_active_models(api_key).await;
        let cached_working = self.cache.read().await.working_model.clone();
        let candidates = build_candidate_models(
            cached_working.as_deref(),
            &self.configured_model,
            live_models.as_deref(),
        );

        if candidates.is_empty() {
            return Err(AppError::Upstream(
                "No compatible active chat models found on Groq".to_string(),
            ));
        }

        let mut last_error: Option<String> = None;

        for model in candidates {
            let payload = ChatCompletionRequest {
                model: &model,
                messages: &messages,
                temperature: 0.5,
                max_tokens: 900,
                top_p: 0.9,
                stream: None,
            };

            let resp = self
                .http
                .post(format!("{GROQ_BASE_URL}/chat/completions"))
                .bearer_auth(api_key)
                .json(&payload)
                .send()
                .await;

            match resp {
                Ok(res) if res.status().is_success() => {
                    let parsed: ChatCompletionResponse = res.json().await.map_err(|e| {
                        AppError::Upstream(format!("Invalid JSON from Groq model {model}: {e}"))
                    })?;

                    let raw_content = parsed
                        .choices
                        .into_iter()
                        .next()
                        .and_then(|c| c.message.content)
                        .unwrap_or_default();

                    let cleaned = sanitize_reply(&raw_content);
                    if !cleaned.is_empty() {
                        let mut cache = self.cache.write().await;
                        cache.working_model = Some(model.clone());
                        debug!(model = %model, "Generated Kizhi reply via Groq");

                        return Ok(LlmCompletion {
                            reply: cleaned,
                            model,
                            prompt_tokens: parsed.usage.as_ref().and_then(|u| u.prompt_tokens),
                            completion_tokens: parsed
                                .usage
                                .as_ref()
                                .and_then(|u| u.completion_tokens),
                            latency_ms: started.elapsed().as_millis() as u64,
                        });
                    }

                    warn!(model = %model, "Groq returned empty content, trying next model");
                    self.invalidate_cached_model(&model).await;
                }
                Ok(res) => {
                    let status = res.status();
                    let body = res.text().await.unwrap_or_default();
                    warn!(model = %model, status = %status, body = %body, "Groq model failed");
                    self.invalidate_cached_model(&model).await;
                    last_error = Some(format!("HTTP {status}: {body}"));

                    if matches!(
                        status,
                        StatusCode::NOT_FOUND | StatusCode::BAD_REQUEST | StatusCode::SERVICE_UNAVAILABLE
                    ) {
                        continue;
                    }
                    // Stop on auth errors or rate limiting.
                    break;
                }
                Err(err) => {
                    warn!(model = %model, error = %err, "Network error calling Groq");
                    self.invalidate_cached_model(&model).await;
                    last_error = Some(err.to_string());
                }
            }
        }

        Err(AppError::Upstream(
            last_error.unwrap_or_else(|| "Failed to generate response from Groq".to_string()),
        ))
    }

    /// Opens a streaming SSE chat completion response from Groq.
    pub async fn open_chat_stream(
        &self,
        user_message: &str,
        history: &[IncomingMessage],
        rag_context: Option<&str>,
    ) -> Result<(String, reqwest::Response), AppError> {
        let api_key = self
            .api_key
            .as_deref()
            .ok_or_else(|| AppError::Config("GROQ_API_KEY is not configured".to_string()))?;

        let combined_system = match rag_context.map(str::trim).filter(|s| !s.is_empty()) {
            Some(ctx) => format!("{}\n\n{ctx}", SYSTEM_PROMPT.trim()),
            None => SYSTEM_PROMPT.trim().to_string(),
        };
        let messages = build_messages(&combined_system, history, user_message);
        let live_models = self.get_live_active_models(api_key).await;
        let cached_working = self.cache.read().await.working_model.clone();
        let candidates = build_candidate_models(
            cached_working.as_deref(),
            &self.configured_model,
            live_models.as_deref(),
        );

        if candidates.is_empty() {
            return Err(AppError::Upstream(
                "No compatible active chat models found on Groq".to_string(),
            ));
        }

        let mut last_error: Option<String> = None;

        for model in candidates {
            let payload = ChatCompletionRequest {
                model: &model,
                messages: &messages,
                temperature: 0.5,
                max_tokens: 900,
                top_p: 0.9,
                stream: Some(true),
            };

            let resp = self
                .http
                .post(format!("{GROQ_BASE_URL}/chat/completions"))
                .bearer_auth(api_key)
                .json(&payload)
                .send()
                .await;

            match resp {
                Ok(res) if res.status().is_success() => {
                    let mut cache = self.cache.write().await;
                    cache.working_model = Some(model.clone());
                    debug!(model = %model, "Opened streaming Kizhi reply via Groq");
                    return Ok((model, res));
                }
                Ok(res) => {
                    let status = res.status();
                    let body = res.text().await.unwrap_or_default();
                    warn!(model = %model, status = %status, body = %body, "Groq stream model failed");
                    self.invalidate_cached_model(&model).await;
                    last_error = Some(format!("HTTP {status}: {body}"));

                    if matches!(
                        status,
                        StatusCode::NOT_FOUND | StatusCode::BAD_REQUEST | StatusCode::SERVICE_UNAVAILABLE
                    ) {
                        continue;
                    }
                    break;
                }
                Err(err) => {
                    warn!(model = %model, error = %err, "Network error opening Groq stream");
                    self.invalidate_cached_model(&model).await;
                    last_error = Some(err.to_string());
                }
            }
        }

        Err(AppError::Upstream(
            last_error.unwrap_or_else(|| "Failed to open stream from Groq".to_string()),
        ))
    }

    async fn get_live_active_models(&self, api_key: &str) -> Option<Vec<String>> {
        {
            let cache = self.cache.read().await;
            if let Some(last) = cache.last_fetched {
                if !cache.active_models.is_empty() && last.elapsed() < MODEL_CACHE_TTL {
                    return Some(cache.active_models.clone());
                }
            }
        }

        let res = self
            .http
            .get(format!("{GROQ_BASE_URL}/models"))
            .bearer_auth(api_key)
            .send()
            .await
            .ok()?;

        if !res.status().is_success() {
            return None;
        }

        let data: ModelsResponse = res.json().await.ok()?;
        let models: Vec<String> = data
            .data
            .into_iter()
            .filter(|m| m.active.unwrap_or(true) && is_chat_model(&m.id))
            .map(|m| m.id)
            .collect();

        let mut cache = self.cache.write().await;
        cache.active_models = models.clone();
        cache.last_fetched = Some(Instant::now());
        Some(models)
    }

    async fn invalidate_cached_model(&self, model: &str) {
        let mut cache = self.cache.write().await;
        if cache.working_model.as_deref() == Some(model) {
            cache.working_model = None;
        }
    }
}

pub fn is_chat_model(id: &str) -> bool {
    let lower = id.to_lowercase();
    const EXCLUDED: &[&str] = &[
        "whisper",
        "guard",
        "safeguard",
        "orpheus",
        "allam",
        "mixtral",
        "tts",
        "embed",
        "rerank",
        "moderat",
    ];
    !EXCLUDED.iter().any(|pattern| lower.contains(pattern))
}

pub fn build_candidate_models(
    cached_working: Option<&str>,
    configured_model: &str,
    live_active_models: Option<&[String]>,
) -> Vec<String> {
    let live_set: Option<HashSet<&str>> =
        live_active_models.map(|list| list.iter().map(String::as_str).collect());

    let keep_if_live = |model: &str| -> bool {
        if model.is_empty() || !is_chat_model(model) {
            return false;
        }
        match &live_set {
            Some(set) => set.contains(model),
            None => true,
        }
    };

    let mut seen = HashSet::new();
    let mut out = Vec::new();

    let push_unique = |model: &str, seen: &mut HashSet<String>, out: &mut Vec<String>| {
        if seen.insert(model.to_string()) {
            out.push(model.to_string());
        }
    };

    if let Some(cached) = cached_working {
        if keep_if_live(cached) {
            push_unique(cached, &mut seen, &mut out);
        }
    }
    if keep_if_live(configured_model) {
        push_unique(configured_model, &mut seen, &mut out);
    }
    for model in PREFERRED_MODEL_ORDER {
        if keep_if_live(model) {
            push_unique(model, &mut seen, &mut out);
        }
    }
    if let Some(live) = live_active_models {
        for model in live {
            if is_chat_model(model) {
                push_unique(model, &mut seen, &mut out);
            }
        }
    }

    out
}

pub fn build_messages(
    system_prompt: &str,
    history: &[IncomingMessage],
    current_message: &str,
) -> Vec<LlmMessage> {
    let mut normalized: Vec<LlmMessage> = history
        .iter()
        .filter(|msg| {
            !msg.id
                .as_deref()
                .is_some_and(|id| id == "welcome-kizhi" || id.starts_with("welcome-"))
        })
        .filter_map(|msg| {
            let content = msg
                .text
                .as_deref()
                .or(msg.content.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())?;

            let role = if msg.sender.as_deref() == Some("kizhi")
                || msg.role.as_deref() == Some("assistant")
            {
                "assistant"
            } else {
                "user"
            };

            Some(LlmMessage {
                role: role.to_string(),
                content: truncate_chars(content, MAX_MESSAGE_CHARS),
            })
        })
        .collect();

    if let Some(first_user_idx) = normalized.iter().position(|m| m.role == "user") {
        normalized = normalized.split_off(first_user_idx);
    } else {
        normalized.clear();
    }

    if let Some(last) = normalized.last() {
        if last.role == "user" && last.content == current_message {
            normalized.pop();
        }
    }

    if normalized.len() > MAX_HISTORY_MESSAGES {
        let start = normalized.len() - MAX_HISTORY_MESSAGES;
        normalized = normalized.split_off(start);
    }

    let mut out = Vec::with_capacity(normalized.len() + 2);
    out.push(LlmMessage {
        role: "system".to_string(),
        content: system_prompt.to_string(),
    });
    out.extend(normalized);
    out.push(LlmMessage {
        role: "user".to_string(),
        content: current_message.to_string(),
    });
    out
}

pub fn sanitize_reply(raw: &str) -> String {
    let mut result = String::with_capacity(raw.len());
    let mut rest = raw;

    while let Some(start) = find_ascii_ignore_case(rest, "<think>") {
        result.push_str(&rest[..start]);
        let after_start = &rest[start + "<think>".len()..];
        if let Some(end) = find_ascii_ignore_case(after_start, "</think>") {
            rest = &after_start[end + "</think>".len()..];
        } else {
            // Unclosed thinking tag: discard trailing internal text.
            rest = "";
            break;
        }
    }

    result.push_str(rest);
    result.trim().to_string()
}

fn find_ascii_ignore_case(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || n.len() > h.len() {
        return None;
    }
    h.windows(n.len())
        .position(|w| w.eq_ignore_ascii_case(n))
}

/// Stateful filter that strips `<think>...</think>` blocks even when tags span SSE chunks.
#[derive(Default)]
pub struct ThinkFilter {
    buffer: String,
    inside_think: bool,
}

impl ThinkFilter {
    pub fn push(&mut self, chunk: &str) -> String {
        self.buffer.push_str(chunk);
        let mut out = String::new();

        loop {
            if self.inside_think {
                if let Some(end) = find_ascii_ignore_case(&self.buffer, "</think>") {
                    let next_start = end + "</think>".len();
                    self.buffer.drain(..next_start);
                    self.inside_think = false;
                } else {
                    keep_trailing_bytes(&mut self.buffer, "</think>".len().saturating_sub(1));
                    break;
                }
            } else if let Some(start) = find_ascii_ignore_case(&self.buffer, "<think>") {
                out.push_str(&self.buffer[..start]);
                let next_start = start + "<think>".len();
                self.buffer.drain(..next_start);
                self.inside_think = true;
            } else {
                let keep = partial_tag_suffix_len(&self.buffer, "<think>");
                let emit_len = self.buffer.len() - keep;
                if emit_len > 0 {
                    out.push_str(&self.buffer[..emit_len]);
                    self.buffer.drain(..emit_len);
                }
                break;
            }
        }

        out
    }

    pub fn finish(&mut self) -> String {
        if self.inside_think {
            self.buffer.clear();
            return String::new();
        }
        std::mem::take(&mut self.buffer)
    }
}

fn keep_trailing_bytes(buf: &mut String, max_bytes: usize) {
    if buf.len() <= max_bytes {
        return;
    }
    let mut start = buf.len() - max_bytes;
    while start < buf.len() && !buf.is_char_boundary(start) {
        start += 1;
    }
    buf.drain(..start);
}

fn partial_tag_suffix_len(haystack: &str, tag: &str) -> usize {
    let h = haystack.as_bytes();
    let t = tag.as_bytes();
    let max_check = (t.len().saturating_sub(1)).min(h.len());
    for len in (1..=max_check).rev() {
        if h[h.len() - len..].eq_ignore_ascii_case(&t[..len]) {
            return len;
        }
    }
    0
}

pub fn truncate_chars(input: &str, max_chars: usize) -> String {
    input.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_non_chat_models() {
        assert!(is_chat_model("qwen/qwen3.8-27b"));
        assert!(is_chat_model("openai/gpt-oss-120b"));
        assert!(!is_chat_model("canopylabs/orpheus-v1-english"));
        assert!(!is_chat_model("whisper-large-v3"));
        assert!(!is_chat_model("meta-llama/llama-prompt-guard-2-86m"));
        assert!(!is_chat_model("openai/gpt-oss-safeguard-20b"));
        assert!(!is_chat_model("allam-2-7b"));
    }

    #[test]
    fn skips_stale_configured_model_when_live_list_exists() {
        let live = vec![
            "openai/gpt-oss-20b".to_string(),
            "qwen/qwen3.8-27b".to_string(),
            "openai/gpt-oss-120b".to_string(),
        ];
        let order = build_candidate_models(None, "llama-3.1-8b-instant", Some(&live));
        assert_eq!(
            order,
            vec!["qwen/qwen3.8-27b", "openai/gpt-oss-120b", "openai/gpt-oss-20b"]
        );
    }

    #[test]
    fn strips_think_blocks() {
        assert_eq!(
            sanitize_reply("<think>internal reasoning</think>\nVanakkam!"),
            "Vanakkam!"
        );
        assert_eq!(sanitize_reply("Hello <THINK>drop me"), "Hello");
    }

    #[test]
    fn think_filter_handles_split_tags_across_chunks() {
        let mut filter = ThinkFilter::default();
        let mut out = String::new();
        out.push_str(&filter.push("Hi <thi"));
        out.push_str(&filter.push("nk>secret</th"));
        out.push_str(&filter.push("ink>there!"));
        out.push_str(&filter.finish());
        assert_eq!(out, "Hi there!");
    }

    #[test]
    fn drops_welcome_and_duplicate_trailing_user_message() {
        let history = vec![
            IncomingMessage {
                id: Some("welcome-kizhi".to_string()),
                sender: Some("kizhi".to_string()),
                role: None,
                text: Some("Vanakkam!".to_string()),
                content: None,
            },
            IncomingMessage {
                id: Some("u1".to_string()),
                sender: Some("user".to_string()),
                role: None,
                text: Some("Hi".to_string()),
                content: None,
            },
            IncomingMessage {
                id: Some("a1".to_string()),
                sender: Some("kizhi".to_string()),
                role: None,
                text: Some("Hello!".to_string()),
                content: None,
            },
            IncomingMessage {
                id: Some("u2".to_string()),
                sender: Some("user".to_string()),
                role: None,
                text: Some("Services?".to_string()),
                content: None,
            },
        ];
        let msgs = build_messages("SYS", &history, "Services?");
        assert_eq!(msgs.len(), 4); // system + u1 + a1 + current user
        assert_eq!(msgs[0].role, "system");
        assert_eq!(msgs[1].content, "Hi");
        assert_eq!(msgs[2].content, "Hello!");
        assert_eq!(msgs[3].content, "Services?");
    }
}
