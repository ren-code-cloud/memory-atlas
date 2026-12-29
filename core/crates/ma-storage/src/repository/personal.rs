//! Private personal Markdown v2. A review is a proposal, never permission.
//! Present its candidate via the approval service, obtain an explicit owner
//! decision and submit the resulting operation ID with the original review.
use super::{
    opening::OpenedRepository,
    paths::{verified_chain, Expected},
};
use crate::{
    canonical_content_hash, new_memory_id, new_uuid7, now_rfc3339, validate_id, EmbeddingIdentity,
    Frontmatter, Lifecycle, MarkdownRepository, Provenance, Relationship,
};
// Scope is named by the public Request::List variant, so it is reachable
// through this module for API consumers.
pub use crate::Scope;
use ma_identity::{
    approval_store::{Candidate, Choice, Command, Failure, Outcome},
    PasswordAuthority, RecoveryProof, RecoveryTransition, SessionSecret, VerifiedRepositoryBinding,
};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Error {
    /// Genuine authorization denial (403).
    Denied,
    /// A valid session is required (401). Distinct from `Denied` so the
    /// API layer preserves the accepted status taxonomy
    /// (MA-RUNTIME-R1).
    Unauthorized,
    Invalid,
    Missing,
    Conflict,
    /// Operational failure: store/fence/authority unavailable (503).
    Unavailable,
}

/// Worker execution stages timed for aggregate diagnostics
/// (MA-RUNTIME-R1). Durations only; never content or identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WorkerStage {
    /// Live-owner fence check.
    Fence,
    /// Publish/resume recovery-proof execution.
    Proof,
    /// Publish/resume store operation, fence excluded.
    Publish,
    /// List store operation (graph pages ride on list).
    List,
    /// Read/history store operation.
    Read,
    /// Search store operation.
    Search,
    /// Prepare and index maintenance store operations.
    Other,
}
use Error::*;
pub type Result<T> = std::result::Result<T, Error>;
impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Unavailable
    }
}
impl From<std::io::Error> for Error {
    fn from(_: std::io::Error) -> Self {
        Unavailable
    }
}
impl From<serde_json::Error> for Error {
    fn from(_: serde_json::Error) -> Self {
        Invalid
    }
}

/// Approved knowledge types accepted by `Store::validate`. Single
/// source of truth: storage validation and the MCP propose surface
/// (MA-MVP-C) both read this list.
pub const KNOWLEDGE_TYPES: [&str; 14] = [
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
/// Approved importance levels accepted by `Store::validate`.
pub const IMPORTANCE_LEVELS: [&str; 4] = ["critical", "high", "medium", "low"];
/// Approved relationship kinds accepted by `Store::links`.
pub const RELATIONSHIP_KINDS: [&str; 10] = [
    "part_of",
    "related_to",
    "depends_on",
    "caused_by",
    "solved_by",
    "supersedes",
    "contradicts",
    "similar_to",
    "references",
    "continued_from",
];

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Draft {
    pub title: String,
    pub summary: String,
    pub content: String,
    pub knowledge_type: String,
    pub tags: Vec<String>,
    pub feature_ids: Vec<String>,
    pub importance: String,
    pub confidence: f64,
    pub relationships: Vec<Relationship>,
    pub evidence: Evidence,
}
#[derive(Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    #[default]
    Unknown,
    Proposed,
    Attempted,
    ReportedSuccess,
    UserConfirmed,
}
pub enum Change {
    /// Separate human assertion. Approving a draft alone never raises evidence.
    ConfirmEvidence {
        memory: String,
        expected: String,
    },
    Create {
        project: Option<String>,
        draft: Draft,
    },
    Edit {
        memory: String,
        expected: String,
        draft: Draft,
    },
    Archive {
        memory: String,
        expected: String,
    },
    Restore {
        memory: String,
        expected: String,
        revision: i64,
    },
}
/// Page size for a listing that does not ask for a specific limit (MVP-02B).
pub const DEFAULT_LIST_LIMIT: usize = 50;
/// Hard bound on one listing page (MVP-02B).
pub const MAX_LIST_LIMIT: usize = 200;
pub enum Request {
    Prepare(Change),
    Publish {
        review: Box<Review>,
        operation: String,
    },
    Resume {
        operation: String,
    },
    Read {
        memory: String,
    },
    History {
        memory: String,
        revision: i64,
    },
    /// Personal keyword retrieval over the derived FTS5 index (MVP-02).
    Search(super::search::SearchQuery),
    /// Canonical revalidation of server-ranked vector candidates (MVP-03C).
    /// Storage validates each candidate against the active canonical head;
    /// distances never cross this boundary.
    SearchCandidates {
        candidates: Vec<super::search::VectorCandidate>,
        /// Query text used only to anchor the canonical snippet.
        text: String,
        workspace: Option<String>,
        project: Option<String>,
        include_shared: bool,
        knowledge_type: Option<String>,
        importance: Option<String>,
        tags: Vec<String>,
        limit: Option<usize>,
    },
    /// Explicit derived-index housekeeping (MVP-02).
    MaintainIndex(super::search::IndexMaintenance),
    /// Bounded active-memory listing (MVP-02B).
    List {
        project: Option<String>,
        scope: Option<Scope>,
        after: Option<String>,
        limit: Option<usize>,
    },
    /// Owner-session revocation of the indexing principal (MVP-03B).
    RevokeIndexing,
    /// Owner-session reenablement of the indexing principal (MVP-03B).
    ReenableIndexing,
}
pub enum Response {
    Prepared(Box<Review>),
    Document(Box<Document>),
    Saved {
        memory: String,
        revision: i64,
    },
    /// Authorized, verified search results.
    Found(Vec<super::search::SearchHit>),
    /// Counts-only index maintenance outcome.
    Index(super::search::IndexReport),
    /// One bounded page of verified active memories.
    Listed {
        documents: Vec<Document>,
        next: Option<String>,
    },
    /// Indexing principal control outcome (revoked flag and generation).
    IndexingControl {
        revoked: bool,
        generation: i64,
    },
}
// Retrieval types belong to the private search module but are part of the
// personal contract, so they are re-exported here.
pub use super::search::{
    FtsRecoveryReport, IndexMaintenance, IndexReport, SearchHit, SearchMode, SearchQuery,
    VectorCandidate, DEFAULT_FTS_RECOVERY_BATCH, MAX_FTS_RECOVERY_BATCH,
};
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Metadata {
    #[serde(flatten)]
    pub base: Frontmatter,
    pub knowledge_type: String,
    pub evidence: Evidence,
    pub owner_kind: String,
    pub owner_id: String,
    pub visibility: String,
    pub team_id: Option<String>,
    pub origin_team_id: Option<String>,
}
#[derive(Clone)]
pub struct Document {
    pub metadata: Metadata,
    pub content: String,
}
impl Document {
    pub fn markdown(&self) -> Result<String> {
        Ok(format!(
            "---\n{}\n---\n{}",
            serde_json::to_string_pretty(&self.metadata)?,
            self.content
        ))
    }
    pub fn integrity(&self) -> Result<String> {
        Ok(digest(self.markdown()?.as_bytes()))
    }
    fn parse(bytes: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(bytes).map_err(|_| Invalid)?;
        let (header, body) = text
            .strip_prefix("---\n")
            .and_then(|s| s.split_once("\n---\n"))
            .ok_or(Invalid)?;
        let doc = Self {
            metadata: serde_json::from_str(header)?,
            content: body.into(),
        };
        // Canonical re-encoding also rejects unknown, duplicated or omitted keys.
        if doc.markdown()?.as_bytes() != bytes {
            return Err(Conflict);
        }
        Ok(doc)
    }
    pub(super) fn hash(&self) -> String {
        let b = &self.metadata.base;
        canonical_content_hash(
            &b.title,
            &b.summary,
            &self.content,
            b.scope.as_str(),
            b.project_id.as_deref(),
            &b.workspace_id,
        )
    }
}
/// Only the repository worker prepares a review. No public fields or parser.
/// ```compile_fail
/// fn forge(v:ma_storage::personal::Review)->ma_storage::personal::Review{
///     ma_storage::personal::Review{..v}
/// }
/// ```
#[derive(Clone)]
pub struct Review {
    doc: Document,
    kind: String,
    prior: Option<String>,
    candidate: Candidate,
    #[cfg(test)]
    pub(super) interrupt: bool,
}
impl Review {
    pub fn document(&self) -> &Document {
        &self.doc
    }
    pub fn candidate(&self) -> Candidate {
        self.candidate.clone()
    }
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn safe(id: &str) -> Result<()> {
    validate_id(id).map_err(|_| Invalid)?;
    let upper = id.to_ascii_uppercase();
    if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.as_bytes()[3].is_ascii_digit())
    {
        return Err(Invalid);
    }
    Ok(())
}
pub(super) const SCHEMA:&str="
CREATE TABLE personal_revisions(
 memory TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>0),project TEXT,
 integrity TEXT NOT NULL, content_hash TEXT NOT NULL, lifecycle TEXT NOT NULL,
 operation TEXT NOT NULL UNIQUE REFERENCES approval_operations(operation),
 PRIMARY KEY(memory,revision)) STRICT;
