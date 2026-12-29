//! Derived SQLite FTS5 keyword index for personal Markdown v2 memories (MVP-02).
//!
//! Markdown stays canonical. The index is an overlay in the same repository
//! database, beside `personal_revisions` and the approval evidence. It is
//! disposable: dropping every overlay object loses no knowledge, and an
//! explicit rebuild restores it from verified canonical documents.
//!
//! Search never trusts the index. Each ranked candidate is reloaded through
//! the accepted personal document loader, which revalidates repository
//! binding, workspace, ownership, lifecycle, committed settlement and exact
//! document integrity before any result or snippet is returned. A candidate
//! that fails is excluded, never reported.
//!
//! The overlay is deliberately invisible to the strict schema classifier, so
//! a missing, partial or damaged overlay can never block opening canonical
//! memories. At use time an unusable overlay fails closed with
//! [`Error::Unavailable`].

use std::collections::{BTreeMap, BTreeSet};

use ma_identity::VerifiedRepositoryBinding;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::opening::OpenedRepository;
use super::personal::{self, Document, Error, Result};
use crate::now_rfc3339;

/// Results returned when the caller does not ask for a specific limit.
pub const DEFAULT_LIMIT: usize = 20;
/// Hard bound on returned results (RET-10).
pub const MAX_LIMIT: usize = 100;
/// Hard bound on query bytes.
pub const MAX_QUERY_BYTES: usize = 1024;
/// Hard bound on whitespace-separated query terms.
pub const MAX_TERMS: usize = 32;
/// Hard bound on tag filters.
pub const MAX_TAG_FILTERS: usize = 16;
/// Hard bound on ranked candidates examined before canonical validation.
const MAX_SCAN: usize = 1000;
/// Snippet length in characters.
const SNIPPET_CHARS: usize = 160;

/// Approved BM25 weights in column order: title, tags, summary, knowledge
/// type, body, memory. The memory column is unindexed, so its weight is 0.
const BM25: &str = "5.0, 4.0, 3.0, 2.0, 1.0, 0.0";

/// Approved knowledge types (MEM-03).
const KNOWLEDGE_TYPES: [&str; 14] = [
    "decision",
    "requirement",
    "constraint",
    "problem",
    "root_cause",
    "solution",
    "lesson",
    "technical_knowledge",
    "unresolved_work",
    "convention",
    "procedure",
    "preference",
    "pattern",
    "reference",
];
/// Approved importance levels (MEM-04).
const IMPORTANCE: [&str; 4] = ["critical", "high", "medium", "low"];

/// Requested retrieval mode (MVP-03C, EMB-08/11).
///
/// The server owns mode dispatch, fallback and fusion. Storage executes the
/// keyword path for [`SearchQuery`] and the candidate-revalidation path for
/// [`VectorCandidate`] batches; it never learns about embeddings, distances
/// or LanceDB. `Keyword` is the default, so clients that omit the field keep
/// the pre-MVP-03C behavior exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchMode {
    #[default]
    Keyword,
    Semantic,
    Hybrid,
}

impl SearchMode {
    /// Wire label echoed in search envelopes.
    pub fn label(self) -> &'static str {
        match self {
            Self::Keyword => "keyword",
            Self::Semantic => "semantic",
            Self::Hybrid => "hybrid",
        }
    }
}

/// One vector-index candidate handed to storage for canonical revalidation.
///
/// Distance intentionally does not cross this boundary: ranking by distance
/// happens in the server, disclosure happens only here after the loaded
/// document proves revision, integrity and content hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VectorCandidate {
    pub memory: String,
    pub revision: i64,
    pub content_hash: String,
}

/// One bounded, literal keyword query.
///
/// Every filter is optional. `workspace` must equal the caller's bound
/// workspace. `tags` match case-insensitively and all requested tags must be
/// present. `limit` defaults to [`DEFAULT_LIMIT`] and is capped at
/// [`MAX_LIMIT`]. `mode` defaults to keyword; this storage path always runs
/// the FTS5 keyword rules above.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchQuery {
    pub text: String,
    pub mode: SearchMode,
    pub workspace: Option<String>,
    pub project: Option<String>,
    /// When `true` alongside `project: Some(p)`, intentionally include
    /// workspace-wide shared memories (`project_id == None`) while still
    /// strictly excluding every other project (MA-DAILY-05).
    pub include_shared: bool,
    pub knowledge_type: Option<String>,
    pub importance: Option<String>,
    pub tags: Vec<String>,
    pub limit: Option<usize>,
}

/// One authorized, verified search result.
///
/// The snippet is derived only from the canonical document after it passed
/// every validation check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub memory: String,
    pub revision: i64,
    pub project: Option<String>,
    pub title: String,
    pub summary: String,
    pub knowledge_type: String,
    pub importance: String,
    pub tags: Vec<String>,
    pub snippet: String,
    /// Canonical creation timestamp, for REST summary DTOs.
    pub created_at: String,
}

/// Explicit, owner-driven derived-index operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexMaintenance {
    /// Read-only consistency report. Never writes.
    Validate,
    /// Repair stale, missing and orphan rows from verified documents.
    Reconcile,
    /// Replace the whole overlay from verified documents.
    Rebuild,
    /// Drop the overlay. Search fails closed until an explicit rebuild.
    Invalidate,
}

