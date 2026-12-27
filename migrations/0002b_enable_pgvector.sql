-- Optional Phase 4b upgrade: enable pgvector (v0.8.7 already available on Neon neondb)
-- for semantic cosine similarity alongside full-text search (hybrid RAG).
-- Run this only after migrations/0002_rag_chunks.sql.

CREATE EXTENSION IF NOT EXISTS vector;

ALTER TABLE ai.document_chunks
    ADD COLUMN IF NOT EXISTS embedding VECTOR(384);

-- HNSW cosine index for fast semantic retrieval (384-dim suits bge-small-en-v1.5)
CREATE INDEX IF NOT EXISTS idx_ai_document_chunks_embedding_hnsw
    ON ai.document_chunks USING hnsw (embedding vector_cosine_ops);