CREATE TRIGGER personal_revision_update BEFORE UPDATE ON personal_revisions BEGIN SELECT RAISE(ABORT,'immutable revision'); END;
CREATE TRIGGER personal_revision_delete BEFORE DELETE ON personal_revisions BEGIN SELECT RAISE(ABORT,'immutable revision'); END;
CREATE TABLE personal_pending(
 operation TEXT PRIMARY KEY REFERENCES approval_operations(operation),
 memory TEXT NOT NULL UNIQUE, kind TEXT NOT NULL, prior TEXT, project TEXT,
 integrity TEXT NOT NULL, revision INTEGER NOT NULL) STRICT;";
fn installed(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='personal_revisions')",
        [],
        |r| r.get(0),
    )?)
}
struct Store<'a> {
    repo: &'a OpenedRepository,
    b: &'a VerifiedRepositoryBinding,
    md: MarkdownRepository,
    /// Embedding identity snapshot for publish-time job scheduling.
    identity: Option<EmbeddingIdentity>,
}
struct Row {
    rev: i64,
    project: Option<String>,
    integrity: String,
    hash: String,
    lifecycle: String,
}
fn row(db: &Connection, m: &str, revision: Option<i64>) -> Result<Option<Row>> {
    safe(m)?;
    if !installed(db)? {
        return Ok(None);
    }
    Ok(db.query_row("SELECT revision,project,integrity,content_hash,lifecycle FROM personal_revisions WHERE memory=?1 AND (?2 IS NULL OR revision=?2) ORDER BY revision DESC LIMIT 1",params![m,revision],|r|Ok(Row{rev:r.get(0)?,project:r.get(1)?,integrity:r.get(2)?,hash:r.get(3)?,lifecycle:r.get(4)?})).optional()?)
}
pub(super) fn status(b: &Frontmatter) -> &'static str {
    match b.lifecycle {
        Lifecycle::Active => "active",
        Lifecycle::Archived => "archived",
        Lifecycle::Superseded => "superseded",
        Lifecycle::Invalidated => "invalidated",
    }
}
fn bytes(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(Conflict),
        Ok(m) => {
            verified_chain(path, Expected::RegularFile).map_err(|_| Conflict)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if m.nlink() != 1 {
                    return Err(Conflict);
                }
            }
            #[cfg(not(unix))]
            let _ = m;
            Ok(Some(fs::read(path)?))
        }
    }
}
fn check_dir(root: &Path, path: &Path, create: bool) -> Result<()> {
    let mut dir = root.to_path_buf();
    for part in path
        .parent()
        .ok_or(Invalid)?
        .strip_prefix(root)
        .map_err(|_| Invalid)?
        .components()
    {
        if !matches!(part, std::path::Component::Normal(_)) {
            return Err(Invalid);
        }
        dir.push(part);
        if let Err(e) = fs::symlink_metadata(&dir) {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(Conflict);
            }
            if !create {
                return Ok(());
            }
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(&dir)?;
            sync_parent(&dir)?;
        }
        verified_chain(&dir, Expected::Directory).map_err(|_| Conflict)?;
    }
    Ok(())
}
fn sync_parent(path: &Path) -> Result<()> {
    #[cfg(unix)]
    fs::File::open(path.parent().ok_or(Invalid)?)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
fn exclusive(root: &Path, path: &Path, data: &[u8]) -> Result<()> {
    check_dir(root, path, true)?;
    let mut opts = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|_| Conflict)?;
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    sync_parent(path)
}

/// Loads one committed personal document for the derived-index module.
///
/// Reuses the accepted canonical validator unchanged: binding, ownership,
/// workspace, lifecycle, settlement and integrity are all rechecked.
pub(super) fn load_document(
    repo: &OpenedRepository,
    b: &VerifiedRepositoryBinding,
    db: &Connection,
    memory: &str,
    revision: Option<i64>,
) -> Result<Document> {
    Store {
        repo,
        b,
        md: MarkdownRepository::new(repo._lock.repository_root()),
        identity: None,
    }
    .load(db, memory, revision)
}