/// Counts-only outcome of one maintenance operation.
///
/// No identifier, path or content crosses this type, so it is safe in
/// diagnostics and logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IndexReport {
    /// The overlay exists in a supported form after the operation.
    pub installed: bool,
    /// Supported overlay format version, when present.
    pub format_version: Option<i64>,
    /// Verified canonical documents in the repository.
    pub documents: usize,
    /// Verified canonical documents cleanly indexed in FTS5 after the operation.
    pub indexed: usize,
    /// Rows written by this maintenance operation (0 for read-only Validate).
    pub updated: usize,
    /// Rows removed by this operation.
    pub removed: usize,
    /// Missing, mismatched or orphan rows found inconsistent with verified heads.
    pub stale: usize,
    /// Committed documents that failed canonical verification and were
    /// therefore excluded.
    pub invalid: usize,
    /// The index content matched every verified canonical document.
    pub integrity: bool,
    /// Durable embedding job counts (MVP-03B), when the ledger overlay is
    /// installed. Additive: existing fields are unchanged.
    pub vector_jobs: Option<super::indexing::VectorJobCounts>,
}

/// Hard bound on documents processed in one bounded FTS recovery step (MA-INDEX-R1).
pub const MAX_FTS_RECOVERY_BATCH: usize = 256;
/// Default bounded batch size for background FTS recovery (MA-INDEX-R1).
pub const DEFAULT_FTS_RECOVERY_BATCH: usize = 64;

/// Counts-only outcome of one bounded background FTS recovery step (MA-INDEX-R1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FtsRecoveryReport {
    /// The FTS5 overlay is installed in a supported form after the step.
    pub installed: bool,
    /// Missing or stale documents written in this bounded step.
    pub recovered: usize,
    /// Orphan rows removed in this bounded step.
    pub removed: usize,
    /// Remaining missing, stale or orphan rows still needing a follow-up step.
    pub remaining: usize,
    /// Committed documents that failed canonical verification and were excluded.
    pub invalid: usize,
    /// True when the overlay is installed and matches all verified documents.
    pub integrity: bool,
}

/// The trusted overlay DDL. Version 1 is the only supported format.
pub(super) const SCHEMA: &str = "
CREATE TABLE search_meta(
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    format_version INTEGER NOT NULL CHECK(format_version=1),
    tokenizer TEXT NOT NULL CHECK(tokenizer='unicode61')
) STRICT;
CREATE TABLE search_documents(
    memory TEXT PRIMARY KEY,
    revision INTEGER NOT NULL CHECK(revision>0),
    integrity TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    workspace TEXT NOT NULL,
    project TEXT,
    lifecycle TEXT NOT NULL CHECK(lifecycle IN ('active','archived','superseded','invalidated')),
    knowledge_type TEXT NOT NULL,
    importance TEXT NOT NULL,
    tags TEXT NOT NULL,
    indexed_at TEXT NOT NULL,
    FOREIGN KEY(memory, revision) REFERENCES personal_revisions(memory, revision)
) STRICT;
CREATE VIRTUAL TABLE search_fts USING fts5(
    title, tags, summary, knowledge_type, body,
    memory UNINDEXED,
    tokenize='unicode61'
);
";

/// Overlay state observed at one instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Overlay {
    /// No overlay object exists.
    Absent,
    /// The overlay exists but is not a supported, complete format.
    Invalid,
    /// The supported format is present. Content is still validated.
    Ready,
}

/// One verified committed document prepared for indexing.
struct Verified {
    memory: String,
    revision: i64,
    integrity: String,
    hash: String,
    lifecycle: String,
    project: Option<String>,
    knowledge_type: String,
    importance: String,
    tags: Vec<String>,
    document: Document,
}

/// Indexed overlay row as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stored {
    revision: i64,
    integrity: String,
    content_hash: String,
    lifecycle: String,
    project: Option<String>,
    knowledge_type: String,
    importance: String,
    tags: String,
}

// -- overlay state -----------------------------------------------------------

/// Classifies the overlay without trusting it. Any read failure is `Invalid`,
/// never `Ready`.
fn overlay(db: &Connection) -> Overlay {
    let present: i64 = match db.query_row(
        "SELECT COUNT(*) FROM sqlite_master \
         WHERE name IN ('search_meta','search_documents','search_fts')",
        [],
        |row| row.get(0),
    ) {
        Ok(value) => value,
        Err(_) => return Overlay::Invalid,
    };
    if present == 0 {
        return Overlay::Absent;
    }
    if present != 3 {
        return Overlay::Invalid;
    }
    let version: Option<i64> = db
        .query_row(
            "SELECT format_version FROM search_meta \
             WHERE singleton=1 AND tokenizer='unicode61'",
            [],
            |row| row.get(0),
        )
        .optional()
        .unwrap_or(None);
    let fts_virtual: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_list \
             WHERE name='search_fts' AND type='virtual')",
            [],
            |row| row.get(0),
        )
        .unwrap_or(false);
    let documents: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_list \
             WHERE name='search_documents' AND type='table')",
            [],
            |row| row.get(0),
        )
        .unwrap_or(false);
    if version == Some(1) && fts_virtual && documents {
        Overlay::Ready
    } else {
        Overlay::Invalid
    }
}

/// Drops every overlay object. FTS5 shadow tables go with the virtual table.
fn drop_overlay(db: &Connection) -> Result<()> {
    db.execute_batch(
        "DROP TABLE IF EXISTS search_fts;
         DROP TABLE IF EXISTS search_documents;
         DROP TABLE IF EXISTS search_meta;",
    )?;
    Ok(())
}

/// Creates the overlay if absent, replacing an unusable one.
fn install(db: &Connection) -> Result<()> {
    match overlay(db) {
        Overlay::Ready => Ok(()),
        Overlay::Absent => {
            db.execute_batch(SCHEMA)?;
            db.execute(
                "INSERT INTO search_meta(singleton,format_version,tokenizer) \
                 VALUES(1,1,'unicode61')",
                [],
            )?;
            Ok(())
        }
        Overlay::Invalid => {
            drop_overlay(db)?;
            install(db)
        }
    }
}

