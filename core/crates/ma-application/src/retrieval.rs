//! Read-only semantic and hybrid retrieval, mirroring the TypeScript
//! `MemoryRetrievalService` + `MemoryHybridSearchService`
//! (server/src/application/services/) down to validation messages, candidate
//! windows, the 0.7·lexNorm + 0.3·similarity formula, deterministic
//! ordering, duplicate-family collapse, and the meta shape. Reads only: no
//! embedding write, no memory write, no decision path exists here.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::memory::normalize_tag;
use crate::memory_read::MemoryRead;
use crate::port::{
    EmbeddingFailureKind, EmbeddingPort, EmbeddingProviderError, EmbeddingSearchFilter,
    MemoryEmbeddingSearch, MemoryLexicalSearch, MemoryQueryStore, ProviderIdentity, QueryError,
};

pub const DEFAULT_SEARCH_LIMIT: i64 = 5;
pub const MAX_SEARCH_LIMIT: i64 = 50;
pub const DEFAULT_MIN_SIMILARITY: f64 = 0.3;
pub const LEXICAL_CANDIDATE_LIMIT: usize = 24;
pub const MAX_QUERY_LENGTH: usize = 512;
pub const MAX_EMBEDDING_INPUT_LENGTH: usize = 8_000;
pub const CONTENT_EMBEDDING_MAX_CHARS: usize = 6_000;
pub const EMBEDDING_DIMENSION: usize = 768;

const EXACT_TITLE_SCORE: f64 = 40.0;
const LEXICAL_WEIGHT: f64 = 0.7;
const SEMANTIC_WEIGHT: f64 = 0.3;

const MEMORY_TYPE_LABELS: [(&str, &str); 9] = [
    ("decision", "Decision"),
    ("requirement", "Requirement"),
    ("constraint", "Constraint"),
    ("problem", "Problem"),
    ("root_cause", "Root Cause"),
    ("solution", "Solution"),
    ("lesson", "Lesson"),
    ("technical_knowledge", "Technical Knowledge"),
    ("unresolved_work", "Unresolved Work"),
];

