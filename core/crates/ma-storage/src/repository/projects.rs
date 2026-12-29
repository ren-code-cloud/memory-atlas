//! Stable project identity and explicit workspace mapping overlay (MA-DAILY-05).
//!
//! Stored as optional STRICT tables in the per-repository operational SQLite
//! database so historical repositories remain 100% compatible without
//! altering the v2 foundation schema or canonical Markdown files.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use ma_identity::VerifiedRepositoryBinding;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};

use super::opening::OpenedRepository;
use super::personal::{Error, Result};

const PROJECTS_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS projects(
    project_id TEXT PRIMARY KEY NOT NULL,
    display_name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    shared_scope INTEGER NOT NULL DEFAULT 0 CHECK(shared_scope IN (0, 1)),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS project_workspace_mappings(
    canonical_path TEXT PRIMARY KEY NOT NULL,
    project_id TEXT NOT NULL REFERENCES projects(project_id) ON DELETE CASCADE,
    created_at TEXT NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS idx_project_workspace_mappings_project
    ON project_workspace_mappings(project_id);
";

/// One project view returned to the authenticated owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRecord {
    pub project_id: String,
    pub display_name: String,
    pub description: String,
    pub shared_scope: bool,
    pub workspace_paths: Vec<String>,
    pub memory_count: usize,
    /// `true` when explicitly registered in `projects`; `false` when discovered
    /// solely from historical canonical memories (read-compatible).
    pub registered: bool,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
}

/// Input to create a stable project or update its non-identity metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectUpsert {
    pub project_id: String,
    pub display_name: String,
    pub description: String,
    pub shared_scope: bool,
}

/// Result of resolving a workspace path against explicit project mappings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceMappingResolution {
    Mapped {
        project_id: String,
        canonical_path: String,
        shared_scope: bool,
    },
    Unmapped,
    Ambiguous {
        candidates: Vec<String>,
    },
}

pub(super) enum ProjectCommand {
    List,
    Upsert(ProjectUpsert),
    BindWorkspace {
        project_id: String,
        workspace_path: String,
    },
    UnbindWorkspace {
        project_id: String,
        workspace_path: String,
    },
    ResolveWorkspace {
        workspace_path: String,
    },
}

pub(super) enum ProjectOutcome {
    Listed(Vec<ProjectRecord>),
    One(Box<ProjectRecord>),
    Resolved(WorkspaceMappingResolution),
}

fn now_rfc3339() -> String {
    crate::now_rfc3339()
}

fn validate_project_id(project_id: &str) -> Result<String> {
    let trimmed = project_id.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(Error::Invalid);
    }
    crate::validate_id(trimmed).map_err(|_| Error::Invalid)?;
    Ok(trimmed.to_owned())
}

/// Normalizes an explicit workspace path deterministically to prevent
/// separator, trailing-slash, or Windows drive-letter casing collisions.
/// Rejects empty paths, control characters, and `..` traversal segments.
pub fn normalize_workspace_path(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 1024
        || trimmed.chars().any(|c| c.is_control() || c == '\0')
    {
        return Err(Error::Invalid);
    }
    let slashed = trimmed.replace('\\', "/");
    let mut collapsed = String::with_capacity(slashed.len());
    let mut prev_slash = false;
    for ch in slashed.chars() {
        if ch == '/' {
            if !prev_slash {
                collapsed.push('/');
            }
            prev_slash = true;
        } else {
            collapsed.push(ch);
            prev_slash = false;
        }
    }
    // Trim trailing slash unless root "/" or Windows drive root "c:/".
    let mut normalized = collapsed;
    while normalized.len() > 1 && normalized.ends_with('/') {
        let bytes = normalized.as_bytes();
        if bytes.len() == 3 && bytes[1] == b':' && bytes[2] == b'/' {
            break;
        }
        normalized.pop();
    }
    // Normalize Windows drive letter to lowercase (e.g. "C:/repo" -> "c:/repo").
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        normalized.replace_range(0..1, &drive.to_string());
    }
    // Reject relative traversal segments.
    for segment in normalized.split('/') {
        if segment == ".." {
            return Err(Error::Invalid);
        }
    }
    // Must be an absolute POSIX or Windows path.
    let b = normalized.as_bytes();
    let is_abs = b.first() == Some(&b'/')
        || (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/');
    if !is_abs {
        return Err(Error::Invalid);
    }
    Ok(normalized)
}

fn paths_overlap(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let a_prefix = if a.ends_with('/') {
        a.to_owned()
    } else {
        format!("{a}/")
    };
    let b_prefix = if b.ends_with('/') {
        b.to_owned()
    } else {
        format!("{b}/")
    };
    b.starts_with(&a_prefix) || a.starts_with(&b_prefix)
}