/// Installs the empty FTS5 overlay automatically during fresh repository
/// provisioning (MA-INDEX-R1). Runs in its own immediate transaction right
/// after `schema_v2::initialize_operational_v2` so fresh repositories start
/// search-ready while keeping the strict foundation v2 schema unchanged.
pub(super) fn install_on_provisioning(
    db: &mut Connection,
) -> std::result::Result<(), super::RepositoryError> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    install(&tx).map_err(|_| super::RepositoryError::ConnectionUnavailable)?;
    tx.commit()?;
    Ok(())
}

/// Reads the overlay format version for a report, without trusting it.
fn format_version(db: &Connection) -> Option<i64> {
    db.query_row(
        "SELECT format_version FROM search_meta WHERE singleton=1",
        [],
        |row| row.get(0),
    )
    .optional()
    .unwrap_or(None)
}

// -- query construction ------------------------------------------------------

/// Builds one bounded FTS5 expression from literal user text.
///
/// Every whitespace-separated term becomes a quoted FTS5 string with embedded
/// quotes doubled, joined by `AND`. No user character keeps operator meaning.
/// Terms without any alphanumeric character are dropped. `Ok(None)` means the
/// text had no searchable term.
fn expression(text: &str) -> Result<Option<String>> {
    if text.len() > MAX_QUERY_BYTES || text.contains('\0') {
        return Err(Error::Invalid);
    }
    if text.trim().is_empty() {
        return Err(Error::Invalid);
    }
    let mut terms = Vec::new();
    for term in text.split_whitespace() {
        if !term.chars().any(char::is_alphanumeric) {
            continue;
        }
        if terms.len() == MAX_TERMS {
            return Err(Error::Invalid);
        }
        terms.push(format!("\"{}\"", term.replace('"', "\"\"")));
    }
    if terms.is_empty() {
        return Ok(None);
    }
    Ok(Some(terms.join(" AND ")))
}

/// Validates filters and normalizes the result limit.
fn normalized_limit(limit: Option<usize>) -> Result<usize> {
    match limit {
        None => Ok(DEFAULT_LIMIT),
        Some(0) => Err(Error::Invalid),
        Some(value) => Ok(value.min(MAX_LIMIT)),
    }
}

// -- indexing ----------------------------------------------------------------

/// Replaces the indexed row for one saved document inside the settlement
/// transaction.
///
/// A missing or unusable overlay is skipped, so canonical persistence never
/// depends on the derived index. A genuine SQLite failure propagates and rolls
/// the settlement transaction back.
pub(super) fn index_document(db: &Connection, document: &Document, revision: i64) -> Result<()> {
    if overlay(db) != Overlay::Ready {
        return Ok(());
    }
    write_document(db, document, revision)
}

/// Writes one document to both overlay tables. The caller owns the
/// transaction and has already validated the document.
fn write_document(db: &Connection, document: &Document, revision: i64) -> Result<()> {
    let base = &document.metadata.base;
    let tags = serde_json::to_string(&base.tags).map_err(|_| Error::Invalid)?;
    db.execute(
        "DELETE FROM search_fts WHERE memory=?1",
        params![base.memory_id],
    )?;
    db.execute(
        "INSERT INTO search_fts(title,tags,summary,knowledge_type,body,memory) \
         VALUES(?1,?2,?3,?4,?5,?6)",
        params![
            base.title,
            base.tags.join(" "),
            base.summary,
            document.metadata.knowledge_type,
            document.content,
            base.memory_id
        ],
    )?;
    db.execute(
        "INSERT INTO search_documents(memory,revision,integrity,content_hash,workspace,\
         project,lifecycle,knowledge_type,importance,tags,indexed_at) \
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11) \
         ON CONFLICT(memory) DO UPDATE SET revision=excluded.revision, \
         integrity=excluded.integrity, content_hash=excluded.content_hash, \
         workspace=excluded.workspace, project=excluded.project, \
         lifecycle=excluded.lifecycle, knowledge_type=excluded.knowledge_type, \
         importance=excluded.importance, tags=excluded.tags, indexed_at=excluded.indexed_at",
        params![
            base.memory_id,
            revision,
            document.integrity()?,
            base.content_hash,
            base.workspace_id,
            base.project_id,
            personal::status(base),
            document.metadata.knowledge_type,
            base.importance,
            tags,
            now_rfc3339()
        ],
    )?;
    Ok(())
}

// -- search ------------------------------------------------------------------

/// The bounded candidate query. FTS5 `MATCH` drives the plan; the joins only
/// narrow it to a committed, active head.
fn candidate_sql() -> String {
    format!(
        "SELECT f.memory, d.revision, d.integrity, d.content_hash \
         FROM search_fts f \
         JOIN search_documents d ON d.memory = f.memory \
         JOIN personal_revisions r ON r.memory = d.memory AND r.revision = d.revision \
         WHERE search_fts MATCH ?1 \
           AND d.lifecycle = 'active' \
           AND (?2 IS NULL OR d.project = ?2 OR (?5 = 1 AND d.project IS NULL)) \
           AND (?3 IS NULL OR d.knowledge_type = ?3) \
           AND (?4 IS NULL OR d.importance = ?4) \
         ORDER BY bm25(search_fts, {BM25}) ASC, f.memory ASC \
         LIMIT {MAX_SCAN}"
    )
}

