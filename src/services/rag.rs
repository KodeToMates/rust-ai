use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use tracing::{debug, warn};

use crate::{
    error::AppError,
    models::{IngestDocumentInput, SourceRef},
};

const MAX_CHUNK_CHARS: usize = 650;
const CHUNK_OVERLAP_CHARS: usize = 80;
const DEFAULT_TOP_K: i64 = 3;

#[derive(Debug, Clone)]
pub struct RetrievedChunk {
    pub title: String,
    pub url: Option<String>,
    pub content: String,
    pub score: f64,
}

#[derive(Debug, Default)]
pub struct IngestStats {
    pub ingested: usize,
    pub skipped: usize,
    pub chunks_created: usize,
}

pub fn content_hash(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    hex::encode(hasher.finalize())
}

/// Splits long text into overlapping paragraph/sentence-friendly chunks.
pub fn chunk_text(text: &str, max_chars: usize, overlap: usize) -> Vec<String> {
    let normalized = text
        .replace("\r\n", "\n")
        .split('\n')
        .map(str::trim)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();

    if normalized.is_empty() {
        return Vec::new();
    }

    let chars: Vec<char> = normalized.chars().collect();
    if chars.len() <= max_chars {
        return vec![normalized];
    }

    let safe_overlap = overlap.min(max_chars / 2);
    let mut chunks = Vec::new();
    let mut start = 0usize;

    while start < chars.len() {
        let hard_end = (start + max_chars).min(chars.len());
        let mut end = hard_end;

        if hard_end < chars.len() {
            let search_from = start + (max_chars / 2);
            if let Some(pos) = (search_from..hard_end)
                .rev()
                .find(|&idx| chars[idx] == '\n' || chars[idx] == '.' || chars[idx] == ' ')
            {
                end = pos + 1;
            }
        }

        let chunk: String = chars[start..end].iter().collect();
        let trimmed = chunk.trim();
        if !trimmed.is_empty() {
            chunks.push(trimmed.to_string());
        }

        if end >= chars.len() {
            break;
        }
        start = end.saturating_sub(safe_overlap);
    }

    chunks
}

/// Extracts readable text from `public.blog_posts.sections_json`.
pub fn extract_blog_sections_text(sections_json: Option<&str>) -> String {
    let Some(raw) = sections_json.map(str::trim).filter(|s| !s.is_empty()) else {
        return String::new();
    };

    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
        return String::new();
    };

    let Some(items) = value.as_array() else {
        return String::new();
    };

    let mut parts = Vec::new();
    for item in items {
        if let Some(text) = item.get("text").and_then(|v| v.as_str()) {
            let t = text.trim();
            if !t.is_empty() {
                parts.push(t.to_string());
            }
        }
        if let Some(list) = item.get("items").and_then(|v| v.as_array()) {
            for entry in list {
                if let Some(s) = entry.as_str() {
                    let t = s.trim();
                    if !t.is_empty() {
                        parts.push(format!("- {t}"));
                    }
                } else if let Some(s) = entry.get("text").and_then(|v| v.as_str()) {
                    let t = s.trim();
                    if !t.is_empty() {
                        parts.push(format!("- {t}"));
                    }
                }
            }
        }
    }

    parts.join("\n")
}

