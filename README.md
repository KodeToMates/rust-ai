# Kizhi Rust AI Backend (Phases 1–6 Complete)

High-performance Rust REST & SSE streaming API service (**Axum + Tokio + Reqwest + SQLx + Upstash Redis + Groq**) for KodeToMates' Kizhi AI copilot, sharing Neon `neondb` safely through an isolated `ai` schema.

## Endpoints
- `GET /health` — Service status, Groq config, preferred model, auth state, DB connectivity (`dbConfigured`, `dbConnected`), and Redis connectivity (`redisConfigured`, `redisConnected`).
- `POST /v1/chat` — Single-shot chat (`{ message, history?, conversation_id?, session_id? }`).
- `POST /v1/chat/stream` — Live Server-Sent Events streaming (`event: meta`, `event: delta`, `event: done`, `event: error`).
- `POST /v1/feedback` — Persists 👍/👎 ratings (`{ messageId, rating: 1 | -1, note? }`) into `ai.feedback`.
- `POST /internal/ingest` — SHA-256 deduplicated chunking & indexing for built-in docs, published rows from `public.blog_posts` (read-only, auto-pruning deleted/unpublished posts), and optional custom `documents[]`.
- When `AI_SERVICE_API_KEY` is set, `/v1/*` and `/internal/*` require header `X-AI-Service-Key: <value>`.

## Local Setup
1. Copy `.env.example` to `.env` and set `GROQ_API_KEY`, `DATABASE_URL`, and `REDIS_URL` (never commit `.env`).
2. Database migrations (Neon SQL Editor):
   - `migrations/0001_init_ai_schema.sql` — `ai` schema tables & retention function.
   - `migrations/0000_create_ai_role.sql` — least-privilege `ai_service` role (`ai.*` read/write + `SELECT` on `public.blog_posts`).
   - `migrations/0002_rag_chunks.sql` — `ai.document_chunks` with Postgres `tsvector` + `GIN` index.
   - *(Optional)* `migrations/0002b_enable_pgvector.sql` — enables `vector` (`pgvector` v0.8.7) for future hybrid semantic search.
3. Run & test:
   ```powershell
   cargo run
   cargo test
   ```

## Docker Build & Production Deployment
```powershell
docker build -t kizhi-rust-ai .
docker run --rm -p 8090:8090 --env-file .env kizhi-rust-ai
```
Required production environment variables (Railway / Render / Fly.io):
- `HOST=0.0.0.0`, `PORT=8090`
- `GROQ_API_KEY`, `GROQ_MODEL=qwen/qwen3.8-27b`
- `DATABASE_URL` *(use the restricted `ai_service` role URL)*, `RUN_MIGRATIONS=false`
- `REDIS_URL` *(active Upstash TLS URL `rediss://...`)*, `RATE_LIMIT_MAX_PER_MINUTE=20`
- `AI_SERVICE_API_KEY` *(strong random token — set the same value as `RUST_AI_API_KEY` in `kodetomates-website` and `KIZHI_AI_SERVICE_KEY` in Spring Boot)*
- `CORS_ALLOWED_ORIGINS=https://www.kodetomates.in`

Set `RUST_AI_URL` on `kodetomates-website` and `KIZHI_AI_URL` on Spring Boot (`BlogPostService` automatically triggers `POST /internal/ingest` when blogs are created, updated, or deleted).
