//! Lexical and vector retrieval adapters.
//!
//! - `InMemoryLexicalSearch` / `InMemoryEmbeddingSearch`: seeded stores that
//!   emulate the incumbent repositories' SQL semantics (filters BEFORE
//!   ordering/limit, identical ORDER BY keys, bound limits) for the offline
//!   differential battery.
//! - `PostgresLexicalSearch` / `PostgresEmbeddingSearch`: parameterized,
//!   literal-SQL mirrors of the TypeScript repositories, including the
//!   tiered lexical scoring lateral and the pgvector cosine ranking.
//! - `MockEmbeddingProvider`: the deterministic offline embedding provider,
//!   a byte-faithful port of `mockEmbeddingProvider.ts` (identical integer
//!   FNV-1a hashing, identical feature order, identical float accumulation).

use std::collections::HashMap;

use sqlx::{Postgres, QueryBuilder, Row};

use ma_application::memory_read::MemoryRead;
use ma_application::port::{
    EmbeddingPort, EmbeddingProviderError, EmbeddingSearchFilter, EmbeddingSearchHit, LexicalHit,
    MemoryEmbeddingSearch, MemoryLexicalSearch, ProviderIdentity, QueryError,
};

pub const MOCK_EMBEDDING_MODEL: &str = "mock-deterministic-v1";
pub const MOCK_EMBEDDING_DIMENSIONS: usize = 768;

// --- shared in-memory helpers -------------------------------------------------

fn filter_matches(filter: &EmbeddingSearchFilter, memory: &MemoryRead) -> bool {
    if !filter.statuses.contains(&memory.status) {
        return false;
    }
    if let Some(project_id) = &filter.project_id {
        if memory.project_id.as_deref() != project_id.as_deref() {
            return false;
        }
    }
    if let Some(scope) = &filter.scope {
        if memory.scope != *scope {
            return false;
        }
    }
    if let Some(kind) = &filter.kind {
        if memory.kind != *kind {
            return false;
        }
    }
    if let Some(corpus) = &filter.corpus {
        if corpus != "all" && memory.corpus.as_deref().unwrap_or("canonical") != corpus.as_str() {
            return false;
        }
    }
    if let Some(tag) = &filter.tag {
        if !memory.tags.iter().any(|candidate| candidate == tag) {
            return false;
        }
    }
    true
}

/// Lexical score mirror of `searchLexical` (memoryRepository.ts): exact
/// normalized title 40; ILIKE 20 (patterns pre-escaped by the caller);
/// title token ×6; tag token ×4; summary token ×2; score>0 only.
fn lexical_score(memory: &MemoryRead, phrase: &str, tokens: &[String]) -> (f64, bool) {
    let normalized_title = memory.title.trim().to_lowercase();
    let mut score = 0.0f64;
    let mut exact_title = false;
    if normalized_title == phrase.to_lowercase() {
        score += 40.0;
        exact_title = true;
    } else if memory.title.to_lowercase().contains(&phrase.to_lowercase()) {
        score += 20.0;
    }
    for token in tokens {
        if memory.title.to_lowercase().contains(token.as_str()) {
            score += 6.0;
        }
        if memory.tags.iter().any(|tag| tag.contains(token.as_str())) {
            score += 4.0;
        }
        if memory.summary.to_lowercase().contains(token.as_str()) {
            score += 2.0;
        }
    }
    (score, exact_title)
}

fn recency(memory: &MemoryRead) -> &str {
    memory
        .knowledge_effective_at
        .as_deref()
        .unwrap_or(memory.created_at.as_str())
}

// --- in-memory lexical --------------------------------------------------------

pub struct InMemoryLexicalSearch {
    memories: Vec<MemoryRead>,
}

impl InMemoryLexicalSearch {
    pub fn new(memories: Vec<MemoryRead>) -> Self {
        Self { memories }
    }
}

