//! Private personal Markdown v2. A review is a proposal, never permission.
//! Present its candidate via the approval service, obtain an explicit owner
//! decision and submit the resulting operation ID with the original review.
use super::{
    opening::OpenedRepository,
    paths::{verified_chain, Expected},
};
use crate::{
    canonical_content_hash, new_memory_id, new_uuid7, now_rfc3339, validate_id, Frontmatter,
    Lifecycle, MarkdownRepository, Provenance, Relationship, Scope,
};
use ma_identity::{
    approval_store::{Candidate, Choice, Command, Outcome},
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
};

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Error {
    Denied,
    Invalid,
    Missing,
    Conflict,
    Unavailable,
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

#[derive(Clone, Default)]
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
}
pub enum Response {
    Prepared(Box<Review>),
    Document(Box<Document>),
    Saved { memory: String, revision: i64 },
}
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
    fn hash(&self) -> String {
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
    interrupt: bool,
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
fn status(b: &Frontmatter) -> &'static str {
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
            || !matches!(
                b.importance.as_str(),
                "critical" | "high" | "medium" | "low"
            )
            || !matches!(
                x.knowledge_type.as_str(),
                "decision"
                    | "requirement"
                    | "constraint"
                    | "problem"
                    | "root_cause"
                    | "solution"
                    | "lesson"
                    | "technical_knowledge"
                    | "unresolved_work"
                    | "convention"
                    | "procedure"
                    | "preference"
                    | "pattern"
                    | "reference"
            )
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
    fn links(&self, db: &Connection, d: &Document) -> Result<()> {
        let b = &d.metadata.base;
        let mut seen = HashSet::new();
        let mut todo = Vec::new();
        for link in &b.relationships {
            let target = &link.target_memory_id;
            if target == &b.memory_id
                || !seen.insert((&link.kind, target))
                || !matches!(
                    link.kind.as_str(),
                    "part_of"
                        | "related_to"
                        | "depends_on"
                        | "caused_by"
                        | "solved_by"
                        | "supersedes"
                        | "contradicts"
                        | "similar_to"
                        | "references"
                        | "continued_from"
                )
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
        let proof = proof.ok_or(Denied)?;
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
pub(super) fn run(
    repo: &OpenedRepository,
    b: &VerifiedRepositoryBinding,
    a: &PasswordAuthority,
    s: &SessionSecret,
    cmd: Request,
) -> Result<Response> {
    let store = Store {
        repo,
        b,
        md: MarkdownRepository::new(repo._lock.repository_root()),
    };
    let lease = &repo._lock._guard;
    let proof = match &cmd {
        Request::Publish { operation, .. } | Request::Resume { operation } => {
            safe(operation)?;
            match lease.execute(
                a,
                s,
                b,
                store.ws(),
                Command::Recover {
                    operation: operation.clone(),
                    transition: RecoveryTransition::CompleteCommittedPublication,
                },
            ) {
                Ok(Outcome::Recovery(p)) => Some(p),
                _ => None,
            }
        }
        _ => None,
    };
    lease
        .with_live_owner(a, s, b, || {
            let write = matches!(cmd, Request::Publish { .. } | Request::Resume { .. });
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
                    store.save(&mut db, Some(review), &operation, proof)
                }
                Request::Resume { operation } => store.save(&mut db, None, &operation, proof),
            }
        })
        .map_err(|_| Denied)?
}

#[cfg(test)]
#[path = "personal_tests.rs"]
mod tests;