/// Validates the filter set shared by keyword search and candidate
/// revalidation. A foreign workspace is a denial, malformed values invalid.
fn validate_filters(
    workspace_id: &str,
    workspace: Option<&str>,
    project: Option<&str>,
    knowledge_type: Option<&str>,
    importance: Option<&str>,
    tags: &[String],
) -> Result<()> {
    if let Some(workspace) = workspace {
        if workspace != workspace_id {
            return Err(Error::Denied);
        }
    }
    if tags.len() > MAX_TAG_FILTERS {
        return Err(Error::Invalid);
    }
    for tag in tags {
        if tag.is_empty() || tag.len() > 64 || tag.chars().any(char::is_control) {
            return Err(Error::Invalid);
        }
    }
    if let Some(project) = project {
        crate::validate_id(project).map_err(|_| Error::Invalid)?;
    }
    if let Some(kind) = knowledge_type {
        if !KNOWLEDGE_TYPES.contains(&kind) {
            return Err(Error::Invalid);
        }
    }
    if let Some(importance) = importance {
        if !IMPORTANCE.contains(&importance) {
            return Err(Error::Invalid);
        }
    }
    Ok(())
}

/// Post-load filter recheck against the verified canonical document. The
/// FTS overlay may narrow candidates, but only these checks disclose them.
fn passes_filters(
    document: &Document,
    project: Option<&str>,
    include_shared: bool,
    knowledge_type: Option<&str>,
    importance: Option<&str>,
    tags: &[String],
) -> bool {
    let base = &document.metadata.base;
    if let Some(project) = project {
        let matched = base.project_id.as_deref() == Some(project)
            || (include_shared && base.project_id.is_none());
        if !matched {
            return false;
        }
    }
    if let Some(kind) = knowledge_type {
        if document.metadata.knowledge_type != kind {
            return false;
        }
    }
    if let Some(importance) = importance {
        if base.importance != importance {
            return false;
        }
    }
    tags.iter()
        .all(|wanted| base.tags.iter().any(|own| tag_matches(own, wanted)))
}

/// Builds one disclosed hit from a document that passed every check. The
/// snippet is computed only from the canonical body.
fn make_hit(document: &Document, revision: i64, text: &str) -> SearchHit {
    let base = &document.metadata.base;
    SearchHit {
        memory: base.memory_id.clone(),
        revision,
        project: base.project_id.clone(),
        title: base.title.clone(),
        summary: base.summary.clone(),
        knowledge_type: document.metadata.knowledge_type.clone(),
        importance: base.importance.clone(),
        tags: base.tags.clone(),
        snippet: snippet(&document.content, text),
        created_at: base.created_at.clone(),
    }
}

/// Runs one authorized search on the worker's connection.
pub(super) fn search(
    repo: &OpenedRepository,
    binding: &VerifiedRepositoryBinding,
    db: &Connection,
    query: SearchQuery,
) -> Result<Vec<SearchHit>> {
    validate_filters(
        repo.identity().workspace_id(),
        query.workspace.as_deref(),
        query.project.as_deref(),
        query.knowledge_type.as_deref(),
        query.importance.as_deref(),
        &query.tags,
    )?;
    let limit = normalized_limit(query.limit)?;
    let Some(expression) = expression(&query.text)? else {
        return Ok(Vec::new());
    };
    if overlay(db) != Overlay::Ready {
        return Err(Error::Unavailable);
    }
    // No personal tables means no canonical memory can exist yet.
    if !personal_schema(db)? {
        return Ok(Vec::new());
    }

    let mut statement = db
        .prepare(&candidate_sql())
        .map_err(|_| Error::Unavailable)?;
    let include_shared_flag: i64 = if query.include_shared { 1 } else { 0 };
    let mut rows = statement
        .query(params![
            expression,
            query.project,
            query.knowledge_type,
            query.importance,
            include_shared_flag
        ])
        .map_err(|_| Error::Unavailable)?;
    let mut hits = Vec::new();
    while let Some(row) = rows.next().map_err(|_| Error::Unavailable)? {
        let memory: String = row.get(0).map_err(|_| Error::Unavailable)?;
        let revision: i64 = row.get(1).map_err(|_| Error::Unavailable)?;
        let integrity: String = row.get(2).map_err(|_| Error::Unavailable)?;
        let hash: String = row.get(3).map_err(|_| Error::Unavailable)?;
        // Canonical revalidation. Any disagreement excludes the candidate.
        let Ok(document) = personal::load_document(repo, binding, db, &memory, None) else {
            continue;
        };
        let base = &document.metadata.base;
        if base.revision != revision
            || document.integrity()? != integrity
            || document.hash() != hash
        {
            continue;
        }
        if !passes_filters(
            &document,
            query.project.as_deref(),
            query.include_shared,
            query.knowledge_type.as_deref(),
            query.importance.as_deref(),
            &query.tags,
        ) {
            continue;
        }
        hits.push(make_hit(&document, revision, &query.text));
        if hits.len() == limit {
            break;
        }
    }
    Ok(hits)
}

/// Hard bound on vector candidates revalidated in one dispatch. The server
/// fetches at most [`MAX_LIMIT`] ANN rows, so this only refuses abuse.
pub const MAX_CANDIDATES: usize = 1000;