impl MemoryLexicalSearch for InMemoryLexicalSearch {
    async fn search_lexical(
        &self,
        phrase: &str,
        tokens: &[String],
        filter: &EmbeddingSearchFilter,
        limit: usize,
    ) -> Result<Vec<LexicalHit>, QueryError> {
        let trimmed = phrase.trim();
        if trimmed.is_empty() || limit < 1 {
            return Ok(vec![]);
        }
        let mut hits: Vec<LexicalHit> = Vec::new();
        for memory in &self.memories {
            if !filter_matches(filter, memory) {
                continue;
            }
            let (score, exact_title) = lexical_score(memory, trimmed, tokens);
            if score > 0.0 {
                hits.push(LexicalHit {
                    memory_id: memory.id.clone(),
                    score,
                    exact_title,
                });
            }
        }
        let memory_index: HashMap<&str, &MemoryRead> = self
            .memories
            .iter()
            .map(|memory| (memory.id.as_str(), memory))
            .collect();
        hits.sort_by(|left, right| {
            right
                .score
                .partial_cmp(&left.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    let left_recency = memory_index
                        .get(left.memory_id.as_str())
                        .map(|memory| recency(memory));
                    let right_recency = memory_index
                        .get(right.memory_id.as_str())
                        .map(|memory| recency(memory));
                    right_recency
                        .cmp(&left_recency)
                        .then_with(|| left.memory_id.cmp(&right.memory_id))
                })
        });
        hits.truncate(limit);
        Ok(hits)
    }
}

// --- in-memory vector search --------------------------------------------------

pub struct InMemoryEmbeddingSearch {
    embeddings: Vec<SeededEmbedding>,
    memories: Vec<MemoryRead>,
}

pub struct SeededEmbedding {
    pub memory_id: String,
    pub provider: String,
    pub model: String,
    pub vector: Vec<f64>,
}

impl InMemoryEmbeddingSearch {
    pub fn new(memories: Vec<MemoryRead>, embeddings: Vec<SeededEmbedding>) -> Self {
        Self {
            embeddings,
            memories,
        }
    }
}

fn dot(left: &[f64], right: &[f64]) -> f64 {
    let mut sum = 0.0f64;
    for index in 0..left.len() {
        sum += left[index] * right[index];
    }
    sum
}

impl MemoryEmbeddingSearch for InMemoryEmbeddingSearch {
    async fn search_similar(
        &self,
        vector: &[f64],
        filter: &EmbeddingSearchFilter,
        limit: usize,
        identity: &ProviderIdentity,
    ) -> Result<Vec<EmbeddingSearchHit>, QueryError> {
        let memory_index: HashMap<&str, &MemoryRead> = self
            .memories
            .iter()
            .map(|memory| (memory.id.as_str(), memory))
            .collect();
        let mut hits: Vec<EmbeddingSearchHit> = Vec::new();
        for embedding in &self.embeddings {
            if embedding.provider != identity.provider || embedding.model != identity.model {
                continue;
            }
            if embedding.vector.len() != vector.len()
                || embedding
                    .vector
                    .iter()
                    .any(|component| !component.is_finite())
            {
                return Err(QueryError::Infra(
                    "stored embedding vector is malformed".to_owned(),
                ));
            }
            let Some(memory) = memory_index.get(embedding.memory_id.as_str()) else {
                continue;
            };
            if !filter_matches(filter, memory) {
                continue;
            }
            // Unit vectors on both sides: cosine distance = 1 − dot.
            let similarity = dot(vector, &embedding.vector);
            hits.push(EmbeddingSearchHit {
                memory_id: embedding.memory_id.clone(),
                similarity,
                provider: embedding.provider.clone(),
                model: embedding.model.clone(),
            });
        }
        hits.sort_by(|left, right| {
            right
                .similarity
                .partial_cmp(&left.similarity)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    let left_memory = memory_index
                        .get(left.memory_id.as_str())
                        .map(|memory| recency(memory).to_owned());
                    let right_memory = memory_index
                        .get(right.memory_id.as_str())
                        .map(|memory| recency(memory).to_owned());
                    right_memory
                        .cmp(&left_memory)
                        .then_with(|| left.memory_id.cmp(&right.memory_id))
                })
        });
        hits.truncate(limit);
        Ok(hits)
    }

    async fn get_stats(&self, identity: &ProviderIdentity) -> Result<u64, QueryError> {
        Ok(self
            .embeddings
            .iter()
            .filter(|embedding| {
                embedding.provider == identity.provider && embedding.model == identity.model
            })
            .count() as u64)
    }
}