fn active_memory_counts_by_project(
    repo: &OpenedRepository,
    binding: &VerifiedRepositoryBinding,
    db: &Connection,
) -> Result<BTreeMap<String, usize>> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let table_exists: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='personal_revisions')",
            [],
            |row| row.get(0),
        )
        .unwrap_or(false);
    if !table_exists {
        return Ok(counts);
    }
    let mut stmt =
        db.prepare("SELECT memory FROM personal_revisions GROUP BY memory ORDER BY memory")?;
    let memory_ids: Vec<String> = stmt
        .query_map([], |row| row.get(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    for memory_id in memory_ids {
        if let Ok(doc) = super::personal::load_document(repo, binding, db, &memory_id, None) {
            if super::personal::status(&doc.metadata.base) == "active" {
                if let Some(project_id) = doc.metadata.base.project_id {
                    *counts.entry(project_id).or_insert(0) += 1;
                }
            }
        }
    }
    Ok(counts)
}

fn load_all_projects(
    repo: &OpenedRepository,
    binding: &VerifiedRepositoryBinding,
    db: &Connection,
) -> Result<Vec<ProjectRecord>> {
    let memory_counts = active_memory_counts_by_project(repo, binding, db)?;
    let mut workspace_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    {
        let mut stmt = db.prepare(
            "SELECT project_id, canonical_path FROM project_workspace_mappings ORDER BY canonical_path",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (pid, path) = row?;
            workspace_map.entry(pid).or_default().push(path);
        }
    }

    let mut records: BTreeMap<String, ProjectRecord> = BTreeMap::new();
    {
        let mut stmt = db.prepare(
            "SELECT project_id, display_name, description, shared_scope, created_at, updated_at \
             FROM projects ORDER BY project_id",
        )?;
        let rows = stmt.query_map([], |row| {
            let pid: String = row.get(0)?;
            let shared: i64 = row.get(3)?;
            Ok(ProjectRecord {
                project_id: pid,
                display_name: row.get(1)?,
                description: row.get(2)?,
                shared_scope: shared != 0,
                workspace_paths: Vec::new(),
                memory_count: 0,
                registered: true,
                created_at: Some(row.get(4)?),
                updated_at: Some(row.get(5)?),
            })
        })?;
        for row in rows {
            let mut rec = row?;
            rec.workspace_paths = workspace_map.remove(&rec.project_id).unwrap_or_default();
            rec.memory_count = *memory_counts.get(&rec.project_id).unwrap_or(&0);
            records.insert(rec.project_id.clone(), rec);
        }
    }

    // Preserve historical compatibility: surface any project_id referenced by
    // canonical memories even if never explicitly registered in `projects`.
    for (project_id, count) in memory_counts {
        records
            .entry(project_id.clone())
            .or_insert_with(|| ProjectRecord {
                project_id: project_id.clone(),
                display_name: project_id,
                description: String::new(),
                shared_scope: false,
                workspace_paths: Vec::new(),
                memory_count: count,
                registered: false,
                created_at: None,
                updated_at: None,
            });
    }

    Ok(records.into_values().collect())
}

fn load_one_project(
    repo: &OpenedRepository,
    binding: &VerifiedRepositoryBinding,
    db: &Connection,
    project_id: &str,
) -> Result<ProjectRecord> {
    load_all_projects(repo, binding, db)?
        .into_iter()
        .find(|rec| rec.project_id == project_id)
        .ok_or(Error::Missing)
}

pub(super) fn run_project_command(
    repo: &OpenedRepository,
    binding: &VerifiedRepositoryBinding,
    command: ProjectCommand,
) -> Result<ProjectOutcome> {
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
    db.execute_batch(PROJECTS_SCHEMA)?;

    match command {
        ProjectCommand::List => Ok(ProjectOutcome::Listed(load_all_projects(
            repo, binding, &db,
        )?)),
        ProjectCommand::Upsert(input) => {
            let project_id = validate_project_id(&input.project_id)?;
            let display_name = input.display_name.trim();
            if display_name.is_empty() || display_name.len() > 160 {
                return Err(Error::Invalid);
            }
            let description = input.description.trim();
            if description.len() > 1000 {
                return Err(Error::Invalid);
            }
            let now = now_rfc3339();
            let shared: i64 = if input.shared_scope { 1 } else { 0 };
            db.execute(
                "INSERT INTO projects(project_id, display_name, description, shared_scope, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5) \
                 ON CONFLICT(project_id) DO UPDATE SET \
                   display_name = excluded.display_name, \
                   description = excluded.description, \
                   shared_scope = excluded.shared_scope, \
                   updated_at = excluded.updated_at",
                params![project_id, display_name, description, shared, now],
            )?;
            let rec = load_one_project(repo, binding, &db, &project_id)?;
            Ok(ProjectOutcome::One(Box::new(rec)))
        }
        ProjectCommand::BindWorkspace {
            project_id,
            workspace_path,
        } => {
            let project_id = validate_project_id(&project_id)?;
            let canonical_path = normalize_workspace_path(&workspace_path)?;
            let exists: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM projects WHERE project_id = ?1)",
                [&project_id],
                |row| row.get(0),
            )?;
            if !exists {
                return Err(Error::Missing);
            }
            // Check exact and nested path collisions with OTHER projects.
            let mut stmt =
                db.prepare("SELECT canonical_path, project_id FROM project_workspace_mappings")?;
            let existing: Vec<(String, String)> = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            drop(stmt);
            for (mapped_path, mapped_project) in &existing {
                if mapped_path == &canonical_path && mapped_project == &project_id {
                    // Idempotent re-bind to the same project.
                    let rec = load_one_project(repo, binding, &db, &project_id)?;
                    return Ok(ProjectOutcome::One(Box::new(rec)));
                }
                if mapped_project != &project_id && paths_overlap(mapped_path, &canonical_path) {
                    return Err(Error::Conflict);
                }
            }
            db.execute(
                "INSERT INTO project_workspace_mappings(canonical_path, project_id, created_at) \
                 VALUES (?1, ?2, ?3)",
                params![canonical_path, project_id, now_rfc3339()],
            )?;
            let rec = load_one_project(repo, binding, &db, &project_id)?;
            Ok(ProjectOutcome::One(Box::new(rec)))
        }
        ProjectCommand::UnbindWorkspace {
            project_id,
            workspace_path,
        } => {
            let project_id = validate_project_id(&project_id)?;
            let canonical_path = normalize_workspace_path(&workspace_path)?;
            let deleted = db.execute(
                "DELETE FROM project_workspace_mappings WHERE canonical_path = ?1 AND project_id = ?2",
                params![canonical_path, project_id],
            )?;
            if deleted == 0 {
                return Err(Error::Missing);
            }
            let rec = load_one_project(repo, binding, &db, &project_id)?;
            Ok(ProjectOutcome::One(Box::new(rec)))
        }
        ProjectCommand::ResolveWorkspace { workspace_path } => {
            let canonical_path = normalize_workspace_path(&workspace_path)?;
            // 1. Exact match first.
            let exact: Option<(String, String, i64)> = db
                .query_row(
                    "SELECT m.project_id, m.canonical_path, p.shared_scope \
                     FROM project_workspace_mappings m \
                     JOIN projects p ON p.project_id = m.project_id \
                     WHERE m.canonical_path = ?1",
                    [&canonical_path],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            if let Some((project_id, matched_path, shared)) = exact {
                return Ok(ProjectOutcome::Resolved(
                    WorkspaceMappingResolution::Mapped {
                        project_id,
                        canonical_path: matched_path,
                        shared_scope: shared != 0,
                    },
                ));
            }
            // 2. Check ancestor mappings; fail closed if multiple distinct projects match.
            let mut stmt = db.prepare(
                "SELECT m.project_id, m.canonical_path, p.shared_scope \
                 FROM project_workspace_mappings m \
                 JOIN projects p ON p.project_id = m.project_id",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })?;
            let mut matches: Vec<(String, String, bool)> = Vec::new();
            let mut project_ids: BTreeSet<String> = BTreeSet::new();
            for row in rows {
                let (pid, mapped_path, shared) = row?;
                let prefix = if mapped_path.ends_with('/') {
                    mapped_path.clone()
                } else {
                    format!("{mapped_path}/")
                };
                if canonical_path.starts_with(&prefix) {
                    project_ids.insert(pid.clone());
                    matches.push((pid, mapped_path, shared != 0));
                }
            }
            if project_ids.is_empty() {
                Ok(ProjectOutcome::Resolved(
                    WorkspaceMappingResolution::Unmapped,
                ))
            } else if project_ids.len() > 1 {
                Ok(ProjectOutcome::Resolved(
                    WorkspaceMappingResolution::Ambiguous {
                        candidates: project_ids.into_iter().collect(),
                    },
                ))
            } else {
                // Single unique owning project; pick the deepest matching path.
                matches.sort_by_key(|(_, p, _)| std::cmp::Reverse(p.len()));
                let (project_id, matched_path, shared_scope) = matches.remove(0);
                Ok(ProjectOutcome::Resolved(
                    WorkspaceMappingResolution::Mapped {
                        project_id,
                        canonical_path: matched_path,
                        shared_scope,
                    },
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_schema_and_upsert_sql_execute_cleanly() {
        let db = Connection::open_in_memory().expect("in-memory db");
        db.execute_batch(
            "PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;",
        )
        .expect("pragmas");
        db.execute_batch(PROJECTS_SCHEMA).expect("schema");
        let now = now_rfc3339();
        db.execute(
            "INSERT INTO projects(project_id, display_name, description, shared_scope, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?5) \
             ON CONFLICT(project_id) DO UPDATE SET \
               display_name = excluded.display_name, \
               description = excluded.description, \
               shared_scope = excluded.shared_scope, \
               updated_at = excluded.updated_at",
            params!["proj-alpha", "Project Alpha", "desc", 0i64, now],
        )
        .expect("upsert");
    }
}