/// Revalidates vector candidates through the canonical loader (MVP-03C).
///
/// Runs inside the existing live-owner fence on the worker connection. Each
/// candidate, in input order, must load as the active head whose revision
/// equals the candidate revision and whose recomputed content hash equals
/// the candidate hash. The loader itself proves repository binding,
/// workspace, owner, Markdown v2 shape, committed settlement and exact
/// document integrity, and refuses non-active heads, so a stale, archived,
/// superseded or externally modified candidate is excluded, never returned.
/// Project, knowledge type, importance and tag filters are rechecked
/// against the loaded document. Snippets come only from the verified
/// canonical body, bounded by [`snippet`]. Distances never enter storage.
#[allow(clippy::too_many_arguments)]
pub(super) fn search_candidates(
    repo: &OpenedRepository,
    binding: &VerifiedRepositoryBinding,
    db: &Connection,
    candidates: Vec<VectorCandidate>,
    text: &str,
    workspace: Option<&str>,
    project: Option<&str>,
    include_shared: bool,
    knowledge_type: Option<&str>,
    importance: Option<&str>,
    tags: &[String],
    limit: Option<usize>,
) -> Result<Vec<SearchHit>> {
    validate_filters(
        repo.identity().workspace_id(),
        workspace,
        project,
        knowledge_type,
        importance,
        tags,
    )?;
    let limit = normalized_limit(limit)?;
    if candidates.len() > MAX_CANDIDATES {
        return Err(Error::Invalid);
    }
    // No personal tables means no canonical memory can exist yet.
    if !personal_schema(db)? {
        return Ok(Vec::new());
    }
    let mut hits = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for candidate in &candidates {
        // Canonical revalidation. Any disagreement excludes the candidate.
        let Ok(document) = personal::load_document(repo, binding, db, &candidate.memory, None)
        else {
            continue;
        };
        let base = &document.metadata.base;
        if personal::status(base) != "active"
            || base.revision != candidate.revision
            || document.hash() != candidate.content_hash
            || !passes_filters(
                &document,
                project,
                include_shared,
                knowledge_type,
                importance,
                tags,
            )
        {
            continue;
        }
        // One memory discloses once, at its first valid candidate position.
        if !seen.insert(candidate.memory.clone()) {
            continue;
        }
        hits.push(make_hit(&document, candidate.revision, text));
        if hits.len() == limit {
            break;
        }
    }
    Ok(hits)
}

/// Case-insensitive exact tag equality.
fn tag_matches(own: &str, wanted: &str) -> bool {
    own.to_lowercase() == wanted.to_lowercase()
}

/// Bounded snippet from verified canonical body text around the first
/// matching term. Control characters become spaces.
fn snippet(body: &str, text: &str) -> String {
    let lowered = body.to_lowercase();
    let first = text
        .split_whitespace()
        .filter_map(|term| {
            let term = term.to_lowercase();
            if term.is_empty() {
                None
            } else {
                lowered.find(&term).map(|at| (at, term.chars().count()))
            }
        })
        .min_by_key(|(at, _)| *at);
    let (start, length) = match first {
        Some((at, term_chars)) => {
            // The lowercase offset may not be a char boundary of the original
            // text. Walk back to the nearest boundary instead of guessing.
            let mut at = at.min(body.len());
            while at > 0 && !body.is_char_boundary(at) {
                at -= 1;
            }
            let prefix: usize = body[..at].chars().count();
            let center = prefix + term_chars / 2;
            (center.saturating_sub(SNIPPET_CHARS / 4), SNIPPET_CHARS)
        }
        None => (0, SNIPPET_CHARS),
    };
    let mut out: String = body
        .chars()
        .skip(start)
        .take(length)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if start > 0 {
        out.insert(0, '…');
    }
    if body.chars().count() > start + length {
        out.push('…');
    }
    out
}

// -- maintenance -------------------------------------------------------------

/// Runs one explicit maintenance operation on the worker's connection.
///
/// Validate never writes and never installs. The other operations need a
/// read-write connection and install or repair the overlay first.
pub(super) fn maintain(
    repo: &OpenedRepository,
    binding: &VerifiedRepositoryBinding,
    db: &mut Connection,
    operation: IndexMaintenance,
) -> Result<IndexReport> {
    match operation {
        IndexMaintenance::Validate => validate(repo, binding, db),
        IndexMaintenance::Invalidate => invalidate(repo, binding, db),
        IndexMaintenance::Rebuild | IndexMaintenance::Reconcile => {
            repair(repo, binding, db, operation)
        }
    }
}