// --- mock embedding provider (port of mockEmbeddingProvider.ts) ---------------

/// Minimal closed-class stopword list; identical membership to the incumbent
/// (54 words).
const STOPWORDS: [&str; 54] = [
    "a", "an", "and", "are", "as", "at", "be", "been", "but", "by", "can", "did", "do", "does",
    "for", "from", "had", "has", "have", "how", "in", "into", "is", "it", "its", "of", "on", "or",
    "should", "so", "than", "that", "the", "their", "them", "then", "there", "these", "they",
    "this", "to", "was", "we", "were", "what", "when", "which", "who", "why", "will", "with",
    "would", "you", "your",
];
const WORD_WEIGHT: f64 = 1.0;
const GRAM_WEIGHT: f64 = 0.35;
const PROBES_PER_FEATURE: usize = 3;

/// Deterministic lexical hashing-trick embedding; identical integer math and
/// accumulation order to the incumbent, so identical texts produce identical
/// unit vectors.
pub struct MockEmbeddingProvider;

impl MockEmbeddingProvider {
    pub fn new() -> Self {
        Self
    }

    fn embed_one(&self, input: &str) -> Vec<f64> {
        let mut vector = vec![0.0f64; MOCK_EMBEDDING_DIMENSIONS];
        for (feature, weight) in features_of(input) {
            for probe in 0..PROBES_PER_FEATURE {
                let position_hash = fnv1a32(&format!("{feature}\u{001f}{probe}"));
                let sign_hash = fnv1a32(&format!("\u{001f}sign\u{001f}{feature}\u{001f}{probe}"));
                let position = (position_hash % MOCK_EMBEDDING_DIMENSIONS as u32) as usize;
                let sign = if (sign_hash >> 31) & 1 == 1 {
                    1.0
                } else {
                    -1.0
                };
                vector[position] += sign * weight;
            }
        }
        let mut norm = 0.0f64;
        for component in &vector {
            norm += component * component;
        }
        norm = norm.sqrt();
        if norm == 0.0 {
            return vector;
        }
        vector.iter().map(|component| component / norm).collect()
    }
}

impl Default for MockEmbeddingProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl EmbeddingPort for MockEmbeddingProvider {
    fn identity(&self) -> ProviderIdentity {
        ProviderIdentity {
            provider: "mock".to_owned(),
            model: MOCK_EMBEDDING_MODEL.to_owned(),
        }
    }

    async fn embed(&self, inputs: &[String]) -> Result<Vec<Vec<f64>>, EmbeddingProviderError> {
        Ok(inputs.iter().map(|input| self.embed_one(input)).collect())
    }
}

/// Feature extraction mirror: lowercased alphanumeric words minus stopwords
/// at full weight, plus character 4-grams (`\u{0002}`-prefixed) at 0.35.
fn features_of(input: &str) -> Vec<(String, f64)> {
    let mut features = Vec::new();
    let mut current = String::new();
    let mut words: Vec<String> = Vec::new();
    let push_word = |current: &mut String, words: &mut Vec<String>| {
        if !current.is_empty() {
            words.push(current.clone());
            current.clear();
        }
    };
    for character in input.to_lowercase().chars() {
        if character.is_ascii_alphanumeric() {
            current.push(character);
        } else {
            push_word(&mut current, &mut words);
        }
    }
    push_word(&mut current, &mut words);
    for word in words {
        if !STOPWORDS.contains(&word.as_str()) {
            features.push((word.clone(), WORD_WEIGHT));
        }
        let bytes: Vec<char> = word.chars().collect();
        if bytes.len() > 4 {
            let mut index = 0;
            while index + 4 <= bytes.len() {
                let gram: String = bytes[index..index + 4].iter().collect();
                features.push((format!("\u{0002}{gram}"), GRAM_WEIGHT));
                index += 1;
            }
        }
    }
    features
}