impl Store<'_> {
    fn ws(&self) -> &str {
        self.repo.identity().workspace_id()
    }
    fn path(&self, m: &str, project: Option<&str>) -> Result<PathBuf> {
        safe(m)?;
        if let Some(p) = project {
            safe(p)?
        }
        let path = self
            .md
            .path_for(self.ws(), project, m)
            .map_err(|_| Invalid)?;
        check_dir(self.md.root(), &path, false)?;
        Ok(path)
    }
    fn history(&self, m: &str, rev: i64) -> Result<PathBuf> {
        safe(m)?;
        if rev < 1 {
            return Err(Invalid);
        }
        let p = self
            .md
            .root()
            .join(".state/revisions")
            .join(m)
            .join(format!("{rev}.md"));
        check_dir(self.md.root(), &p, false)?;
        Ok(p)
    }
    fn validate(&self, d: &Document) -> Result<()> {
        let x = &d.metadata;
        let b = &x.base;
        self.path(&b.memory_id, b.project_id.as_deref())?;
        if x.owner_id != self.b.owner_user_id()
            || x.owner_kind != "user"
            || x.visibility != "personal"
            || x.team_id.is_some()
            || x.origin_team_id.is_some()
            || b.workspace_id != self.ws()
            || b.provenance.decided_by != self.b.owner_principal_id()
        {
            return Err(Denied);
        }
        if b.schema_version != 2
            || b.revision < 1
            || (b.revision == 1) != b.previous_hash.is_none()
            || b.scope
                != (if b.project_id.is_some() {
                    Scope::Project
                } else {
                    Scope::Workspace
                })
            || b.hash_algorithm != crate::model::HASH_ALGORITHM
            || b.content_hash != d.hash()
            || b.embedding_ref.is_some()
            || b.title.trim().is_empty()
            || d.content.trim().is_empty()
            || !(0.0..=1.0).contains(&b.confidence)
            || !IMPORTANCE_LEVELS.contains(&b.importance.as_str())
            || !KNOWLEDGE_TYPES.contains(&x.knowledge_type.as_str())
        {
            return Err(Invalid);
        }
        Ok(())
    }
    fn load(&self, db: &Connection, m: &str, rev: Option<i64>) -> Result<Document> {
        let current = row(db, m, None)?.ok_or(Missing)?;
        let (record, path) = match rev {
            Some(n) if n < current.rev => {
                (row(db, m, Some(n))?.ok_or(Missing)?, self.history(m, n)?)
            }
            Some(n) if n != current.rev => return Err(Missing),
            _ => {
                let path = self.path(m, current.project.as_deref())?;
                (current, path)
            }
        };
        let data = bytes(&path)?.ok_or(Conflict)?;
        if digest(&data) != record.integrity {
            return Err(Conflict);
        }
        let d = Document::parse(&data)?;
        self.validate(&d)?;
        let b = &d.metadata.base;
        if b.memory_id != m
            || record.rev != b.revision
            || record.project != b.project_id
            || record.hash != b.content_hash
            || record.lifecycle != status(b)
        {
            return Err(Conflict);
        }
        if b.revision > 1
            && row(db, m, Some(b.revision - 1))?.map(|previous| previous.hash) != b.previous_hash
        {
            return Err(Conflict);
        }
        let committed = db.query_row(
            "SELECT count(*) FROM personal_revisions r
            JOIN approval_operations o USING(operation)
            JOIN audit_events a ON a.operation_id=o.operation AND a.event_type='memory.saved'
            WHERE r.memory=?1 AND r.revision=?2 AND o.phase='settled'
            AND a.target_kind='memory' AND a.target_id=r.memory AND a.result='success'
            AND a.actor_user_id=?3 AND a.actor_principal_id=?4
            AND json_extract(a.details,'$.integrity')=r.integrity
            AND json_extract(a.details,'$.revision')=r.revision",
            params![
                m,
                b.revision,
                self.b.owner_user_id(),
                self.b.owner_principal_id()
            ],
            |r| r.get::<_, i64>(0),
        )?;
        if committed != 1 {
            return Err(Conflict);
        }
        if rev.is_none() && b.lifecycle != Lifecycle::Active {
            return Err(Missing);
        }
        Ok(d)
    }
    /// One bounded page of verified active memories, ordered by memory id.
    ///
    /// Keyset pagination over head revisions only: the active lifecycle is
    /// read from each memory's head, never from an older revision. A head that
    /// fails canonical verification is excluded from the page, never
    /// returned, but still consumes its cursor position.
    fn list(
        &self,
        db: &Connection,
        project: Option<&str>,
        scope: Option<Scope>,
        after: Option<&str>,
        limit: Option<usize>,
    ) -> Result<(Vec<Document>, Option<String>)> {
        if let Some(project) = project {
            validate_id(project).map_err(|_| Invalid)?;
        }
        if let Some(after) = after {
            safe(after)?;
        }
        let limit = match limit {
            None => DEFAULT_LIST_LIMIT,
            Some(0) => return Err(Invalid),
            Some(limit) => limit.min(MAX_LIST_LIMIT),
        };
        if !installed(db)? {
            // A provisioned repository without any personal save has no
            // memories yet. That is an empty page, not a missing resource.
            return Ok((Vec::new(), None));
        }
        let mut heads: Vec<(String, i64)> = {
            let mut statement = db.prepare(
                "SELECT r.memory, r.revision FROM (
                    SELECT memory, MAX(revision) AS revision FROM personal_revisions GROUP BY memory
                ) h JOIN personal_revisions r ON r.memory = h.memory AND r.revision = h.revision
                WHERE r.lifecycle = 'active'
                  AND (?1 IS NULL OR r.project = ?1)
                  AND (?2 IS NULL OR r.memory > ?2)
                ORDER BY r.memory ASC
                LIMIT ?3",
            )?;
            let rows = statement.query_map(params![project, after, (limit + 1) as i64], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            let mut heads = Vec::new();
            for row in rows {
                heads.push(row?);
            }
            heads
        };
        let next = if heads.len() > limit {
            heads.truncate(limit);
            heads.last().map(|(memory, _)| memory.clone())
        } else {
            None
        };
        let mut documents = Vec::new();
        for (memory, revision) in heads {
            if let Ok(document) = self.load(db, &memory, Some(revision)) {
                if scope.is_none_or(|scope| document.metadata.base.scope == scope) {
                    documents.push(document);
                }
            }
        }
        Ok((documents, next))
    }
    fn links(&self, db: &Connection, d: &Document) -> Result<()> {
        let b = &d.metadata.base;
        let mut seen = HashSet::new();
        let mut todo = Vec::new();
        for link in &b.relationships {
            let target = &link.target_memory_id;
            if target == &b.memory_id
                || !seen.insert((&link.kind, target))
                || !RELATIONSHIP_KINDS.contains(&link.kind.as_str())
            {
                return Err(Invalid);
            }
            if link.kind == "supersedes" {
                todo.push(target.clone())
            } else {
                self.load(db, target, None)?;
            }
        }
        let mut visited = HashSet::new();
        while let Some(id) = todo.pop() {
            if id == b.memory_id {
                return Err(Invalid);
            }
            if visited.insert(id.clone()) {
                let target = self.load(db, &id, None)?;
                todo.extend(
                    target
                        .metadata
                        .base
                        .relationships
                        .into_iter()
                        .filter(|l| l.kind == "supersedes")
                        .map(|l| l.target_memory_id),
                );
            }
        }
        Ok(())
    }
    fn prepare(&self, db: &Connection, change: Change) -> Result<Review> {
        let (kind, id, project, prior, source, new) = match change {
            Change::Create { project, draft } => {
                ("create", new_memory_id(), project, None, None, Some(draft))
            }
            Change::Edit {
                memory,
                expected,
                draft,
            } => ("edit", memory, None, Some(expected), None, Some(draft)),
            Change::ConfirmEvidence { memory, expected } => {
                ("confirm", memory, None, Some(expected), None, None)
            }
            Change::Archive { memory, expected } => {
                ("archive", memory, None, Some(expected), None, None)
            }
            Change::Restore {
                memory,
                expected,
                revision,
            } => (
                "restore",
                memory,
                None,
                Some(expected),
                Some(revision),
                None,
            ),
        };
        let now = now_rfc3339();
        let (project, created, revision, previous, mut source_doc) = if let Some(expected) = &prior
        {
            let head = row(db, &id, None)?.ok_or(Missing)?;
            let current = self.load(db, &id, Some(head.rev))?;
            if &head.integrity != expected {
                return Err(Conflict);
            }
            if kind != "restore" && head.lifecycle != "active" {
                return Err(Conflict);
            }
            let selected = if let Some(n) = source {
                self.load(db, &id, Some(n))?
            } else {
                current.clone()
            };
            (
                head.project,
                current.metadata.base.created_at,
                head.rev.checked_add(1).ok_or(Invalid)?,
                Some(head.hash),
                Some(selected),
            )
        } else {
            if row(db, &id, None)?.is_some()
                || bytes(&self.path(&id, project.as_deref())?)?.is_some()
            {
                return Err(Conflict);
            }
            (project, now.clone(), 1, None, None)
        };
        let draft = match new {
            Some(draft) if draft.evidence == Evidence::UserConfirmed => return Err(Denied),
            Some(draft) => draft,
            None => {
                let d = source_doc.take().ok_or(Invalid)?;
                let b = d.metadata.base;
                Draft {
                    title: b.title,
                    summary: b.summary,
                    content: d.content,
                    knowledge_type: d.metadata.knowledge_type,
                    tags: b.tags,
                    feature_ids: b.feature_ids,
                    importance: b.importance,
                    confidence: b.confidence,
                    relationships: b.relationships,
                    evidence: if kind == "confirm" {
                        Evidence::UserConfirmed
                    } else {
                        d.metadata.evidence
                    },
                }
            }
        };
        let base = Frontmatter {
            schema_version: 2,
            memory_id: id,
            workspace_id: self.ws().into(),
            scope: if project.is_some() {
                Scope::Project
            } else {
                Scope::Workspace
            },
            project_id: project,
            lifecycle: if kind == "archive" {
                Lifecycle::Archived
            } else {
                Lifecycle::Active
            },
            title: draft.title,
            summary: draft.summary,
            tags: draft.tags,
            feature_ids: draft.feature_ids,
            importance: draft.importance,
            confidence: draft.confidence,
            origin: "personal".into(),
            created_at: created,
            updated_at: now.clone(),
            revision,
            previous_hash: previous,
            content_hash: String::new(),
            hash_algorithm: crate::model::HASH_ALGORITHM.into(),
            provenance: Provenance {
                proposal_id: new_uuid7(),
                decided_by: self.b.owner_principal_id().into(),
                decided_at: now,
                source_session_ref: None,
                source_refs: vec![],
            },
            relationships: draft.relationships,
            embedding_ref: None,
        };
        let mut doc = Document {
            metadata: Metadata {
                base,
                knowledge_type: draft.knowledge_type,
                evidence: draft.evidence,
                owner_kind: "user".into(),
                owner_id: self.b.owner_user_id().into(),
                visibility: "personal".into(),
                team_id: None,
                origin_team_id: None,
            },
            content: draft.content,
        };
        doc.metadata.base.content_hash = doc.hash();
        self.links(db, &doc)?;
        self.review(doc, kind, prior)
    }
    fn review(&self, doc: Document, kind: &str, prior: Option<String>) -> Result<Review> {
        self.validate(&doc)?;
        let b = &doc.metadata.base;
        let dest = self.path(&b.memory_id, b.project_id.as_deref())?;
        let markdown = doc.markdown()?;
        Document::parse(markdown.as_bytes())?;
        let payload = serde_json::to_vec(&(
            "ma-memory-authorization-v1",
            self.b.repository_id(),
            self.ws(),
            self.b.owner_user_id(),
            "personal",
            &b.memory_id,
            kind,
            &prior,
            self.md.relative_ref(&dest),
            markdown,
        ))?;
        let candidate = Candidate::new(
            &b.provenance.proposal_id,
            1,
            &b.memory_id,
            payload,
            Choice::Approve,
        )
        .map_err(|_| Invalid)?;
        Ok(Review {
            doc,
            kind: kind.into(),
            prior,
            candidate,
            #[cfg(test)]
            interrupt: false,
        })
    }
    fn stage(&self, op: &str) -> Result<PathBuf> {
        safe(op)?;
        let p = self
            .md
            .root()
            .join(".state/pending")
            .join(format!("{op}.md"));
        check_dir(self.md.root(), &p, false)?;
        Ok(p)
    }
    fn pending(&self, db: &Connection, op: &str) -> Result<Review> {
        let (m,kind,project,prior,hash):(String,String,Option<String>,Option<String>,String)=db.query_row("SELECT memory,kind,project,prior,integrity FROM personal_pending WHERE operation=?",[op],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional()?.ok_or(Missing)?;
        let data = match bytes(&self.stage(op)?)? {
            Some(data) => data,
            None => bytes(&self.path(&m, project.as_deref())?)?.ok_or(Conflict)?,
        };
        if digest(&data) != hash {
            return Err(Conflict);
        }
        let d = Document::parse(&data)?;
        if d.metadata.base.memory_id != m || d.metadata.base.project_id != project {
            return Err(Conflict);
        }
        self.review(d, &kind, prior)
    }
    fn save(
        &self,
        db: &mut Connection,
        review: Option<Box<Review>>,
        op: &str,
        proof: Option<RecoveryProof>,
        proof_unavailable: bool,
    ) -> Result<Response> {
        if installed(db)? {
            let saved=db.query_row("SELECT r.memory,r.revision,r.integrity FROM personal_revisions r JOIN approval_operations o USING(operation) JOIN audit_events a ON a.operation_id=r.operation AND a.event_type='memory.saved' AND a.target_id=r.memory AND a.result='success' WHERE operation=? AND phase='settled'",[op],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?))).optional()?;
            if let Some((memory, revision, integrity)) = saved {
                if let Some(v) = review {
                    if v.doc.integrity()? != integrity {
                        return Err(Conflict);
                    }
                }
                self.load(db, &memory, Some(revision))?;
                return Ok(Response::Saved { memory, revision });
            }
        }
        // The already-settled path above needs no proof and stays
        // idempotent. A missing proof after an operationally failed
        // recovery-proof execution is Unavailable (503), never a denial;
        // every other missing-proof cause keeps the denied semantics.
        let proof = proof.ok_or(if proof_unavailable {
            Unavailable
        } else {
            Denied
        })?;
        let review = match review {
            Some(v) => *v,
            None => self.pending(db, op)?,
        };
        #[cfg(test)]
        let interrupt = review.interrupt;
        let v = self.review(review.doc, &review.kind, review.prior)?;
        let b = &v.doc.metadata.base;
        let m = &b.memory_id;
        if proof.repository_identity() != self.b.repository_id()
            || proof.operation_id() != op
            || proof.memory_id() != m
            || proof.principal().as_str() != self.b.owner_principal_id()
            || proof.proposal_id().as_str() != b.provenance.proposal_id
            || proof.proposal_version().get() != 1
            || proof.content_hash().as_str() != digest(&v.candidate.bytes)
        {
            return Err(Denied);
        }
        let dest = self.path(m, b.project_id.as_deref())?;
        let stage = self.stage(op)?;
        let data = v.doc.markdown()?.into_bytes();
        let integrity = digest(&data);
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !installed(&tx)? {
            tx.execute_batch(SCHEMA)?
        }
        let pending=tx.query_row("SELECT operation=?1 AND kind=?2 AND prior IS ?3 AND integrity=?4 AND revision=?5 AND project IS ?6 FROM personal_pending WHERE memory=?7",params![op,v.kind,v.prior,integrity,b.revision,b.project_id,m],|r|r.get::<_,bool>(0)).optional()?;
        if pending == Some(false) {
            return Err(Conflict);
        }
        let old = row(&tx, m, None)?;
        if old.as_ref().map(|x| &x.integrity) != v.prior.as_ref()
            || old.as_ref().map_or(1, |x| x.rev.saturating_add(1)) != b.revision
            || old.as_ref().map(|x| &x.hash) != b.previous_hash.as_ref()
            || old.as_ref().is_some_and(|x| x.project != b.project_id)
        {
            return Err(Conflict);
        }
        let disk = bytes(&dest)?;
        let published = pending.is_some() && disk.as_deref() == Some(data.as_slice());
        if !published && disk.as_deref().map(digest) != v.prior {
            return Err(Conflict);
        }
        self.links(&tx, &v.doc)?;
        if pending.is_none() {
            if bytes(&stage)?.is_some() {
                return Err(Conflict);
            }
            if let Some(ref old) = old {
                self.load(&tx, m, Some(old.rev))?;
                if bytes(&self.history(m, old.rev)?)?.is_some() {
                    return Err(Conflict);
                }
            }
            tx.execute(
                "INSERT INTO personal_pending VALUES(?,?,?,?,?,?,?)",
                params![op, m, v.kind, v.prior, b.project_id, integrity, b.revision],
            )?;
        }
        tx.commit()?;
        if !published {
            match bytes(&stage)? {
                Some(ref contents) if pending.is_some() && contents == &data => {}
                Some(_) => return Err(Conflict),
                None => exclusive(self.md.root(), &stage, &data)?,
            }
        }
        if let Some(old) = old {
            let history = self.history(m, old.rev)?;
            match bytes(&history)? {
                None if !published => {
                    exclusive(self.md.root(), &history, disk.as_deref().ok_or(Conflict)?)?
                }
                Some(ref data) if pending.is_some() && digest(data) == old.integrity => {}
                _ => return Err(Conflict),
            }
            if digest(&bytes(&history)?.ok_or(Conflict)?) != old.integrity {
                return Err(Conflict);
            }
        }
        if !published {
            check_dir(self.md.root(), &dest, true)?;
            if bytes(&dest)? != disk || bytes(&stage)?.as_deref() != Some(data.as_slice()) {
                return Err(Conflict);
            }
            fs::rename(&stage, &dest)?;
            sync_parent(&dest)?;
            sync_parent(&stage)?;
        }
        if bytes(&dest)?.as_deref() != Some(data.as_slice()) || bytes(&stage)?.is_some() {
            return Err(Conflict);
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.execute("UPDATE approval_operations SET phase='settled' WHERE operation=? AND decision=? AND phase='committed'",params![op,proof.decision_id()])?!=1{return Err(Conflict)}
        tx.execute(
            "INSERT INTO personal_revisions VALUES(?,?,?,?,?,?,?)",
            params![
                m,
                b.revision,
                b.project_id,
                integrity,
                b.content_hash,
                status(b),
                op
            ],
        )?;
        let details =
            serde_json::json!({"revision":b.revision,"kind":v.kind,"integrity":integrity})
                .to_string();
        if tx.execute("INSERT INTO audit_events(audit_id,occurred_at,event_type,request_id,operation_id,actor_user_id,actor_principal_id,target_kind,target_id,result,details) SELECT ?,?,'memory.saved',request,operation,?,?,'memory',?,'success',? FROM approval_decisions WHERE operation=?",params![new_uuid7(),now_rfc3339(),self.b.owner_user_id(),self.b.owner_principal_id(),m,details,op])?!=1||tx.execute("DELETE FROM personal_pending WHERE operation=? AND memory=?",params![op,m])?!=1{return Err(Conflict)}
        // Derived keyword index, same transaction as the committed revision.
        // Absent or unusable overlays are skipped; SQLite failures roll back.
        super::search::index_document(&tx, &v.doc, b.revision)?;
        // Durable embedding job scheduling, same settlement transaction
        // (IDX-03). A genuine ledger failure rolls the publication back
        // with it; a missing overlay is installed here. Publication never
        // waits on inference: only work intent is recorded.
        if let Some(identity) = &self.identity {
            let scheduled = if v.kind == "archive" {
                super::indexing::enqueue_purge(&tx, identity, m, b.revision, &b.content_hash)
            } else {
                super::indexing::enqueue_embed(&tx, identity, m, b.revision, &b.content_hash)
            };
            scheduled.map_err(|_| Unavailable)?;
        }
        #[cfg(test)]
        if interrupt {
            return Err(Unavailable);
        }
        tx.commit()?;
        Ok(Response::Saved {
            memory: m.clone(),
            revision: b.revision,
        })
    }
}
/// Which actor a worker execution runs for (MA-MVP-C). `Owner` keeps the
/// live-session fence byte-identical to the human path; `Agent` runs under
/// association validation only and unreachable approval variants are
/// rejected before any store work.
pub(super) enum Actor<'a> {
    Owner(&'a PasswordAuthority, &'a SessionSecret),
    Agent(&'a PasswordAuthority, &'a ma_identity::AgentPrincipal),
}