/// Typed search request (POST /api/memories/search body after boundary
/// validation). `statuses` stays optional here; the service applies the
/// incumbent's `['active']` default.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchRequest {
    pub query: String,
    pub limit: Option<i64>,
    pub statuses: Option<Vec<String>>,
    pub project_id: Option<Option<String>>,
    pub scope: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub tag: Option<String>,
    pub corpus: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MemorySearchResult {
    pub memory: MemoryRead,
    pub similarity: serde_json::Number,
    pub embedding: ProviderIdentity,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MemorySearchOutcome {
    pub query: String,
    pub results: Vec<MemorySearchResult>,
    pub meta: RetrievalMeta,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RetrievalMeta {
    pub count: usize,
    pub embedded_memories: u64,
    pub provider: String,
    pub model: String,
    pub duration_ms: i64,
}

/// Hybrid result mirroring `HybridSearchResult`: `similarity` and
/// `embedding` are present ONLY when semantic evidence contributed (≥ floor).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HybridSearchResult {
    pub memory: MemoryRead,
    pub score: serde_json::Number,
    #[serde(rename = "matchType")]
    pub match_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub similarity: Option<serde_json::Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub embedding: Option<ProviderIdentity>,
    #[serde(rename = "duplicateResultsCollapsed")]
    pub duplicate_results_collapsed: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HybridSearchOutcome {
    pub query: String,
    pub results: Vec<HybridSearchResult>,
    pub meta: HybridSearchMeta,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HybridSearchMeta {
    pub count: usize,
    pub lexical_candidates: usize,
    pub semantic_candidates: usize,
    pub duplicates_collapsed: usize,
    pub min_similarity_floor: serde_json::Number,
    pub provider: String,
    pub model: String,
    pub duration_ms: i64,
}

/// Retrieval use-case errors; the transport maps them to the incumbent
/// envelopes (Validation→400, NotFound→404, Embedding→429/500/502/504,
/// Infra→500).
#[derive(Debug, Clone, PartialEq)]
pub enum RetrievalError {
    Validation(String),
    NotFound { resource: &'static str, id: String },
    Embedding(EmbeddingProviderError),
    Infra(String),
}

fn infra(error: QueryError) -> RetrievalError {
    match error {
        QueryError::Infra(message) => RetrievalError::Infra(message),
        // A read port never reports NotFound for these internal lookups.
        QueryError::NotFound { resource, id } => RetrievalError::NotFound { resource, id },
    }
}

impl From<EmbeddingProviderError> for RetrievalError {
    fn from(error: EmbeddingProviderError) -> Self {
        RetrievalError::Embedding(error)
    }
}

fn current_millis() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn number_from_f64(value: f64) -> Result<serde_json::Number, RetrievalError> {
    serde_json::Number::from_f64(value)
        .ok_or_else(|| RetrievalError::Infra("non-finite score".to_owned()))
}

// --- embedding-input builders (mirrors embeddingInput.ts) --------------------

/// JS-string collapse: runs of ECMAScript whitespace → single space, trimmed.
fn collapse_js(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut previous_was_space = false;
    let mut started = false;
    for character in value.chars() {
        if crate::memory::is_js_whitespace(character) {
            previous_was_space = true;
        } else {
            if previous_was_space && started {
                out.push(' ');
            }
            out.push(character);
            previous_was_space = false;
            started = true;
        }
    }
    out
}

/// JS `text.slice(0, limit)` on UTF-16 code units (length is UTF-16 length).
fn js_slice_utf16(text: &str, limit: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= limit {
        return text.to_owned();
    }
    String::from_utf16_lossy(&units[..limit])
}

fn js_truncate(text: &str, limit: usize) -> String {
    if text.chars().map(char::len_utf16).sum::<usize>() <= limit {
        text.to_owned()
    } else {
        format!("{}…", js_slice_utf16(text, limit))
    }
}

fn js_length(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// Mirrors `buildQueryEmbeddingText`: trim only; transport ceiling only.
pub fn build_query_embedding_text(query: &str) -> String {
    js_truncate(
        query.trim_matches(crate::memory::is_js_whitespace),
        MAX_EMBEDDING_INPUT_LENGTH,
    )
}

/// Mirrors `buildMemoryEmbeddingText`: "TYPE LABEL. Title. Summary Content
/// Tags: tag1, tag2" with empty fields skipped, tags normalized+sorted.
pub fn build_memory_embedding_text(memory: &MemoryRead) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some((_, label)) = MEMORY_TYPE_LABELS
        .iter()
        .find(|(kind, _)| *kind == memory.kind)
    {
        parts.push(format!("{label}."));
    }
    let title = collapse_js(&memory.title);
    if !title.is_empty() {
        parts.push(title);
    }
    let summary = collapse_js(&memory.summary);
    if !summary.is_empty() {
        parts.push(summary);
    }
    let content = collapse_js(&memory.content);
    if !content.is_empty() {
        parts.push(js_truncate(&content, CONTENT_EMBEDDING_MAX_CHARS));
    }
    let mut tags: Vec<String> = memory
        .tags
        .iter()
        .map(|raw| normalize_tag(raw))
        .filter(|tag| !tag.is_empty())
        .collect();
    tags.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    tags.dedup();
    if !tags.is_empty() {
        parts.push(format!("Tags: {}", tags.join(", ")));
    }
    js_truncate(&collapse_js(&parts.join(" ")), MAX_EMBEDDING_INPUT_LENGTH)
}

/// Mirrors `l2Normalize`: validates finiteness/dimension/zero-norm, then
/// scales to unit length without truncation or padding.
pub fn l2_normalize(
    vector: &[f64],
    dimensions: usize,
    provider: Option<&str>,
) -> Result<Vec<f64>, RetrievalError> {
    if vector.is_empty() {
        return Err(RetrievalError::Embedding(EmbeddingProviderError {
            kind: EmbeddingFailureKind::Malformed,
            message: "embedding vector is empty".to_owned(),
            provider: provider.map(str::to_owned),
        }));
    }
    if vector.len() != dimensions {
        return Err(RetrievalError::Embedding(EmbeddingProviderError {
            kind: EmbeddingFailureKind::DimensionMismatch,
            message: format!(
                "embedding dimension {} ≠ configured {dimensions}",
                vector.len()
            ),
            provider: provider.map(str::to_owned),
        }));
    }
    let mut norm = 0.0f64;
    for component in vector {
        if !component.is_finite() {
            return Err(RetrievalError::Embedding(EmbeddingProviderError {
                kind: EmbeddingFailureKind::Malformed,
                message: "embedding vector contains a non-finite or non-numeric component"
                    .to_owned(),
                provider: provider.map(str::to_owned),
            }));
        }
        norm += component * component;
    }
    norm = norm.sqrt();
    if norm == 0.0 {
        return Err(RetrievalError::Embedding(EmbeddingProviderError {
            kind: EmbeddingFailureKind::Malformed,
            message: "embedding vector has zero magnitude".to_owned(),
            provider: provider.map(str::to_owned),
        }));
    }
    Ok(vector.iter().map(|component| component / norm).collect())
}

/// Mirrors `hashEmbeddingInput` (staleness hash; sha256 over model + '\n' +
/// exact input).
pub fn hash_embedding_input(model: &str, text: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(model.as_bytes());
    hasher.update(b"\n");
    hasher.update(text.as_bytes());
    format!("{:x}", hasher.finalize())
}

// --- request validation (mirror, shared by both services) --------------------

fn validate_limit(raw: Option<i64>) -> Result<i64, RetrievalError> {
    match raw {
        None => Ok(DEFAULT_SEARCH_LIMIT),
        Some(limit) if (1..=MAX_SEARCH_LIMIT).contains(&limit) => Ok(limit),
        Some(_) => Err(RetrievalError::Validation(format!(
            "limit must be an integer between 1 and {MAX_SEARCH_LIMIT}"
        ))),
    }
}

fn validate_statuses(raw: Option<&Vec<String>>) -> Result<Vec<String>, RetrievalError> {
    let Some(statuses) = raw else {
        return Ok(vec!["active".to_owned()]);
    };
    if statuses.is_empty() {
        return Err(RetrievalError::Validation(
            "statuses must be a non-empty array when provided".to_owned(),
        ));
    }
    for status in statuses {
        if !is_memory_status(status) {
            return Err(RetrievalError::Validation(format!(
                "Unknown status \"{status}\""
            )));
        }
    }
    Ok(statuses.clone())
}

fn validate_corpus(raw: Option<&String>) -> Result<Option<String>, RetrievalError> {
    match raw {
        None => Ok(Some("canonical".to_owned())),
        Some(corpus) if matches!(corpus.as_str(), "canonical" | "fixture" | "all") => {
            Ok(Some(corpus.clone()))
        }
        Some(corpus) => Err(RetrievalError::Validation(format!(
            "Unknown corpus \"{corpus}\""
        ))),
    }
}

fn is_memory_status(raw: &str) -> bool {
    matches!(raw, "active" | "superseded" | "invalidated" | "archived")
}

fn is_memory_type(raw: &str) -> bool {
    MEMORY_TYPE_LABELS.iter().any(|(kind, _)| *kind == raw)
}

/// Frontend-parity tokenizer: lowercase alphanumerics, length > 1.
fn tokenize(query: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for character in query.to_lowercase().chars() {
        if character.is_ascii_alphanumeric() {
            current.push(character);
        } else if !current.is_empty() {
            if current.len() > 1 {
                tokens.push(current.clone());
            }
            current.clear();
        }
    }
    if current.len() > 1 {
        tokens.push(current);
    }
    tokens
}

fn recency(memory: &MemoryRead) -> &str {
    memory
        .knowledge_effective_at
        .as_deref()
        .unwrap_or(memory.created_at.as_str())
}

fn round6(value: f64) -> f64 {
    (value * 1_000_000.0).round() / 1_000_000.0
}

// --- semantic retrieval ------------------------------------------------------

/// Semantic retrieval use case (internal leg of hybrid search).
pub struct RetrievalService<S: MemoryQueryStore, E: MemoryEmbeddingSearch, P: EmbeddingPort> {
    store: S,
    embeddings: E,
    provider: P,
}

impl<S: MemoryQueryStore, E: MemoryEmbeddingSearch, P: EmbeddingPort> RetrievalService<S, E, P> {
    pub fn new(store: S, embeddings: E, provider: P) -> Self {
        Self {
            store,
            embeddings,
            provider,
        }
    }

    pub fn provider_identity(&self) -> ProviderIdentity {
        self.provider.identity()
    }

    /// Mirrors `MemoryRetrievalService.search`.
    pub async fn search(
        &self,
        request: &SearchRequest,
    ) -> Result<MemorySearchOutcome, RetrievalError> {
        let started_ms = current_millis();
        let identity = self.provider.identity();
        let provider = identity.provider.clone();
        let model = identity.model.clone();

        let query = build_query_embedding_text(request.query.as_str());
        if query.is_empty() {
            return Err(RetrievalError::Validation(
                "query must be a non-empty string".to_owned(),
            ));
        }
        if js_length(&query) > MAX_QUERY_LENGTH {
            return Err(RetrievalError::Validation(format!(
                "query exceeds {MAX_QUERY_LENGTH} characters"
            )));
        }
        let limit = validate_limit(request.limit)?;
        let statuses = validate_statuses(request.statuses.as_ref())?;
        if let Some(scope) = &request.scope {
            if !is_memory_scope(scope) {
                return Err(RetrievalError::Validation(format!(
                    "Unknown scope \"{scope}\""
                )));
            }
        }
        if let Some(kind) = &request.kind {
            if !is_memory_type(kind) {
                return Err(RetrievalError::Validation(format!(
                    "Unknown memory type \"{kind}\""
                )));
            }
        }
        let tag = request.tag.as_ref().map(|raw| normalize_tag(raw));
        let corpus = validate_corpus(request.corpus.as_ref())?;

        if let Some(Some(project_id)) = &request.project_id {
            let exists = self.store.project_exists(project_id).await.map_err(infra)?;
            if !exists {
                return Err(RetrievalError::NotFound {
                    resource: "Project",
                    id: project_id.clone(),
                });
            }
        }

        let embedding = self.provider.embed(std::slice::from_ref(&query)).await?;
        if embedding.len() != 1 {
            return Err(RetrievalError::Embedding(EmbeddingProviderError {
                kind: EmbeddingFailureKind::Malformed,
                message: format!(
                    "provider returned {} vectors for one query",
                    embedding.len()
                ),
                provider: Some(provider),
            }));
        }
        let vector = l2_normalize(&embedding[0], EMBEDDING_DIMENSION, Some(provider.as_str()))?;

        let filter = EmbeddingSearchFilter {
            statuses: statuses.clone(),
            project_id: request.project_id.clone(),
            scope: request.scope.clone(),
            kind: request.kind.clone(),
            tag,
            corpus,
        };
        let hits = self
            .embeddings
            .search_similar(&vector, &filter, limit_usize(limit), &identity)
            .await
            .map_err(infra)?;

        let mut results = Vec::new();
        for hit in hits {
            // Deleted between search and hydration: never fabricate.
            let Some(memory) = self.store.get_memory(&hit.memory_id).await.map_err(infra)? else {
                continue;
            };
            results.push(MemorySearchResult {
                memory,
                similarity: number_from_f64(hit.similarity)?,
                embedding: ProviderIdentity {
                    provider: hit.provider,
                    model: hit.model,
                },
            });
        }

        let embedded_memories = self.embeddings.get_stats(&identity).await.map_err(infra)?;
        let count = results.len();
        Ok(MemorySearchOutcome {
            query: request.query.clone(),
            results,
            meta: RetrievalMeta {
                count,
                embedded_memories,
                provider,
                model,
                duration_ms: current_millis() - started_ms,
            },
        })
    }
}

fn limit_usize(limit: i64) -> usize {
    usize::try_from(limit).unwrap_or(1)
}

fn is_memory_scope(raw: &str) -> bool {
    matches!(raw, "project" | "global")
}

/// Recheck eligibility on hydrated rows. Candidate search is filtered before
/// ranking, but the hydrated aggregate is the object that leaves this layer.
/// Treat absent filter-relevant metadata as a mismatch.
fn memory_matches_filter(memory: &MemoryRead, filter: &EmbeddingSearchFilter) -> bool {
    if !filter
        .statuses
        .iter()
        .any(|status| status == &memory.status)
    {
        return false;
    }
    if let Some(project_id) = &filter.project_id {
        let project_matches = match project_id {
            None => memory.project_id.is_none(),
            Some(project_id) => memory.project_id.as_deref() == Some(project_id.as_str()),
        };
        if !project_matches {
            return false;
        }
    }
    if filter
        .scope
        .as_deref()
        .is_some_and(|scope| memory.scope != scope)
    {
        return false;
    }
    if filter
        .kind
        .as_deref()
        .is_some_and(|kind| memory.kind != kind)
    {
        return false;
    }
    if let Some(corpus) = filter.corpus.as_deref().filter(|corpus| *corpus != "all") {
        // Absent corpus means canonical (incumbent `?? 'canonical'` contract).
        if memory.corpus.as_deref().unwrap_or("canonical") != corpus {
            return false;
        }
    }
    if let Some(tag) = &filter.tag {
        if !memory
            .tags
            .iter()
            .any(|memory_tag| normalize_tag(memory_tag) == *tag)
        {
            return false;
        }
    }
    true
}

fn filter_hydrated_memories(
    memories: impl IntoIterator<Item = MemoryRead>,
    filter: &EmbeddingSearchFilter,
) -> Vec<MemoryRead> {
    memories
        .into_iter()
        .filter(|memory| memory_matches_filter(memory, filter))
        .collect()
}

// --- hybrid retrieval --------------------------------------------------------

/// One merged candidate: lexical evidence, optional semantic evidence.
struct Candidate<'a> {
    memory: &'a MemoryRead,
    score: f64,
    lex_score: f64,
    exact_title: bool,
    sem_sim: Option<f64>,
    embedding: Option<ProviderIdentity>,
}

impl<'a> Candidate<'a> {
    fn semantic_evidence(&self, floor: f64) -> f64 {
        match self.sem_sim {
            Some(similarity) if similarity >= floor => similarity,
            _ => 0.0,
        }
    }
}

/// Hybrid retrieval use case (the POST /api/memories/search surface).
pub struct HybridSearchService<
    S: MemoryQueryStore,
    X: MemoryLexicalSearch,
    E: MemoryEmbeddingSearch,
    P: EmbeddingPort,
> {
    store: S,
    lexical: X,
    retrieval: RetrievalService<S, E, P>,
    min_similarity: f64,
}

impl<
        S: MemoryQueryStore + Clone,
        X: MemoryLexicalSearch,
        E: MemoryEmbeddingSearch,
        P: EmbeddingPort,
    > HybridSearchService<S, X, E, P>
{
    pub fn new(store: S, lexical: X, embeddings: E, provider: P, min_similarity: f64) -> Self {
        Self {
            retrieval: RetrievalService::new(store.clone(), embeddings, provider),
            store,
            lexical,
            min_similarity,
        }
    }

    /// Mirrors `MemoryHybridSearchService.search` including the incumbent's
    /// candidate windows (24 lexical, min(50, max(limit*2, 8)) semantic),
    /// merge, scoring, ordering, duplicate collapse, and slicing.
    pub async fn search(
        &self,
        request: &SearchRequest,
    ) -> Result<HybridSearchOutcome, RetrievalError> {
        let started_ms = current_millis();
        let identity = self.retrieval.provider_identity();
        let provider = identity.provider.clone();
        let model = identity.model.clone();

        // --- Validation before either leg (incumbent order + messages) --------
        let raw_query = request
            .query
            .trim_matches(crate::memory::is_js_whitespace)
            .to_owned();
        if raw_query.is_empty() {
            return Err(RetrievalError::Validation(
                "query must be a non-empty string".to_owned(),
            ));
        }
        if js_length(&raw_query) > MAX_QUERY_LENGTH {
            return Err(RetrievalError::Validation(format!(
                "query exceeds {MAX_QUERY_LENGTH} characters"
            )));
        }
        let limit = validate_limit(request.limit)?;
        let statuses = validate_statuses(request.statuses.as_ref())?;
        if let Some(scope) = &request.scope {
            if !is_memory_scope(scope) {
                return Err(RetrievalError::Validation(format!(
                    "Unknown scope \"{scope}\""
                )));
            }
        }
        if let Some(kind) = &request.kind {
            if !is_memory_type(kind) {
                return Err(RetrievalError::Validation(format!(
                    "Unknown memory type \"{kind}\""
                )));
            }
        }
        let tag = request.tag.as_ref().map(|raw| normalize_tag(raw));
        if let Some(corpus) = &request.corpus {
            if !matches!(corpus.as_str(), "canonical" | "fixture" | "all") {
                return Err(RetrievalError::Validation(format!(
                    "Unknown corpus \"{corpus}\""
                )));
            }
        }
        if let Some(Some(project_id)) = &request.project_id {
            let exists = self.store.project_exists(project_id).await.map_err(infra)?;
            if !exists {
                return Err(RetrievalError::NotFound {
                    resource: "Project",
                    id: project_id.clone(),
                });
            }
        }

        let corpus = request
            .corpus
            .clone()
            .or_else(|| Some("canonical".to_owned()));
        let filter = EmbeddingSearchFilter {
            statuses: statuses.clone(),
            project_id: request.project_id.clone(),
            scope: request.scope.clone(),
            kind: request.kind.clone(),
            tag,
            corpus,
        };

        // --- Candidate generation ---------------------------------------------
        let tokens = tokenize(&raw_query);
        let lexical_hits = self
            .lexical
            .search_lexical(&raw_query, &tokens, &filter, LEXICAL_CANDIDATE_LIMIT)
            .await
            .map_err(infra)?;

        let semantic_limit = MAX_SEARCH_LIMIT.min((limit * 2).max(8));
        let mut semantic_request = request.clone();
        semantic_request.limit = Some(semantic_limit);
        semantic_request.statuses = Some(statuses.clone());
        let semantic_outcome = self.retrieval.search(&semantic_request).await?;

        // --- Hydration: exactly once per unique candidate id ------------------
        let mut memories_by_id: Vec<(String, MemoryRead)> = Vec::new();
        for result in &semantic_outcome.results {
            if memory_matches_filter(&result.memory, &filter) {
                memories_by_id.push((result.memory.id.clone(), result.memory.clone()));
            }
        }
        let semantic_ids: HashSet<String> =
            memories_by_id.iter().map(|(id, _)| id.clone()).collect();
        let lexical_only_ids: Vec<String> = lexical_hits
            .iter()
            .map(|hit| hit.memory_id.clone())
            .filter(|id| !semantic_ids.contains(id))
            .collect();
        let hydrated = self
            .store
            .get_memories_by_ids(&lexical_only_ids)
            .await
            .map_err(infra)?;
        for memory in filter_hydrated_memories(hydrated, &filter) {
            memories_by_id.push((memory.id.clone(), memory));
        }
        let lookup: HashMap<String, &MemoryRead> = memories_by_id
            .iter()
            .map(|(id, m)| (id.clone(), m))
            .collect();

        // --- Merge & score ------------------------------------------------------
        let floor = self.min_similarity;
        let mut candidates: Vec<(String, Candidate)> = Vec::new();
        let mut index_by_id: HashMap<String, usize> = HashMap::new();
        for hit in &lexical_hits {
            let Some(memory) = lookup.get(&hit.memory_id) else {
                continue;
            };
            index_by_id.insert(hit.memory_id.clone(), candidates.len());
            candidates.push((
                hit.memory_id.clone(),
                Candidate {
                    memory,
                    score: 0.0,
                    lex_score: hit.score,
                    exact_title: hit.exact_title,
                    sem_sim: None,
                    embedding: None,
                },
            ));
        }
        for result in &semantic_outcome.results {
            let similarity = result.similarity.as_f64().unwrap_or(0.0);
            match index_by_id.get(&result.memory.id) {
                Some(&slot) => {
                    let candidate = &mut candidates[slot].1;
                    candidate.sem_sim = Some(similarity);
                    candidate.embedding = Some(result.embedding.clone());
                }
                None => {
                    if similarity >= floor {
                        let Some(&memory) = lookup.get(&result.memory.id) else {
                            return Err(RetrievalError::Infra(
                                "semantic result missing from hydration window".to_owned(),
                            ));
                        };
                        index_by_id.insert(result.memory.id.clone(), candidates.len());
                        candidates.push((
                            result.memory.id.clone(),
                            Candidate {
                                memory,
                                score: 0.0,
                                lex_score: 0.0,
                                exact_title: false,
                                sem_sim: Some(similarity),
                                embedding: Some(result.embedding.clone()),
                            },
                        ));
                    }
                }
            }
        }

        for (_, candidate) in candidates.iter_mut() {
            let lex_norm = (candidate.lex_score / EXACT_TITLE_SCORE).min(1.0);
            let semantic_evidence = candidate.semantic_evidence(floor);
            candidate.score = if candidate.lex_score > 0.0 {
                LEXICAL_WEIGHT * lex_norm + SEMANTIC_WEIGHT * semantic_evidence
            } else {
                semantic_evidence
            };
        }

        // --- Deterministic order, then duplicate-family collapse -----------------
        candidates.sort_by(|left, right| {
            let left = &left.1;
            let right = &right.1;
            right
                .score
                .partial_cmp(&left.score)
                .unwrap_or(Ordering::Equal)
                .then_with(|| recency(right.memory).cmp(recency(left.memory)))
                .then_with(|| left.memory.id.cmp(&right.memory.id))
        });

        let mut seen_composites: HashMap<String, usize> = HashMap::new();
        let mut collapsed: Vec<(&Candidate, usize)> = Vec::new();
        let mut duplicates_collapsed = 0usize;
        for (_, candidate) in &candidates {
            let composite = build_memory_embedding_text(candidate.memory);
            match seen_composites.get(&composite) {
                Some(&representative) => {
                    duplicates_collapsed += 1;
                    collapsed[representative].1 += 1;
                }
                None => {
                    seen_composites.insert(composite, collapsed.len());
                    collapsed.push((candidate, 0));
                }
            }
        }

        let results = collapsed
            .into_iter()
            .take(limit_usize(limit))
            .map(|(candidate, twins)| {
                let contributed_semantic = candidate
                    .sem_sim
                    .is_some_and(|similarity| similarity >= floor);
                let contributed_similarity = if contributed_semantic {
                    let Some(similarity) = candidate.sem_sim else {
                        return Err(RetrievalError::Infra(
                            "contributed similarity missing from candidate".to_owned(),
                        ));
                    };
                    Some(number_from_f64(round6(similarity))?)
                } else {
                    None
                };
                let contributed_identity = if contributed_semantic {
                    match &candidate.embedding {
                        Some(identity) => Some(identity.clone()),
                        None => {
                            return Err(RetrievalError::Infra(
                                "contributed semantic evidence carries no identity".to_owned(),
                            ))
                        }
                    }
                } else {
                    None
                };
                Ok(HybridSearchResult {
                    memory: candidate.memory.clone(),
                    score: number_from_f64(round6(candidate.score))?,
                    match_type: match_type_of(candidate, floor).to_owned(),
                    similarity: contributed_similarity,
                    embedding: contributed_identity,
                    duplicate_results_collapsed: twins,
                })
            })
            .collect::<Result<Vec<HybridSearchResult>, RetrievalError>>()?;

        let count = results.len();
        let min_similarity_floor = number_from_f64(self.min_similarity)?;
        Ok(HybridSearchOutcome {
            query: request.query.clone(),
            results,
            meta: HybridSearchMeta {
                count,
                lexical_candidates: lexical_hits.len(),
                semantic_candidates: semantic_outcome.results.len(),
                duplicates_collapsed,
                min_similarity_floor,
                provider,
                model,
                duration_ms: current_millis() - started_ms,
            },
        })
    }
}

fn match_type_of(candidate: &Candidate, floor: f64) -> &'static str {
    let has_semantic = candidate
        .sem_sim
        .is_some_and(|similarity| similarity >= floor);
    if candidate.exact_title {
        return "exact";
    }
    if candidate.lex_score > 0.0 && has_semantic {
        return "hybrid";
    }
    if candidate.lex_score > 0.0 {
        return "lexical";
    }
    "semantic"
}

/// Mirrors `hybridSearchConfigFromEnv`: invalid/absent → DEFAULT_MIN_SIMILARITY.
pub fn min_similarity_from_env(raw: Option<&str>) -> f64 {
    let parsed = match raw {
        None | Some("") => f64::NAN,
        Some(raw) => parse_js_number(raw).unwrap_or(f64::NAN),
    };
    if parsed.is_finite() && (0.0..=1.0).contains(&parsed) {
        parsed
    } else {
        DEFAULT_MIN_SIMILARITY
    }
}

/// Mirrors JavaScript `Number(string)` for configuration values used by the
/// incumbent: surrounding whitespace, decimal/exponent forms, and unsigned
/// 0x/0b/0o prefixes. Empty string is handled by the caller as NaN (the TS
/// config explicitly does that before calling Number).
fn parse_js_number(raw: &str) -> Option<f64> {
    let text = raw.trim();
    if text.is_empty() {
        return Some(0.0);
    }
    if text.starts_with("0x") || text.starts_with("0X") {
        return u64::from_str_radix(&text[2..], 16)
            .ok()
            .map(|value| value as f64);
    }
    if text.starts_with("0b") || text.starts_with("0B") {
        return u64::from_str_radix(&text[2..], 2)
            .ok()
            .map(|value| value as f64);
    }
    if text.starts_with("0o") || text.starts_with("0O") {
        return u64::from_str_radix(&text[2..], 8)
            .ok()
            .map(|value| value as f64);
    }
    text.parse::<f64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory_read(
        id: &str,
        project_id: Option<&str>,
        scope: &str,
        status: &str,
        corpus: Option<&str>,
    ) -> MemoryRead {
        memory_read_with_type_tags(
            id,
            project_id,
            scope,
            status,
            corpus,
            "lesson",
            &[" Rust   Search "],
        )
    }

    fn memory_read_with_type_tags(
        id: &str,
        project_id: Option<&str>,
        scope: &str,
        status: &str,
        corpus: Option<&str>,
        kind: &str,
        tags: &[&str],
    ) -> MemoryRead {
        let mut value = serde_json::json!({
            "id": id,
            "type": kind,
            "scope": scope,
            "projectId": project_id,
            "featureIds": [],
            "title": id,
            "content": "content",
            "summary": "summary",
            "tags": tags,
            "importance": "medium",
            "confidence": 0.9,
            "status": status,
            "origin": "human",
            "sources": [],
            "createdAt": "2026-10-01T00:00:00.000Z",
            "updatedAt": "2026-10-01T00:00:00.000Z"
        });
        if let Some(corpus) = corpus {
            value["corpus"] = serde_json::json!(corpus);
        }
        serde_json::from_value(value).expect("memory read fixture is valid")
    }

    fn project_filter() -> EmbeddingSearchFilter {
        EmbeddingSearchFilter {
            statuses: vec!["active".to_owned()],
            project_id: Some(Some("project-a".to_owned())),
            scope: Some("project".to_owned()),
            kind: Some("lesson".to_owned()),
            tag: Some(normalize_tag("RUST SEARCH")),
            corpus: Some("canonical".to_owned()),
        }
    }

    #[test]
    fn hydration_rechecks_project_scope_status_and_corpus_before_limit() {
        let filter = project_filter();
        let hydrated = vec![
            memory_read(
                "other-project",
                Some("project-b"),
                "project",
                "active",
                Some("canonical"),
            ),
            memory_read("global", None, "global", "active", Some("canonical")),
            memory_read(
                "archived",
                Some("project-a"),
                "project",
                "archived",
                Some("canonical"),
            ),
            memory_read(
                "fixture",
                Some("project-a"),
                "project",
                "active",
                Some("fixture"),
            ),
            memory_read_with_type_tags(
                "disallowed-type",
                Some("project-a"),
                "project",
                "active",
                Some("canonical"),
                "decision",
                &["Rust Search"],
            ),
            memory_read_with_type_tags(
                "disallowed-tag",
                Some("project-a"),
                "project",
                "active",
                Some("canonical"),
                "lesson",
                &["other-tag"],
            ),
            memory_read(
                "missing-project",
                None,
                "project",
                "active",
                Some("canonical"),
            ),
            // Absent corpus counts as canonical (incumbent `?? 'canonical'`).
            memory_read(
                "missing-corpus",
                Some("project-a"),
                "project",
                "active",
                None,
            ),
            memory_read(
                "eligible",
                Some("project-a"),
                "project",
                "active",
                Some("canonical"),
            ),
        ];

        let eligible = filter_hydrated_memories(hydrated, &filter);
        assert_eq!(
            eligible
                .iter()
                .map(|memory| memory.id.as_str())
                .collect::<Vec<_>>(),
            ["missing-corpus", "eligible"]
        );
        assert_eq!(eligible.into_iter().take(2).count(), 2);
    }

    #[test]
    fn absent_corpus_counts_as_canonical_but_fixture_stays_excluded() {
        let canonical_filter = EmbeddingSearchFilter {
            statuses: vec!["active".to_owned()],
            project_id: None,
            scope: None,
            kind: None,
            tag: None,
            corpus: Some("canonical".to_owned()),
        };
        let absent = memory_read("absent", None, "global", "active", None);
        let explicit = memory_read(
            "explicit",
            None,
            "global",
            "active",
            Some("canonical"),
        );
        let fixture = memory_read(
            "fixture",
            None,
            "global",
            "active",
            Some("fixture"),
        );
        assert!(memory_matches_filter(&absent, &canonical_filter));
        assert!(memory_matches_filter(&explicit, &canonical_filter));
        assert!(!memory_matches_filter(&fixture, &canonical_filter));

        let fixture_filter = EmbeddingSearchFilter {
            corpus: Some("fixture".to_owned()),
            ..canonical_filter.clone()
        };
        assert!(!memory_matches_filter(&absent, &fixture_filter));
        assert!(!memory_matches_filter(&explicit, &fixture_filter));
        assert!(memory_matches_filter(&fixture, &fixture_filter));

        let all_filter = EmbeddingSearchFilter {
            corpus: Some("all".to_owned()),
            ..canonical_filter.clone()
        };
        assert!(memory_matches_filter(&absent, &all_filter));
        assert!(memory_matches_filter(&explicit, &all_filter));
        assert!(memory_matches_filter(&fixture, &all_filter));

        let unfiltered = EmbeddingSearchFilter {
            corpus: None,
            ..canonical_filter
        };
        assert!(memory_matches_filter(&absent, &unfiltered));
        assert!(memory_matches_filter(&explicit, &unfiltered));
        assert!(memory_matches_filter(&fixture, &unfiltered));
    }

    #[test]
    fn hydration_preserves_global_scope_only_when_explicitly_requested() {
        let mut filter = project_filter();
        filter.project_id = Some(None);
        filter.scope = Some("global".to_owned());
        let records = vec![
            memory_read(
                "project",
                Some("project-a"),
                "project",
                "active",
                Some("canonical"),
            ),
            memory_read("global", None, "global", "active", Some("canonical")),
        ];
        let eligible = filter_hydrated_memories(records, &filter);
        assert_eq!(
            eligible
                .iter()
                .map(|memory| memory.id.as_str())
                .collect::<Vec<_>>(),
            ["global"]
        );
        assert!(filter_hydrated_memories(Vec::new(), &filter).is_empty());
    }

    #[test]
    fn query_input_trims_but_does_not_truncate_to_api_limit() {
        assert_eq!(
            build_query_embedding_text("  migration\tsearch  "),
            "migration\tsearch"
        );
        let long = "x".repeat(MAX_QUERY_LENGTH + 1);
        assert_eq!(
            js_length(&build_query_embedding_text(&long)),
            MAX_QUERY_LENGTH + 1
        );
    }

    #[test]
    fn l2_normalize_rejects_empty_wrong_dimension_nonfinite_and_zero_vectors() {
        assert!(matches!(
            l2_normalize(&[], 2, Some("test")),
            Err(RetrievalError::Embedding(EmbeddingProviderError {
                kind: EmbeddingFailureKind::Malformed,
                ..
            }))
        ));
        assert!(matches!(
            l2_normalize(&[1.0], 2, Some("test")),
            Err(RetrievalError::Embedding(EmbeddingProviderError {
                kind: EmbeddingFailureKind::DimensionMismatch,
                ..
            }))
        ));
        assert!(matches!(
            l2_normalize(&[f64::NAN, 0.0], 2, Some("test")),
            Err(RetrievalError::Embedding(EmbeddingProviderError {
                kind: EmbeddingFailureKind::Malformed,
                ..
            }))
        ));
        assert!(matches!(
            l2_normalize(&[0.0, 0.0], 2, Some("test")),
            Err(RetrievalError::Embedding(EmbeddingProviderError {
                kind: EmbeddingFailureKind::Malformed,
                ..
            }))
        ));
    }

    #[test]
    fn l2_normalize_scales_without_padding_or_truncation() {
        let normalized = l2_normalize(&[3.0, 4.0], 2, None).expect("finite vector normalizes");
        assert_eq!(normalized, vec![0.6, 0.8]);
    }

    #[test]
    fn min_similarity_environment_semantics_match_number_conversion() {
        assert_eq!(min_similarity_from_env(None), DEFAULT_MIN_SIMILARITY);
        assert_eq!(min_similarity_from_env(Some("")), DEFAULT_MIN_SIMILARITY);
        assert_eq!(min_similarity_from_env(Some("  ")), 0.0);
        assert_eq!(min_similarity_from_env(Some("0.75")), 0.75);
        assert_eq!(min_similarity_from_env(Some(" 0x1 ")), 1.0);
        assert_eq!(min_similarity_from_env(Some("0b1")), 1.0);
        assert_eq!(min_similarity_from_env(Some("2")), DEFAULT_MIN_SIMILARITY);
        assert_eq!(min_similarity_from_env(Some("NaN")), DEFAULT_MIN_SIMILARITY);
    }

    #[test]
    fn tags_sort_in_ecmascript_utf16_order() {
        let tags = vec!["\u{e000}".to_owned(), "\u{10000}".to_owned()];
        let mut sorted = tags.clone();
        sorted.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
        // U+10000 starts with UTF-16 high surrogate D800, which sorts before
        // U+E000; UTF-8/scalar order would produce the reverse.
        assert_eq!(sorted, vec!["\u{10000}".to_owned(), "\u{e000}".to_owned()]);
    }
}