/// FNV-1a 32-bit over UTF-16 code units; identical integer math to the
/// incumbent (`charCodeAt` = code units).
pub fn fnv1a32(value: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for unit in value.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

// --- postgres adapters --------------------------------------------------------

pub struct PostgresLexicalSearch {
    pool: sqlx::PgPool,
}

impl PostgresLexicalSearch {
    pub fn new(pool: sqlx::PgPool) -> Self {
        Self { pool }
    }
}

/// Escapes LIKE/ILIKE metacharacters so user input is matched literally
/// (identical to the incumbent's `escapeLike`).
pub fn escape_like(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        if matches!(character, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

impl MemoryLexicalSearch for PostgresLexicalSearch {
    async fn search_lexical(
        &self,
        phrase: &str,
        tokens: &[String],
        filter: &EmbeddingSearchFilter,
        limit: usize,
    ) -> Result<Vec<LexicalHit>, QueryError> {
        let trimmed = phrase.trim();
        if trimmed.is_empty() || limit < 1 {
            return Ok(vec![]);
        }
        let like_pattern = format!("%{}%", escape_like(trimmed));
        let mut query = QueryBuilder::<Postgres>::new(
            "SELECT cand.* FROM ( \
             SELECT m.id::text AS memory_id, m.created_at, m.knowledge_effective_at, \
                    (CASE WHEN lower(btrim(m.title)) = ",
        );
        query
            .push_bind(trimmed.to_lowercase())
            .push(" THEN 40 WHEN m.title ILIKE ")
            .push_bind(like_pattern)
            .push(r" ESCAPE '\' THEN 20 ELSE 0 END)");
        query.push(" + 6 * (SELECT count(*) FROM unnest(");
        query
            .push_bind(tokens.to_vec())
            .push("::text[]) AS tk(token) WHERE strpos(lower(m.title), tk.token) > 0)");
        query.push(" + 4 * (SELECT count(*) FROM unnest(");
        query.push_bind(tokens.to_vec()).push(
            "::text[]) AS tk(token) WHERE EXISTS (SELECT 1 FROM memory_tags mt \
                   JOIN tags t ON t.id = mt.tag_id WHERE mt.memory_id = m.id \
                   AND strpos(t.name, tk.token) > 0))",
        );
        query.push(" + 2 * (SELECT count(*) FROM unnest(");
        query
            .push_bind(tokens.to_vec())
            .push(
                "::text[]) AS tk(token) WHERE strpos(lower(m.summary), tk.token) > 0) AS score, \
                   (lower(btrim(m.title)) = ",
            )
            .push_bind(trimmed.to_lowercase())
            .push(" ) AS exact_title FROM memories m WHERE ");

        if filter.statuses.is_empty() {
            query.push("m.status = ").push_bind("active");
        } else {
            query
                .push("m.status = ANY(")
                .push_bind(filter.statuses.clone())
                .push("::text[])");
        }
        if let Some(project_id) = &filter.project_id {
            query.push(" AND ");
            match project_id {
                None => {
                    query.push("m.project_id IS NULL");
                }
                Some(project_id) => {
                    query
                        .push("m.project_id = ")
                        .push_bind(project_id.as_str())
                        .push("::uuid");
                }
            };
        }
        if let Some(scope) = &filter.scope {
            query.push(" AND ");
            query.push("m.scope = ").push_bind(scope);
        }
        if let Some(kind) = &filter.kind {
            query.push(" AND ");
            query.push("m.type = ").push_bind(kind);
        }
        if let Some(corpus) = filter
            .corpus
            .as_ref()
            .filter(|corpus| corpus.as_str() != "all")
        {
            // Absent corpus means canonical (incumbent `?? 'canonical'` contract).
            query.push(" AND ");
            query.push("COALESCE(m.corpus, 'canonical') = ").push_bind(corpus);
        }
        if let Some(tag) = &filter.tag {
            query.push(" AND ");
            query
                .push(
                    "EXISTS (SELECT 1 FROM memory_tags mt JOIN tags t ON t.id = mt.tag_id \
                       WHERE mt.memory_id = m.id AND t.name = ",
                )
                .push_bind(tag)
                .push(")");
        }
        query
            .push(
                " ) cand WHERE cand.score > 0 ORDER BY cand.score DESC, \
                   COALESCE(cand.knowledge_effective_at, cand.created_at) DESC, \
                   cand.memory_id ASC LIMIT ",
            )
            .push_bind(limit as i64);
        let rows = query
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(|error| QueryError::Infra(error.to_string()))?;
        let mut hits = Vec::with_capacity(rows.len());
        for row in &rows {
            let memory_id: String = row
                .try_get("memory_id")
                .map_err(|error| QueryError::Infra(error.to_string()))?;
            let score: i64 = row
                .try_get("score")
                .map_err(|error| QueryError::Infra(error.to_string()))?;
            let exact_title: bool = row
                .try_get("exact_title")
                .map_err(|error| QueryError::Infra(error.to_string()))?;
            hits.push(LexicalHit {
                memory_id,
                score: score as f64,
                exact_title,
            });
        }
        Ok(hits)
    }
}

pub struct PostgresEmbeddingSearch {
    pool: sqlx::PgPool,
}

impl PostgresEmbeddingSearch {
    pub fn new(pool: sqlx::PgPool) -> Self {
        Self { pool }
    }
}

/// pgvector text literal: '[0.1,0.2,...]' — arrays are never sent via pg
/// array encoding (incumbent parity).
pub fn to_vector_literal(vector: &[f64]) -> String {
    let joined: Vec<String> = vector
        .iter()
        .map(|component| format!("{component}"))
        .collect();
    format!("[{}]", joined.join(","))
}

impl MemoryEmbeddingSearch for PostgresEmbeddingSearch {
    async fn search_similar(
        &self,
        vector: &[f64],
        filter: &EmbeddingSearchFilter,
        limit: usize,
        identity: &ProviderIdentity,
    ) -> Result<Vec<EmbeddingSearchHit>, QueryError> {
        let mut query = QueryBuilder::<Postgres>::new(
            "SELECT e.memory_id::text AS memory_id, \
                    1 - (e.embedding <=> ",
        );
        query
            .push_bind(to_vector_literal(vector))
            .push(
                "::vector) AS similarity, e.provider, e.model \
                  FROM memory_embeddings e JOIN memories m ON m.id = e.memory_id \
                  WHERE e.provider = ",
            )
            .push_bind(identity.provider.as_str())
            .push(" AND e.model = ")
            .push_bind(identity.model.as_str());
        if filter.statuses.is_empty() {
            query.push(" AND m.status = ").push_bind("active");
        } else {
            query
                .push(" AND m.status = ANY(")
                .push_bind(filter.statuses.clone())
                .push("::text[])");
        }
        if let Some(project_id) = &filter.project_id {
            match project_id {
                None => {
                    query.push(" AND m.project_id IS NULL");
                }
                Some(project_id) => {
                    query
                        .push(" AND m.project_id = ")
                        .push_bind(project_id.as_str())
                        .push("::uuid");
                }
            }
        }
        if let Some(scope) = &filter.scope {
            query.push(" AND m.scope = ").push_bind(scope.as_str());
        }
        if let Some(kind) = &filter.kind {
            query.push(" AND m.type = ").push_bind(kind.as_str());
        }
        if let Some(corpus) = filter
            .corpus
            .as_ref()
            .filter(|corpus| corpus.as_str() != "all")
        {
            // Absent corpus means canonical (incumbent `?? 'canonical'` contract).
            query.push(" AND COALESCE(m.corpus, 'canonical') = ").push_bind(corpus.as_str());
        }
        if let Some(tag) = &filter.tag {
            query
                .push(
                    " AND EXISTS (SELECT 1 FROM memory_tags mt \
                      JOIN tags t ON t.id = mt.tag_id \
                      WHERE mt.memory_id = m.id AND t.name = ",
                )
                .push_bind(tag.as_str())
                .push(")");
        }
        query
            .push(
                " ORDER BY similarity DESC, \
                   COALESCE(m.knowledge_effective_at, m.created_at) DESC, m.id ASC LIMIT ",
            )
            .push_bind(limit as i64);
        let rows = query
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(|error| QueryError::Infra(error.to_string()))?;
        let mut hits = Vec::with_capacity(rows.len());
        for row in &rows {
            let memory_id: String = row
                .try_get("memory_id")
                .map_err(|error| QueryError::Infra(error.to_string()))?;
            let similarity: f64 = row
                .try_get("similarity")
                .map_err(|error| QueryError::Infra(error.to_string()))?;
            let provider: String = row
                .try_get("provider")
                .map_err(|error| QueryError::Infra(error.to_string()))?;
            let model: String = row
                .try_get("model")
                .map_err(|error| QueryError::Infra(error.to_string()))?;
            hits.push(EmbeddingSearchHit {
                memory_id,
                similarity,
                provider,
                model,
            });
        }
        Ok(hits)
    }

    async fn get_stats(&self, identity: &ProviderIdentity) -> Result<u64, QueryError> {
        let row: (String,) = sqlx::query_as(
            "SELECT count(*)::text FROM memory_embeddings WHERE provider = $1::text AND model = $2::text",
        )
        .bind(&identity.provider)
        .bind(&identity.model)
        .fetch_one(&self.pool)
        .await
        .map_err(|error| QueryError::Infra(error.to_string()))?;
        row.0
            .parse::<u64>()
            .map_err(|_| QueryError::Infra("count is not numeric".to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_memory() -> MemoryRead {
        MemoryRead {
            id: "0190c0e0-0000-7000-8000-000000000001".to_owned(),
            kind: "lesson".to_owned(),
            scope: "global".to_owned(),
            project_id: None,
            feature_ids: vec![],
            title: "A retrieval fixture".to_owned(),
            content: "Fixture content".to_owned(),
            summary: "Fixture summary".to_owned(),
            tags: vec![],
            importance: "medium".to_owned(),
            confidence: serde_json::Number::from(1),
            status: "active".to_owned(),
            origin: "human".to_owned(),
            corpus: None,
            sources: vec![],
            created_at: "2026-10-01T00:00:00.000Z".to_owned(),
            updated_at: "2026-10-01T00:00:00.000Z".to_owned(),
            knowledge_effective_at: None,
        }
    }

    #[tokio::test]
    async fn in_memory_vector_adapter_rejects_malformed_stored_dimensions() {
        let memory = fixture_memory();
        let adapter = InMemoryEmbeddingSearch::new(
            vec![memory.clone()],
            vec![SeededEmbedding {
                memory_id: memory.id,
                provider: "mock".to_owned(),
                model: MOCK_EMBEDDING_MODEL.to_owned(),
                vector: vec![1.0],
            }],
        );
        let filter = EmbeddingSearchFilter {
            statuses: vec!["active".to_owned()],
            project_id: None,
            scope: None,
            kind: None,
            tag: None,
            corpus: Some("canonical".to_owned()),
        };
        let error = adapter
            .search_similar(
                &[1.0, 0.0],
                &filter,
                5,
                &ProviderIdentity {
                    provider: "mock".to_owned(),
                    model: MOCK_EMBEDDING_MODEL.to_owned(),
                },
            )
            .await
            .expect_err("stored vector dimension mismatch must be explicit");
        assert_eq!(
            error,
            QueryError::Infra("stored embedding vector is malformed".to_owned())
        );
    }
}