/// Read-only request variants an agent may execute. Approval-adjacent
/// variants (`Prepare`, `Publish`, `Resume`, indexing control and index
/// mutation) are never agent-representable at the service boundary; this
/// predicate is the worker-side defense in depth.
pub(super) fn agent_request_allowed(cmd: &Request) -> bool {
    matches!(
        cmd,
        Request::Read { .. }
            | Request::History { .. }
            | Request::Search(_)
            | Request::SearchCandidates { .. }
            | Request::List { .. }
            | Request::MaintainIndex(IndexMaintenance::Validate)
    )
}

pub(super) fn run(
    repo: &OpenedRepository,
    b: &VerifiedRepositoryBinding,
    a: &PasswordAuthority,
    s: &SessionSecret,
    cmd: Request,
    identity: Option<&EmbeddingIdentity>,
    record: Option<&(dyn Fn(WorkerStage, Duration) + Sync)>,
) -> Result<Response> {
    run_inner(repo, b, Actor::Owner(a, s), cmd, identity, record)
}

pub(super) fn run_for_agent(
    repo: &OpenedRepository,
    b: &VerifiedRepositoryBinding,
    a: &PasswordAuthority,
    agent: &ma_identity::AgentPrincipal,
    cmd: Request,
    identity: Option<&EmbeddingIdentity>,
    record: Option<&(dyn Fn(WorkerStage, Duration) + Sync)>,
) -> Result<Response> {
    run_inner(repo, b, Actor::Agent(a, agent), cmd, identity, record)
}