pub fn built_in_documents() -> Vec<IngestDocumentInput> {
    vec![
        IngestDocumentInput {
            source_type: "service".to_string(),
            source_id: "website-development".to_string(),
            title: "Website Development".to_string(),
            url: Some("/what-we-do/website-dev".to_string()),
            content: "KodeToMates Website Development: bespoke, high-performance web applications built with Next.js 16 (App Router), React 19, TypeScript strict mode, Tailwind CSS v4, Framer Motion, and GSAP. Includes mobile-first responsive UI, headless CMS and REST/Edge API integrations, PostgreSQL, Stripe checkout, and 99+ PageSpeed targets with sub-second TTFB.".to_string(),
        },
        IngestDocumentInput {
            source_type: "service".to_string(),
            source_id: "website-redesign".to_string(),
            title: "Website Redesign & Modernization".to_string(),
            url: Some("/what-we-do/website-redesign".to_string()),
            content: "KodeToMates Website Redesign: editorial UI/UX overhauls transforming outdated or slow sites (WordPress, Shopify, or legacy stacks) into modern, high-converting platforms. Zero-downtime migration with 301 redirect maps, DNS cutover testing, and preserved Google SEO equity.".to_string(),
        },
        IngestDocumentInput {
            source_type: "service".to_string(),
            source_id: "seo-digital-growth".to_string(),
            title: "SEO & Digital Growth".to_string(),
            url: Some("/what-we-do/seo".to_string()),
            content: "KodeToMates SEO & Digital Growth: engineering-first technical audits, Core Web Vitals tuning (LCP, INP, CLS), XML sitemaps, crawlability, structured JSON-LD schema markup, high-intent keyword mapping, and topical authority clusters focused on sustainable organic leads.".to_string(),
        },
        IngestDocumentInput {
            source_type: "service".to_string(),
            source_id: "digital-invitations".to_string(),
            title: "Digital Invitations".to_string(),
            url: Some("/what-we-do/digital-invitation".to_string()),
            content: "KodeToMates Digital Invitations: interactive mobile-first invitations for weddings, corporate galas, product launches, and celebrations. Features real-time RSVP tracking, Google Maps directions, calendar sync, countdown timers, curated audio/visuals, instant WhatsApp sharing, and 2–3 day turnaround delivery.".to_string(),
        },
        IngestDocumentInput {
            source_type: "route".to_string(),
            source_id: "process-and-contact".to_string(),
            title: "Delivery Process & Contact".to_string(),
            url: Some("/contact".to_string()),
            content: "KodeToMates delivery process for full web builds takes roughly 6 weeks: Week 1 Discover & Audit, Week 2–3 Prototype & Design, Week 3–5 Engineer & Optimize, Week 6 Verify & SEO Cutover, plus ongoing monitoring. Projects are custom-scoped with transparent pricing and no lock-in contracts. Contact via the /contact page or email kodetomates@gmail.com (replies in 24–48 hours). Instagram: @kodetomates.".to_string(),
        },
    ]
}

pub async fn load_published_blog_documents(pool: &PgPool) -> Result<Vec<IngestDocumentInput>, AppError> {
    let rows = sqlx::query(
        r#"
        SELECT id::text AS id, slug, title, category, description, sections_json
        FROM public.blog_posts
        WHERE UPPER(status) = 'PUBLISHED'
        ORDER BY id DESC
        "#,
    )
    .fetch_all(pool)
    .await
    .map_err(|e| AppError::Internal(format!("Failed reading public.blog_posts: {e}")))?;

    let mut docs = Vec::with_capacity(rows.len());
    for row in rows {
        let id: String = row.try_get("id").unwrap_or_default();
        let slug: String = row.try_get("slug").unwrap_or_default();
        let title: String = row.try_get("title").unwrap_or_default();
        let category: Option<String> = row.try_get("category").ok();
        let description: Option<String> = row.try_get("description").ok();
        let sections_json: Option<String> = row.try_get("sections_json").ok();

        let body = extract_blog_sections_text(sections_json.as_deref());
        let mut combined = Vec::new();
        combined.push(title.clone());
        if let Some(cat) = category.as_deref().filter(|s| !s.trim().is_empty()) {
            combined.push(format!("Category: {cat}"));
        }
        if let Some(desc) = description.as_deref().filter(|s| !s.trim().is_empty()) {
            combined.push(desc.trim().to_string());
        }
        if !body.is_empty() {
            combined.push(body);
        }

        let content = combined.join("\n");
        if content.trim().is_empty() {
            continue;
        }

        docs.push(IngestDocumentInput {
            source_type: "blog_post".to_string(),
            source_id: if slug.is_empty() { id } else { slug.clone() },
            title,
            url: if slug.is_empty() {
                Some("/blog".to_string())
            } else {
                Some(format!("/blog/{slug}"))
            },
            content,
        });
    }

    Ok(docs)
}

