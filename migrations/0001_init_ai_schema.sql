-- Phase 2 Migration (NOT applied automatically in Phase 1).
-- Isolated `ai` schema inside Neon `neondb` so Spring Boot's `public` (Flyway) and `iam` schemas remain untouched.
-- Before running vector indexes, confirm `CREATE EXTENSION IF NOT EXISTS vector;` is enabled on `neondb`.

CREATE SCHEMA IF NOT EXISTS ai;

CREATE TABLE IF NOT EXISTS ai.conversations (
    id UUID PRIMARY KEY,
    session_id TEXT NOT NULL,
    tenant_id BIGINT,
    metadata JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_ai_conversations_session_created
    ON ai.conversations (session_id, created_at DESC);

CREATE TABLE IF NOT EXISTS ai.messages (
    id BIGSERIAL PRIMARY KEY,
    conversation_id UUID NOT NULL REFERENCES ai.conversations(id) ON DELETE CASCADE,
    role TEXT NOT NULL CHECK (role IN ('user', 'assistant', 'system')),
    content TEXT NOT NULL,
    model TEXT,
    action_links JSONB NOT NULL DEFAULT '[]'::jsonb,
    sources JSONB NOT NULL DEFAULT '[]'::jsonb,
    prompt_tokens INTEGER,
    completion_tokens INTEGER,
    latency_ms INTEGER,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_ai_messages_conversation_created
    ON ai.messages (conversation_id, created_at);

CREATE TABLE IF NOT EXISTS ai.documents (
    id BIGSERIAL PRIMARY KEY,
    source_type TEXT NOT NULL CHECK (source_type IN ('service', 'faq', 'blog_post', 'route')),
    source_id TEXT NOT NULL,
    title TEXT NOT NULL,
    url TEXT,
    content_hash TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (source_type, source_id)
);

CREATE TABLE IF NOT EXISTS ai.feedback (
    id BIGSERIAL PRIMARY KEY,
    message_id BIGINT NOT NULL REFERENCES ai.messages(id) ON DELETE CASCADE,
    rating SMALLINT NOT NULL CHECK (rating IN (-1, 1)),
    note TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- Reusable retention cleanup function (mirrors public.cleanup_expired_otp_requests)
CREATE OR REPLACE FUNCTION ai.cleanup_old_conversations(
    p_retention INTERVAL DEFAULT INTERVAL '90 days'
)
RETURNS INTEGER
LANGUAGE plpgsql
AS $$
DECLARE
    deleted_count INTEGER;
BEGIN
    DELETE FROM ai.conversations
    WHERE updated_at < NOW() - p_retention;

    GET DIAGNOSTICS deleted_count = ROW_COUNT;
    RETURN deleted_count;
END;
$$;