fn run_inner(
    repo: &OpenedRepository,
    b: &VerifiedRepositoryBinding,
    actor: Actor<'_>,
    cmd: Request,
    identity: Option<&EmbeddingIdentity>,
    record: Option<&(dyn Fn(WorkerStage, Duration) + Sync)>,
) -> Result<Response> {
    if matches!(actor, Actor::Agent(..)) && !agent_request_allowed(&cmd) {
        return Err(Denied);
    }
    let store = Store {
        repo,
        b,
        md: MarkdownRepository::new(repo._lock.repository_root()),
        identity: identity.cloned(),
    };
    let lease = &repo._lock._guard;
    let stage = match &cmd {
        Request::Publish { .. } | Request::Resume { .. } => WorkerStage::Publish,
        Request::List { .. } => WorkerStage::List,
        Request::Read { .. } | Request::History { .. } => WorkerStage::Read,
        Request::Search(_) | Request::SearchCandidates { .. } => WorkerStage::Search,
        Request::Prepare(_)
        | Request::MaintainIndex(_)
        | Request::RevokeIndexing
        | Request::ReenableIndexing => WorkerStage::Other,
    };
    let proof_started = Instant::now();
    let proof_requested = matches!(cmd, Request::Publish { .. } | Request::Resume { .. });
    let (proof, proof_unavailable) = match &cmd {
        Request::Publish { operation, .. } | Request::Resume { operation } => {
            safe(operation)?;
            match &actor {
                Actor::Owner(authority, session) => match lease.execute(
                    authority,
                    session,
                    b,
                    store.ws(),
                    Command::Recover {
                        operation: operation.clone(),
                        transition: RecoveryTransition::CompleteCommittedPublication,
                    },
                ) {
                    Ok(Outcome::Recovery(p)) => (Some(p), false),
                    // Operational proof failure: not a denial. The settled
                    // fast path in `save` may still answer idempotently.
                    Err(Failure::Unavailable) => (None, true),
                    _ => (None, false),
                },
                // Agents never reach publish/resume (rejected above); a
                // recovery proof is human-only evidence.
                Actor::Agent(..) => (None, false),
            }
        }
        _ => (None, false),
    };
    if proof_requested {
        if let Some(record) = record {
            record(WorkerStage::Proof, proof_started.elapsed());
        }
    }
    let on_fence = |duration: Duration| {
        if let Some(record) = record {
            record(WorkerStage::Fence, duration);
        }
    };
    let operation_started = Instant::now();
    let task =
        || {
            let write = matches!(
                cmd,
                Request::Publish { .. }
                    | Request::Resume { .. }
                    | Request::RevokeIndexing
                    | Request::ReenableIndexing
                    | Request::MaintainIndex(
                        IndexMaintenance::Reconcile
                            | IndexMaintenance::Rebuild
                            | IndexMaintenance::Invalidate
                    )
            );
            let flags = if write {
                OpenFlags::SQLITE_OPEN_READ_WRITE
            } else {
                OpenFlags::SQLITE_OPEN_READ_ONLY
            };
            let mut db = Connection::open_with_flags(
                repo._lock.database(),
                flags | OpenFlags::SQLITE_OPEN_NOFOLLOW | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            db.busy_timeout(std::time::Duration::from_millis(250))?;
            db.execute_batch(
                "PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;",
            )?;
            match cmd {
                Request::Read { memory } => Ok(Response::Document(Box::new(
                    store.load(&db, &memory, None)?,
                ))),
                Request::History { memory, revision } => Ok(Response::Document(Box::new(
                    store.load(&db, &memory, Some(revision))?,
                ))),
                Request::Prepare(change) => {
                    Ok(Response::Prepared(Box::new(store.prepare(&db, change)?)))
                }
                Request::Publish { operation, review } => {
                    store.save(&mut db, Some(review), &operation, proof, proof_unavailable)
                }
                Request::Resume { operation } => {
                    store.save(&mut db, None, &operation, proof, proof_unavailable)
                }
                Request::Search(query) => {
                    Ok(Response::Found(super::search::search(repo, b, &db, query)?))
                }
                Request::SearchCandidates {
                    candidates,
                    text,
                    workspace,
                    project,
                    include_shared,
                    knowledge_type,
                    importance,
                    tags,
                    limit,
                } => Ok(Response::Found(super::search::search_candidates(
                    repo,
                    b,
                    &db,
                    candidates,
                    &text,
                    workspace.as_deref(),
                    project.as_deref(),
                    include_shared,
                    knowledge_type.as_deref(),
                    importance.as_deref(),
                    &tags,
                    limit,
                )?)),
                Request::MaintainIndex(operation) => {
                    let report = super::search::maintain(repo, b, &mut db, operation)?;
                    // Explicit rebuild/reconcile also reconciles the
                    // durable embedding ledger when an identity is
                    // configured (IDX-07). Best-effort: the FTS report
                    // above already succeeded, and startup reconcile
                    // retries anything missed here.
                    if matches!(
                        operation,
                        IndexMaintenance::Rebuild | IndexMaintenance::Reconcile
                    ) {
                        if let Some(identity) = &store.identity {
                            let _ = super::indexing::reconcile_owner(repo, b, &mut db, identity);
                        }
                    }
                    Ok(Response::Index(report))
                }
                Request::RevokeIndexing => {
                    let (revoked, generation) =
                        super::indexing::set_revoked(&db, true).map_err(|e| match e {
                            super::indexing::IndexingError::Unavailable => Unavailable,
                            _ => Unavailable,
                        })?;
                    Ok(Response::IndexingControl {
                        revoked,
                        generation,
                    })
                }
                Request::ReenableIndexing => {
                    let (revoked, generation) =
                        super::indexing::set_revoked(&db, false).map_err(|_| Unavailable)?;
                    Ok(Response::IndexingControl {
                        revoked,
                        generation,
                    })
                }
                Request::List {
                    project,
                    scope,
                    after,
                    limit,
                } => {
                    let (documents, next) =
                        store.list(&db, project.as_deref(), scope, after.as_deref(), limit)?;
                    Ok(Response::Listed { documents, next })
                }
            }
        };
    let result = match &actor {
        Actor::Owner(authority, session) => {
            lease.with_live_owner_timed(authority, session, b, task, &on_fence)
        }
        Actor::Agent(authority, _) => lease.with_association_timed(authority, b, task, &on_fence),
    }
    .map_err(|failure| match failure {
        // Genuine live-owner denial (bad/expired session, wrong
        // principal or binding) stays denied; every other fence
        // failure is operational and must never surface as 403.
        Failure::Unauthorized => Denied,
        _ => Unavailable,
    });
    if let Some(record) = record {
        // Fence time is reported separately; this stage spans fence plus
        // the store operation, matching the worker's occupied interval.
        record(stage, operation_started.elapsed());
    }
    result?
}

// -- Agent proposal overlay (MA-MVP-C) -----------------------------------------
//
// Durable pending drafts created by agents. An agent draft is never a
// proposal in the human approval sense: it becomes one only when the
// owner adopts it through the HTTP flow, which prepares a human review
// from the stored draft. Adoption/discarding is owner-bound.

/// One stored agent draft with its binding identity.
#[derive(Clone)]
pub struct StoredAgentProposal {
    pub token: String,
    pub integration_id: String,
    pub owner_user_id: String,
    pub project: Option<String>,
    pub draft: Draft,
    pub created_at: String,
    pub status: String,
}

pub(super) enum AgentProposalCommand {
    Prepare {
        integration_id: String,
        project: Option<String>,
        draft: Draft,
    },
    ListPending {
        owner_user_id: String,
        integration_id: Option<String>,
    },
    Adopt {
        token: String,
        owner_user_id: String,
    },
    /// Compensation for the HTTP adopt flow: returns an adopted draft to
    /// pending when preparing the human review fails after marking.
    RevertAdopted {
        token: String,
        owner_user_id: String,
    },
    Discard {
        token: String,
        owner_user_id: String,
        integration_id: Option<String>,
    },
}

pub(super) enum AgentProposalOutcome {
    Prepared(String),
    Listed(Vec<StoredAgentProposal>),
    Adopted(Box<StoredAgentProposal>),
    Reverted(String),
    Discarded(String),
}

const AGENT_PROPOSALS_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS agent_proposals(
 token TEXT PRIMARY KEY NOT NULL,
 integration_id TEXT NOT NULL,
 owner_user_id TEXT NOT NULL,
 draft_json TEXT NOT NULL,
 created_at TEXT NOT NULL,
 status TEXT NOT NULL CHECK(status IN ('pending','adopted','discarded'))) STRICT;";

fn invalid_agent_proposal_draft() -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        3,
        rusqlite::types::Type::Text,
        Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "malformed agent proposal draft",
        )),
    )
}