pub async fn upsert_documents(
    pool: &PgPool,
    docs: &[IngestDocumentInput],
) -> Result<IngestStats, AppError> {
    let mut stats = IngestStats::default();

    for doc in docs {
        let clean_content = doc.content.trim();
        let clean_title = doc.title.trim();
        if clean_content.is_empty() || clean_title.is_empty() {
            continue;
        }

        let source_type = normalize_source_type(&doc.source_type);
        let hash = content_hash(&format!("{clean_title}\n{clean_content}"));

        let existing = sqlx::query(
            "SELECT id, content_hash FROM ai.documents WHERE source_type = $1 AND source_id = $2",
        )
        .bind(source_type)
        .bind(doc.source_id.trim())
        .fetch_optional(pool)
        .await
        .map_err(|e| AppError::Internal(format!("Failed querying ai.documents: {e}")))?;

        if let Some(row) = existing {
            let existing_hash: String = row.try_get("content_hash").unwrap_or_default();
            if existing_hash == hash {
                stats.skipped += 1;
                continue;
            }
        }

        let mut tx = pool
            .begin()
            .await
            .map_err(|e| AppError::Internal(format!("Ingest tx start failed: {e}")))?;

        let document_id: i64 = sqlx::query_scalar(
            r#"
            INSERT INTO ai.documents (source_type, source_id, title, url, content_hash, updated_at)
            VALUES ($1, $2, $3, $4, $5, NOW())
            ON CONFLICT (source_type, source_id) DO UPDATE
                SET title = EXCLUDED.title,
                    url = EXCLUDED.url,
                    content_hash = EXCLUDED.content_hash,
                    updated_at = NOW()
            RETURNING id
            "#,
        )
        .bind(source_type)
        .bind(doc.source_id.trim())
        .bind(clean_title)
        .bind(doc.url.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .bind(&hash)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| AppError::Internal(format!("Failed upserting ai.documents: {e}")))?;

        sqlx::query("DELETE FROM ai.document_chunks WHERE document_id = $1")
            .bind(document_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| {
                AppError::Internal(format!(
                    "Failed clearing old ai.document_chunks (did you run migrations/0002_rag_chunks.sql?): {e}"
                ))
            })?;

        let chunks = chunk_text(clean_content, MAX_CHUNK_CHARS, CHUNK_OVERLAP_CHARS);
        if !chunks.is_empty() {
            let indices: Vec<i32> = (0..chunks.len()).map(|idx| idx as i32).collect();
            sqlx::query(
                r#"
                INSERT INTO ai.document_chunks (document_id, chunk_index, content)
                SELECT $1, idx, content
                FROM UNNEST($2::int4[], $3::text[]) AS t(idx, content)
                "#,
            )
            .bind(document_id)
            .bind(&indices)
            .bind(&chunks)
            .execute(&mut *tx)
            .await
            .map_err(|e| AppError::Internal(format!("Failed inserting document chunks: {e}")))?;
        }

        tx.commit()
            .await
            .map_err(|e| AppError::Internal(format!("Ingest tx commit failed: {e}")))?;

        stats.ingested += 1;
        stats.chunks_created += chunks.len();
    }

    Ok(stats)
}

/// Removes `blog_post` rows from `ai.documents` (and cascading chunks) when they are
/// no longer present in `public.blog_posts` with `status = 'PUBLISHED'`.
pub async fn prune_removed_blog_documents(
    pool: &PgPool,
    active_source_ids: &[String],
) -> Result<usize, AppError> {
    let result = if active_source_ids.is_empty() {
        sqlx::query("DELETE FROM ai.documents WHERE source_type = 'blog_post'")
            .execute(pool)
            .await
    } else {
        sqlx::query(
            "DELETE FROM ai.documents WHERE source_type = 'blog_post' AND NOT (source_id = ANY($1::text[]))",
        )
        .bind(active_source_ids)
        .execute(pool)
        .await
    }
    .map_err(|e| AppError::Internal(format!("Failed pruning removed blog docs: {e}")))?;

    Ok(result.rows_affected() as usize)
}