/// Read-only consistency report.
fn validate(
    repo: &OpenedRepository,
    binding: &VerifiedRepositoryBinding,
    db: &Connection,
) -> Result<IndexReport> {
    let state = overlay(db);
    let version = format_version(db);
    let (verified, invalid) = verified_heads(repo, binding, db)?;
    if state == Overlay::Absent {
        return Ok(IndexReport {
            installed: false,
            format_version: None,
            documents: verified.len(),
            indexed: 0,
            updated: 0,
            removed: 0,
            stale: verified.len(),
            invalid,
            integrity: false,
            vector_jobs: super::indexing::job_counts(db),
        });
    }
    if state == Overlay::Invalid {
        return Ok(IndexReport {
            installed: true,
            format_version: version,
            documents: verified.len(),
            indexed: 0,
            updated: 0,
            removed: 0,
            stale: verified.len(),
            invalid,
            integrity: false,
            vector_jobs: super::indexing::job_counts(db),
        });
    }

    let damaged_report = || IndexReport {
        installed: true,
        format_version: version,
        documents: verified.len(),
        indexed: 0,
        updated: 0,
        removed: 0,
        stale: verified.len(),
        invalid,
        integrity: false,
        vector_jobs: super::indexing::job_counts(db),
    };
    let Ok(stored) = stored_rows(db) else {
        return Ok(damaged_report());
    };
    let wanted: BTreeMap<&str, &Verified> =
        verified.iter().map(|v| (v.memory.as_str(), v)).collect();
    let mut clean_indexed = 0usize;
    let mut stale = 0usize;
    for document in &verified {
        let matches_stored = stored
            .get(&document.memory)
            .is_some_and(|row| stored_matches(document, row));
        let matches_fts = match fts_row_matches(db, document) {
            Ok(ok) => matches_stored && ok,
            Err(_) => return Ok(damaged_report()),
        };
        if matches_fts {
            clean_indexed += 1;
        } else {
            stale += 1;
        }
    }
    let orphans = stored
        .keys()
        .filter(|memory| !wanted.contains_key(memory.as_str()))
        .count();
    stale += orphans;
    let Ok(fts_rows) = db.query_row("SELECT count(*) FROM search_fts", [], |row| {
        row.get::<_, i64>(0)
    }) else {
        return Ok(damaged_report());
    };
    let Ok(docsize_rows) = db.query_row("SELECT count(*) FROM search_fts_docsize", [], |row| {
        row.get::<_, i64>(0)
    }) else {
        return Ok(damaged_report());
    };
    let Ok(extra_fts) = fts_has_orphans(db, &wanted) else {
        return Ok(damaged_report());
    };
    let integrity = fts_rows as usize == verified.len()
        && docsize_rows as usize == verified.len()
        && clean_indexed == verified.len()
        && stale == 0
        && orphans == 0
        && !extra_fts;
    Ok(IndexReport {
        installed: true,
        format_version: version,
        documents: verified.len(),
        indexed: clean_indexed,
        updated: 0,
        removed: 0,
        stale,
        invalid,
        integrity,
        vector_jobs: super::indexing::job_counts(db),
    })
}