fn agent_proposal_error(error: rusqlite::Error) -> Error {
    match error {
        rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, _) => Invalid,
        error => Error::from(error),
    }
}

fn stored_agent_proposal(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredAgentProposal> {
    let draft_json: String = row.get(3)?;
    let parsed: serde_json::Value =
        serde_json::from_str(&draft_json).map_err(|_| invalid_agent_proposal_draft())?;
    let project = parsed
        .get("project")
        .and_then(|value| value.as_str())
        .map(str::to_owned);
    let draft: Draft = serde_json::from_value(
        parsed
            .get("draft")
            .cloned()
            .ok_or_else(invalid_agent_proposal_draft)?,
    )
    .map_err(|_| invalid_agent_proposal_draft())?;
    Ok(StoredAgentProposal {
        token: row.get(0)?,
        integration_id: row.get(1)?,
        owner_user_id: row.get(2)?,
        project,
        draft,
        created_at: row.get(4)?,
        status: row.get(5)?,
    })
}

const AGENT_PROPOSAL_COLUMNS: &str =
    "token, integration_id, owner_user_id, draft_json, created_at, status";

fn load_agent_proposal(db: &Connection, token: &str) -> Result<Option<StoredAgentProposal>> {
    safe(token)?;
    let sql = format!("SELECT {AGENT_PROPOSAL_COLUMNS} FROM agent_proposals WHERE token = ?1");
    db.query_row(&sql, [token], stored_agent_proposal)
        .optional()
        .map_err(agent_proposal_error)
}

/// Worker execution for agent proposal overlay commands. The caller has
/// already validated the captured association equals the opened binding;
/// owner/integration binding checks are re-enforced here against the rows.
pub(super) fn run_agent_proposal(
    repo: &OpenedRepository,
    b: &VerifiedRepositoryBinding,
    command: AgentProposalCommand,
) -> Result<AgentProposalOutcome> {
    let db = Connection::open_with_flags(
        repo._lock.database(),
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NOFOLLOW
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.busy_timeout(Duration::from_millis(250))?;
    db.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;",
    )?;
    db.execute_batch(AGENT_PROPOSALS_SCHEMA)?;
    match command {
        AgentProposalCommand::Prepare {
            integration_id,
            project,
            draft,
        } => {
            if draft.evidence == Evidence::UserConfirmed
                || draft.title.trim().is_empty()
                || draft.content.trim().is_empty()
            {
                return Err(Invalid);
            }
            if let Some(project) = project.as_deref() {
                safe(project)?;
            }
            // Idempotent deduplication: if this integration already has an
            // identical pending proposal for the same owner and project,
            // return its existing token instead of cluttering the inbox.
            let norm_title = draft.title.trim().to_ascii_lowercase();
            let norm_summary = draft.summary.trim().to_ascii_lowercase();
            let norm_content = draft.content.trim();
            let mut existing_stmt = db.prepare(&format!(
                "SELECT {AGENT_PROPOSAL_COLUMNS} FROM agent_proposals \
                 WHERE owner_user_id = ?1 AND integration_id = ?2 AND status = 'pending' \
                 ORDER BY created_at, token"
            ))?;
            let existing_rows = existing_stmt.query_map(
                params![b.owner_user_id(), &integration_id],
                stored_agent_proposal,
            )?;
            for row in existing_rows {
                let existing = row.map_err(agent_proposal_error)?;
                if existing.project == project
                    && existing.draft.knowledge_type == draft.knowledge_type
                    && existing.draft.title.trim().to_ascii_lowercase() == norm_title
                    && existing.draft.summary.trim().to_ascii_lowercase() == norm_summary
                    && existing.draft.content.trim() == norm_content
                {
                    return Ok(AgentProposalOutcome::Prepared(existing.token));
                }
            }
            let token = new_uuid7();
            let draft_json = serde_json::json!({ "project": project, "draft": draft }).to_string();
            db.execute(
                "INSERT INTO agent_proposals(token, integration_id, owner_user_id, draft_json, created_at, status) \
                 VALUES (?1, ?2, ?3, ?4, ?5, 'pending')",
                params![token, integration_id, b.owner_user_id(), draft_json, now_rfc3339()],
            )?;
            Ok(AgentProposalOutcome::Prepared(token))
        }
        AgentProposalCommand::ListPending {
            owner_user_id,
            integration_id,
        } => {
            if owner_user_id != b.owner_user_id() {
                return Err(Denied);
            }
            let sql = format!(
                "SELECT {AGENT_PROPOSAL_COLUMNS} FROM agent_proposals \
                 WHERE owner_user_id = ?1 AND status = 'pending' \
                 AND (?2 IS NULL OR integration_id = ?2) ORDER BY created_at, token"
            );
            let mut statement = db.prepare(&sql)?;
            let rows = statement.query_map(
                params![owner_user_id, integration_id],
                stored_agent_proposal,
            )?;
            let mut listed = Vec::new();
            for row in rows {
                listed.push(row.map_err(agent_proposal_error)?);
            }
            Ok(AgentProposalOutcome::Listed(listed))
        }
        AgentProposalCommand::Adopt {
            token,
            owner_user_id,
        } => {
            let stored = load_agent_proposal(&db, &token)?.ok_or(Missing)?;
            if stored.owner_user_id != owner_user_id || stored.owner_user_id != b.owner_user_id() {
                return Err(Denied);
            }
            if stored.status != "pending" {
                return Err(Conflict);
            }
            let updated = db.execute(
                "UPDATE agent_proposals SET status = 'adopted' WHERE token = ?1 AND status = 'pending'",
                [&token],
            )?;
            if updated != 1 {
                return Err(Conflict);
            }
            let mut adopted = stored;
            adopted.status = "adopted".to_owned();
            Ok(AgentProposalOutcome::Adopted(Box::new(adopted)))
        }
        AgentProposalCommand::RevertAdopted {
            token,
            owner_user_id,
        } => {
            let stored = load_agent_proposal(&db, &token)?.ok_or(Missing)?;
            if stored.owner_user_id != owner_user_id || stored.owner_user_id != b.owner_user_id() {
                return Err(Denied);
            }
            if stored.status != "adopted" {
                return Err(Conflict);
            }
            let updated = db.execute(
                "UPDATE agent_proposals SET status = 'pending' \
                 WHERE token = ?1 AND status = 'adopted' AND owner_user_id = ?2",
                params![token, owner_user_id],
            )?;
            if updated != 1 {
                return Err(Conflict);
            }
            Ok(AgentProposalOutcome::Reverted(token))
        }
        AgentProposalCommand::Discard {
            token,
            owner_user_id,
            integration_id,
        } => {
            let stored = load_agent_proposal(&db, &token)?.ok_or(Missing)?;
            if stored.owner_user_id != owner_user_id || stored.owner_user_id != b.owner_user_id() {
                return Err(Denied);
            }
            if integration_id.as_deref().is_some()
                && integration_id.as_deref() != Some(stored.integration_id.as_str())
            {
                return Err(Denied);
            }
            if stored.status != "pending" {
                return Err(Conflict);
            }
            let updated = db.execute(
                "UPDATE agent_proposals SET status = 'discarded' WHERE token = ?1 AND status = 'pending'",
                [&token],
            )?;
            if updated != 1 {
                return Err(Conflict);
            }
            Ok(AgentProposalOutcome::Discarded(token))
        }
    }
}

#[cfg(test)]
#[path = "personal_tests.rs"]
mod tests;
