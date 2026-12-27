-- Manual DBA script — run ONCE in Neon SQL Editor as neondb_owner after applying 0001_init_ai_schema.sql.
-- Creates a least-privilege role dedicated to the Rust AI backend:
--   - Full access to schema `ai` only
--   - Read-only SELECT on `public.blog_posts` (for Phase 4 RAG)
--   - ZERO access to `iam.*`, `public.otp_requests`, `public.crm_leads`, or `public.email_templates`

CREATE SCHEMA IF NOT EXISTS ai;

DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'ai_service') THEN
        CREATE ROLE ai_service LOGIN PASSWORD '<REPLACE_WITH_STRONG_PASSWORD>';
    END IF;
END;
$$;

GRANT USAGE ON SCHEMA ai TO ai_service;
GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA ai TO ai_service;
GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA ai TO ai_service;
GRANT EXECUTE ON FUNCTION ai.cleanup_old_conversations(INTERVAL) TO ai_service;

ALTER DEFAULT PRIVILEGES IN SCHEMA ai
    GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO ai_service;
ALTER DEFAULT PRIVILEGES IN SCHEMA ai
    GRANT USAGE, SELECT ON SEQUENCES TO ai_service;

-- Read-only access to published blog posts for Phase 4 RAG ingestion
GRANT USAGE ON SCHEMA public TO ai_service;
GRANT SELECT ON TABLE public.blog_posts TO ai_service;