/// Drops the overlay in one transaction.
fn invalidate(
    repo: &OpenedRepository,
    binding: &VerifiedRepositoryBinding,
    db: &mut Connection,
) -> Result<IndexReport> {
    let state = overlay(db);
    let version = format_version(db);
    let (verified, invalid) = verified_heads(repo, binding, db)?;
    if state == Overlay::Absent {
        return Ok(IndexReport {
            installed: false,
            format_version: None,
            documents: verified.len(),
            indexed: 0,
            updated: 0,
            removed: 0,
            stale: verified.len(),
            invalid,
            integrity: false,
            vector_jobs: super::indexing::job_counts(db),
        });
    }
    let removed = if state == Overlay::Ready {
        db.query_row("SELECT count(*) FROM search_documents", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap_or(0) as usize
    } else {
        0
    };
    let transaction = db.transaction()?;
    drop_overlay(&transaction)?;
    transaction.commit()?;
    Ok(IndexReport {
        installed: false,
        format_version: version,
        documents: verified.len(),
        indexed: 0,
        updated: 0,
        removed,
        stale: verified.len(),
        invalid,
        integrity: false,
        vector_jobs: super::indexing::job_counts(db),
    })
}

/// Reconciles or rebuilds the overlay from verified committed documents.
fn repair(
    repo: &OpenedRepository,
    binding: &VerifiedRepositoryBinding,
    db: &mut Connection,
    operation: IndexMaintenance,
) -> Result<IndexReport> {
    // Canonical verification happens before the write transaction so the
    // transaction stays short and never holds the Markdown read.
    let (verified, invalid) = verified_heads(repo, binding, db)?;

    let transaction = db.transaction()?;
    install(&transaction)?;
    // The personal tables are installed lazily by the first personal save.
    // The overlay can exist before them, but any DML on it would resolve the
    // foreign key to the missing parent. With no personal schema there are no
    // verified documents, so there is nothing to clear or reconcile.
    let personal_ready = personal_schema(&transaction)?;
    let mut updated = 0usize;
    let mut removed = 0usize;
    let mut stale = 0usize;
    match operation {
        IndexMaintenance::Rebuild => {
            if personal_ready {
                transaction.execute("DELETE FROM search_fts", [])?;
                transaction.execute("DELETE FROM search_documents", [])?;
            }
            for document in &verified {
                write_document(&transaction, &document.document, document.revision)?;
                updated += 1;
            }
        }
        IndexMaintenance::Reconcile if personal_ready => {
            let stored = stored_rows(&transaction)?;
            let wanted: BTreeMap<&str, &Verified> =
                verified.iter().map(|v| (v.memory.as_str(), v)).collect();
            for (memory, row) in &stored {
                match wanted.get(memory.as_str()) {
                    Some(document)
                        if stored_matches(document, row)
                            && fts_row_matches(&transaction, document)? => {}
                    Some(document) => {
                        write_document(&transaction, &document.document, document.revision)?;
                        updated += 1;
                        stale += 1;
                    }
                    None => {
                        transaction
                            .execute("DELETE FROM search_fts WHERE memory=?1", params![memory])?;
                        transaction.execute(
                            "DELETE FROM search_documents WHERE memory=?1",
                            params![memory],
                        )?;
                        removed += 1;
                    }
                }
            }
            for document in &verified {
                if !stored.contains_key(&document.memory) {
                    write_document(&transaction, &document.document, document.revision)?;
                    updated += 1;
                }
            }
            // Also purge any orphan rows present only in search_fts.
            let extra_fts = fts_orphan_memories(&transaction, &wanted)?;
            for memory in extra_fts {
                transaction.execute("DELETE FROM search_fts WHERE memory=?1", params![memory])?;
                removed += 1;
            }
        }
        IndexMaintenance::Reconcile => {}
        IndexMaintenance::Validate | IndexMaintenance::Invalidate => {
            return Err(Error::Invalid);
        }
    }
    transaction.commit()?;

    let documents: i64 = db.query_row("SELECT count(*) FROM search_documents", [], |row| {
        row.get(0)
    })?;
    let fts_rows: i64 = db.query_row("SELECT count(*) FROM search_fts", [], |row| row.get(0))?;
    let integrity = documents == fts_rows && documents as usize == verified.len();
    Ok(IndexReport {
        installed: true,
        format_version: format_version(db),
        documents: verified.len(),
        indexed: (documents as usize).min(verified.len()),
        updated,
        removed,
        stale,
        invalid,
        integrity,
        vector_jobs: super::indexing::job_counts(db),
    })
}

/// Runs SQLite's built-in FTS5 integrity check on a read-write connection.
/// Returns `false` when shadow tables or inverted index data are damaged.
fn fts_integrity_ok(db: &Connection) -> bool {
    db.execute(
        "INSERT INTO search_fts(search_fts) VALUES('integrity-check')",
        [],
    )
    .is_ok()
}

/// Bounded, idempotent background FTS5 recovery (MA-INDEX-R1).
///
/// Detects missing, stale, orphan or damaged overlay state and repairs at
/// most `max_documents` entries in one short immediate transaction. Never
/// mutates canonical Markdown. Safe to interrupt after any batch and rerun
/// until `remaining == 0 && integrity == true`.
pub(super) fn recover_bounded(
    repo: &OpenedRepository,
    binding: &VerifiedRepositoryBinding,
    db: &mut Connection,
    max_documents: usize,
) -> Result<FtsRecoveryReport> {
    let budget = max_documents.clamp(1, MAX_FTS_RECOVERY_BATCH);
    let (verified, invalid) = verified_heads(repo, binding, db)?;
    let wanted: BTreeMap<&str, &Verified> =
        verified.iter().map(|v| (v.memory.as_str(), v)).collect();

    let state = overlay(db);
    let mut damaged = state == Overlay::Invalid;
    if state == Overlay::Ready && !fts_integrity_ok(db) {
        damaged = true;
    }

    if !damaged && state == Overlay::Ready && !personal_schema(db)? {
        let counts_ok = (|| -> std::result::Result<(i64, i64), rusqlite::Error> {
            let doc_count: i64 =
                db.query_row("SELECT count(*) FROM search_documents", [], |row| {
                    row.get(0)
                })?;
            let fts_count: i64 =
                db.query_row("SELECT count(*) FROM search_fts", [], |row| row.get(0))?;
            Ok((doc_count, fts_count))
        })();
        match counts_ok {
            Ok((0, 0)) => {
                return Ok(FtsRecoveryReport {
                    installed: true,
                    recovered: 0,
                    removed: 0,
                    remaining: 0,
                    invalid,
                    integrity: true,
                });
            }
            Ok(_) => {}
            Err(_) => damaged = true,
        }
    }

    // Fast no-write check when overlay is already ready and consistent.
    if !damaged && state == Overlay::Ready && personal_schema(db)? {
        let consistent = (|| -> Result<bool> {
            let stored = stored_rows(db)?;
            if stored.len() != verified.len() {
                return Ok(false);
            }
            for document in &verified {
                let ok = stored
                    .get(&document.memory)
                    .is_some_and(|row| stored_matches(document, row))
                    && fts_row_matches(db, document)?;
                if !ok {
                    return Ok(false);
                }
            }
            let fts_rows: i64 =
                db.query_row("SELECT count(*) FROM search_fts", [], |row| row.get(0))?;
            Ok(fts_rows as usize == verified.len() && !fts_has_orphans(db, &wanted)?)
        })();
        match consistent {
            Ok(true) => {
                return Ok(FtsRecoveryReport {
                    installed: true,
                    recovered: 0,
                    removed: 0,
                    remaining: 0,
                    invalid,
                    integrity: true,
                });
            }
            Ok(false) => {}
            Err(_) => damaged = true,
        }
    }

    let transaction = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if damaged {
        drop_overlay(&transaction)?;
    }
    install(&transaction)?;
    let personal_ready = personal_schema(&transaction)?;
    if !personal_ready {
        transaction.commit()?;
        return Ok(FtsRecoveryReport {
            installed: true,
            recovered: 0,
            removed: 0,
            remaining: 0,
            invalid,
            integrity: true,
        });
    }

    let stored = stored_rows(&transaction)?;
    let mut orphan_ids: BTreeSet<String> = stored
        .keys()
        .filter(|memory| !wanted.contains_key(memory.as_str()))
        .cloned()
        .collect();
    for memory in fts_orphan_memories(&transaction, &wanted)? {
        orphan_ids.insert(memory);
    }

    let mut to_upsert: Vec<&Verified> = Vec::new();
    for document in &verified {
        let ok = stored
            .get(&document.memory)
            .is_some_and(|row| stored_matches(document, row))
            && fts_row_matches(&transaction, document)?;
        if !ok {
            to_upsert.push(document);
        }
    }

    let total_work = orphan_ids.len() + to_upsert.len();
    let mut removed = 0usize;
    let mut recovered = 0usize;
    let mut used = 0usize;

    for memory in orphan_ids {
        if used >= budget {
            break;
        }
        transaction.execute("DELETE FROM search_fts WHERE memory=?1", params![memory])?;
        transaction.execute(
            "DELETE FROM search_documents WHERE memory=?1",
            params![memory],
        )?;
        removed += 1;
        used += 1;
    }

    for document in to_upsert {
        if used >= budget {
            break;
        }
        write_document(&transaction, &document.document, document.revision)?;
        recovered += 1;
        used += 1;
    }

    transaction.commit()?;

    let remaining = total_work.saturating_sub(used);
    let integrity = if remaining == 0 {
        let doc_count: i64 = db.query_row("SELECT count(*) FROM search_documents", [], |row| {
            row.get(0)
        })?;
        let fts_count: i64 =
            db.query_row("SELECT count(*) FROM search_fts", [], |row| row.get(0))?;
        doc_count as usize == verified.len()
            && fts_count as usize == verified.len()
            && !fts_has_orphans(db, &wanted)?
    } else {
        false
    };

    Ok(FtsRecoveryReport {
        installed: true,
        recovered,
        removed,
        remaining,
        invalid,
        integrity,
    })
}

/// Whether the lazily installed personal tables exist.
fn personal_schema(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='personal_revisions')",
        [],
        |row| row.get(0),
    )?)
}