/// Retrieves top-k matching chunks via Postgres Full-Text Search (`websearch_to_tsquery`).
/// Fails gracefully to empty results if `ai.document_chunks` has not been created yet.
pub async fn retrieve_relevant_chunks(pool: &PgPool, query: &str) -> Vec<RetrievedChunk> {
    let clean_query = query.trim();
    if clean_query.is_empty() {
        return Vec::new();
    }

    let rows = sqlx::query(
        r#"
        SELECT
            d.title,
            d.url,
            c.content,
            ts_rank_cd(c.fts, websearch_to_tsquery('english', $1))::float8 AS score
        FROM ai.document_chunks c
        JOIN ai.documents d ON d.id = c.document_id
        WHERE c.fts @@ websearch_to_tsquery('english', $1)
        ORDER BY score DESC
        LIMIT $2
        "#,
    )
    .bind(clean_query)
    .bind(DEFAULT_TOP_K)
    .fetch_all(pool)
    .await;

    let rows = match rows {
        Ok(r) => r,
        Err(err) => {
            if let sqlx::Error::Database(db_err) = &err {
                if db_err.code().as_deref() == Some("42P01") {
                    debug!("ai.document_chunks not created yet — skipping RAG retrieval");
                    return Vec::new();
                }
            }
            warn!(error = %err, "RAG retrieval failed — continuing without retrieved context");
            return Vec::new();
        }
    };

    rows.into_iter()
        .filter_map(|row| {
            let score: f64 = row.try_get("score").ok()?;
            if score <= 0.0 {
                return None;
            }
            Some(RetrievedChunk {
                title: row.try_get("title").ok()?,
                url: row.try_get("url").ok().flatten(),
                content: row.try_get("content").ok()?,
                score,
            })
        })
        .collect()
}

pub fn format_rag_context(chunks: &[RetrievedChunk]) -> Option<String> {
    if chunks.is_empty() {
        return None;
    }

    let mut lines = Vec::with_capacity(chunks.len() + 1);
    lines.push("Reference facts from KodeToMates knowledge base (prefer these exact facts over guessing; stay concise):".to_string());
    for (idx, chunk) in chunks.iter().enumerate() {
        lines.push(format!("[{}] {}: {}", idx + 1, chunk.title, chunk.content));
    }
    Some(lines.join("\n"))
}

pub fn chunks_to_sources(chunks: &[RetrievedChunk]) -> Vec<SourceRef> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for chunk in chunks {
        let url = chunk.url.clone().unwrap_or_default();
        let key = format!("{}|{}", chunk.title, url);
        if seen.insert(key) {
            out.push(SourceRef {
                title: chunk.title.clone(),
                url,
            });
        }
    }
    out
}

fn normalize_source_type(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "service" => "service",
        "faq" => "faq",
        "blog_post" | "blog" => "blog_post",
        _ => "route",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_long_text_with_overlap() {
        let input = "Sentence one here. Sentence two here. Sentence three here. Sentence four here.";
        let chunks = chunk_text(input, 40, 10);
        assert!(chunks.len() >= 2);
        assert!(chunks.iter().all(|c| !c.is_empty()));
    }

    #[test]
    fn extracts_text_from_blog_sections_json() {
        let sample = r#"[
            {"type":"heading","level":2,"text":"From Code to Kitchen"},
            {"type":"paragraph","text":"A story about building and cooking."},
            {"type":"list","items":["Prep","Cook"]}
        ]"#;
        let out = extract_blog_sections_text(Some(sample));
        assert!(out.contains("From Code to Kitchen"));
        assert!(out.contains("A story about building and cooking."));
        assert!(out.contains("- Prep"));
    }

    #[test]
    fn deduplicates_sources() {
        let chunks = vec![
            RetrievedChunk {
                title: "FAQ".to_string(),
                url: Some("/faq".to_string()),
                content: "A".to_string(),
                score: 0.9,
            },
            RetrievedChunk {
                title: "FAQ".to_string(),
                url: Some("/faq".to_string()),
                content: "B".to_string(),
                score: 0.8,
            },
        ];
        let sources = chunks_to_sources(&chunks);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].url, "/faq");
    }

    #[test]
    fn content_hash_is_deterministic() {
        assert_eq!(content_hash("hello"), content_hash("hello"));
        assert_ne!(content_hash("hello"), content_hash("world"));
    }
}
