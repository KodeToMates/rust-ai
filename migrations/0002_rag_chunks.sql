-- Phase 4 RAG Schema (works immediately using built-in PostgreSQL Full-Text Search).
-- Optional pgvector upgrade is in migrations/0002b_enable_pgvector.sql.

CREATE TABLE IF NOT EXISTS ai.document_chunks (
    id BIGSERIAL PRIMARY KEY,
    document_id BIGINT NOT NULL REFERENCES ai.documents(id) ON DELETE CASCADE,
    chunk_index INTEGER NOT NULL,
    content TEXT NOT NULL,
    fts TSVECTOR GENERATED ALWAYS AS (to_tsvector('english', content)) STORED,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (document_id, chunk_index)
);

CREATE INDEX IF NOT EXISTS idx_ai_document_chunks_fts
    ON ai.document_chunks USING GIN (fts);

CREATE INDEX IF NOT EXISTS idx_ai_document_chunks_document_id
    ON ai.document_chunks (document_id);

-- Grant permissions if the restricted ai_service role exists
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'ai_service') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE ai.document_chunks TO ai_service;
        GRANT USAGE, SELECT ON SEQUENCE ai.document_chunks_id_seq TO ai_service;
    END IF;
END;
$$;