/// One canonical head row.
fn heads(db: &Connection) -> Result<Vec<(String, i64)>> {
    // The personal tables are installed lazily by the first personal save. A
    // rebuild or validate on a freshly provisioned repository must report an
    // empty index, not fail.
    if !personal_schema(db)? {
        return Ok(Vec::new());
    }
    let mut statement = db.prepare(
        "SELECT memory, MAX(revision) FROM personal_revisions GROUP BY memory ORDER BY memory",
    )?;
    let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let mut result = Vec::new();
    for row in rows {
        result.push(row?);
    }
    Ok(result)
}

/// Loads every committed head through the accepted canonical validator.
///
/// A document that fails any check is excluded and counted, never adopted.
fn verified_heads(
    repo: &OpenedRepository,
    binding: &VerifiedRepositoryBinding,
    db: &Connection,
) -> Result<(Vec<Verified>, usize)> {
    let mut verified = Vec::new();
    let mut invalid = 0usize;
    for (memory, revision) in heads(db)? {
        match personal::load_document(repo, binding, db, &memory, Some(revision)) {
            Ok(document) => {
                let base = &document.metadata.base;
                verified.push(Verified {
                    memory: memory.clone(),
                    revision,
                    integrity: document.integrity()?,
                    hash: base.content_hash.clone(),
                    lifecycle: personal::status(base).to_owned(),
                    project: base.project_id.clone(),
                    knowledge_type: document.metadata.knowledge_type.clone(),
                    importance: base.importance.clone(),
                    tags: base.tags.clone(),
                    document,
                })
            }
            Err(_) => invalid += 1,
        }
    }
    Ok((verified, invalid))
}

/// Every stored metadata row, keyed by memory.
fn stored_rows(db: &Connection) -> Result<BTreeMap<String, Stored>> {
    let mut statement = db.prepare(
        "SELECT memory, revision, integrity, content_hash, lifecycle, project, \
         knowledge_type, importance, tags FROM search_documents ORDER BY memory",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            Stored {
                revision: row.get(1)?,
                integrity: row.get(2)?,
                content_hash: row.get(3)?,
                lifecycle: row.get(4)?,
                project: row.get(5)?,
                knowledge_type: row.get(6)?,
                importance: row.get(7)?,
                tags: row.get(8)?,
            },
        ))
    })?;
    let mut result = BTreeMap::new();
    for row in rows {
        let (memory, stored) = row?;
        result.insert(memory, stored);
    }
    Ok(result)
}

/// Whether one stored row equals the verified document's metadata.
fn stored_matches(document: &Verified, stored: &Stored) -> bool {
    let tags = serde_json::to_string(&document.tags).unwrap_or_default();
    stored.revision == document.revision
        && stored.integrity == document.integrity
        && stored.content_hash == document.hash
        && stored.lifecycle == document.lifecycle
        && stored.project == document.project
        && stored.knowledge_type == document.knowledge_type
        && stored.importance == document.importance
        && stored.tags == tags
}

/// Whether one FTS row exists, is unique and matches all five canonical fields.
fn fts_row_matches(db: &Connection, document: &Verified) -> Result<bool> {
    let base = &document.document.metadata.base;
    let mut statement = db.prepare(
        "SELECT title, tags, summary, knowledge_type, body FROM search_fts WHERE memory=?1",
    )?;
    let mut rows = statement.query(params![document.memory])?;
    let Some(first) = rows.next()? else {
        return Ok(false);
    };
    let title: String = first.get(0)?;
    let tags: String = first.get(1)?;
    let summary: String = first.get(2)?;
    let kind: String = first.get(3)?;
    let body: String = first.get(4)?;
    if rows.next()?.is_some() {
        // Duplicate FTS rows for one memory indicate corruption.
        return Ok(false);
    }
    Ok(title == base.title
        && tags == base.tags.join(" ")
        && summary == base.summary
        && kind == document.knowledge_type
        && body == document.document.content)
}

/// Whether `search_fts` contains any row whose memory id is not in `wanted`.
fn fts_has_orphans(db: &Connection, wanted: &BTreeMap<&str, &Verified>) -> Result<bool> {
    let mut all = db.prepare("SELECT memory FROM search_fts")?;
    let rows = all.query_map([], |row| row.get::<_, String>(0))?;
    for row in rows {
        if !wanted.contains_key(row?.as_str()) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Memory ids present in `search_fts` that are not in `wanted`.
fn fts_orphan_memories(db: &Connection, wanted: &BTreeMap<&str, &Verified>) -> Result<Vec<String>> {
    let mut all = db.prepare("SELECT memory FROM search_fts")?;
    let rows = all.query_map([], |row| row.get::<_, String>(0))?;
    let mut orphans = Vec::new();
    for row in rows {
        let memory = row?;
        if !wanted.contains_key(memory.as_str()) {
            orphans.push(memory);
        }
    }
    Ok(orphans)
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod tests;
