use std::io::Write;
use std::path::{Path, PathBuf};

use crate::error::StorageError;
use crate::ids::{random_hex, validate_id};
#[cfg(test)]
use crate::model::{compute_and_set_hash, now_rfc3339, Lifecycle};
use crate::model::{
    computed_hash, Frontmatter, MemoryRecord, Scope, HASH_ALGORITHM, SCHEMA_VERSION,
};

/// Canonical Markdown repository rooted at one directory.
///
/// Layout under the root:
///
/// - `workspaces/<workspaceId>/memories/` for workspace scope
/// - `workspaces/<workspaceId>/projects/<projectId>/memories/` for project scope
/// - `.state/locks/` for the writer lock
///
/// Frontmatter is JSON inside `---` fences. JSON is valid YAML 1.2, and
/// using JSON avoids a second parser and keeps serialization deterministic.
pub struct MarkdownRepository {
    root: PathBuf,
}

impl MarkdownRepository {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Create the top-level layout (`workspaces/` and `.state/locks/`).
    /// Per-workspace memory directories are created on write.
    pub(crate) fn ensure_layout(&self) -> Result<(), StorageError> {
        std::fs::create_dir_all(self.root.join("workspaces"))?;
        std::fs::create_dir_all(self.root.join(".state").join("locks"))?;
        Ok(())
    }

    /// Directory holding canonical files for a workspace/project pair.
    pub fn memory_dir(
        &self,
        workspace_id: &str,
        project_id: Option<&str>,
    ) -> Result<PathBuf, StorageError> {
        validate_id(workspace_id)?;
        match project_id {
            Some(p) => {
                validate_id(p)?;
                Ok(self
                    .root
                    .join("workspaces")
                    .join(workspace_id)
                    .join("projects")
                    .join(p)
                    .join("memories"))
            }
            None => Ok(self
                .root
                .join("workspaces")
                .join(workspace_id)
                .join("memories")),
        }
    }

    /// Canonical path for one memory. All identifiers are validated.
    pub fn path_for(
        &self,
        workspace_id: &str,
        project_id: Option<&str>,
        memory_id: &str,
    ) -> Result<PathBuf, StorageError> {
        validate_id(memory_id)?;
        Ok(self
            .memory_dir(workspace_id, project_id)?
            .join(format!("{memory_id}.md")))
    }

    /// Repository-relative reference such as
    /// `workspaces/<ws>/memories/<id>.md`, with `/` separators.
    pub fn relative_ref(&self, path: &Path) -> String {
        match path.strip_prefix(&self.root) {
            Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
            Err(_) => path.to_string_lossy().replace('\\', "/"),
        }
    }

    fn validate_frontmatter(&self, fm: &Frontmatter) -> Result<(), StorageError> {
        validate_id(&fm.memory_id)?;
        validate_id(&fm.workspace_id)?;
        if let Some(p) = &fm.project_id {
            validate_id(p)?;
        }
        match fm.scope {
            Scope::Project => {
                if fm.project_id.is_none() {
                    return Err(StorageError::Validation(
                        "project scope requires projectId".to_owned(),
                    ));
                }
            }
            Scope::Workspace => {
                if fm.project_id.is_some() {
                    return Err(StorageError::Validation(
                        "workspace scope forbids projectId".to_owned(),
                    ));
                }
            }
        }
        if fm.schema_version != SCHEMA_VERSION {
            return Err(StorageError::UnsupportedSchemaVersion(fm.schema_version));
        }
        if fm.hash_algorithm != HASH_ALGORITHM {
            return Err(StorageError::Validation(format!(
                "unsupported hashAlgorithm {:?}, expected {:?}",
                fm.hash_algorithm, HASH_ALGORITHM
            )));
        }
        Ok(())
    }

    /// Create a new canonical memory file atomically.
    ///
    /// Fails with [`StorageError::DuplicateId`] if the target exists. If the
    /// supplied content hash is non-empty it must already match the computed
    /// hash; an empty hash is computed and stored.
    #[cfg(test)]
    pub(crate) fn create(
        &self,
        frontmatter: &Frontmatter,
        content: &str,
    ) -> Result<MemoryRecord, StorageError> {
        let mut record = MemoryRecord {
            frontmatter: frontmatter.clone(),
            content: content.to_owned(),
        };
        self.validate_frontmatter(&record.frontmatter)?;
        let computed = computed_hash(&record);
        if !record.frontmatter.content_hash.is_empty()
            && record.frontmatter.content_hash != computed
        {
            return Err(StorageError::HashMismatch(format!(
                "computed {computed}, supplied {}",
                record.frontmatter.content_hash
            )));
        }
        record.frontmatter.content_hash = computed;
        let path = self.path_for(
            &record.frontmatter.workspace_id,
            record.frontmatter.project_id.as_deref(),
            &record.frontmatter.memory_id,
        )?;
        if path.exists() {
            return Err(StorageError::DuplicateId(
                record.frontmatter.memory_id.clone(),
            ));
        }
        let bytes = serialize(&record)?;
        atomic_write_path(&path, &bytes)?;
        Ok(record)
    }

    /// Read and fully validate one canonical memory.
    ///
    /// Frontmatter identifiers must match the requested path identifiers and
    /// the stored content hash must recompute to the same value.
    pub fn read(
        &self,
        workspace_id: &str,
        project_id: Option<&str>,
        memory_id: &str,
    ) -> Result<MemoryRecord, StorageError> {
        let path = self.path_for(workspace_id, project_id, memory_id)?;
        let record = self.parse_file(&path)?;
        let fm = &record.frontmatter;
        if fm.memory_id != memory_id
            || fm.workspace_id != workspace_id
            || fm.project_id.as_deref() != project_id
        {
            return Err(StorageError::InvalidFrontmatter(format!(
                "frontmatter ids (memory={} workspace={} project={:?}) do not match path ids (memory={memory_id} workspace={workspace_id} project={project_id:?})",
                fm.memory_id, fm.workspace_id, fm.project_id
            )));
        }
        let computed = computed_hash(&record);
        if fm.content_hash != computed {
            return Err(StorageError::HashMismatch(format!(
                "stored {} computed {computed}",
                fm.content_hash
            )));
        }
        Ok(record)
    }

    /// Update a memory with optimistic concurrency.
    ///
    /// The current stored hash must equal `expected_hash`. The stored
    /// revision increments, `previousHash` records the old hash, `updatedAt`
    /// is set to now, and the content hash is recomputed over the new
    /// title, summary, and `content` body.
    #[cfg(test)]
    pub(crate) fn update(
        &self,
        record: &MemoryRecord,
        content: &str,
        expected_hash: &str,
    ) -> Result<MemoryRecord, StorageError> {
        let fm = &record.frontmatter;
        let current = self.read(&fm.workspace_id, fm.project_id.as_deref(), &fm.memory_id)?;
        if current.frontmatter.content_hash != expected_hash {
            return Err(StorageError::HashMismatch(format!(
                "expected {expected_hash}, current {}",
                current.frontmatter.content_hash
            )));
        }
        let mut next = record.clone();
        next.content = content.to_owned();
        next.frontmatter.revision = current.frontmatter.revision + 1;
        next.frontmatter.previous_hash = Some(current.frontmatter.content_hash.clone());
        next.frontmatter.updated_at = now_rfc3339();
        compute_and_set_hash(&mut next);
        self.validate_frontmatter(&next.frontmatter)?;
        let path = self.path_for(
            &next.frontmatter.workspace_id,
            next.frontmatter.project_id.as_deref(),
            &next.frontmatter.memory_id,
        )?;
        atomic_write_path(&path, &serialize(&next)?)?;
        Ok(next)
    }

    /// Archive a memory by rewriting it with lifecycle `archived`.
    #[cfg(test)]
    pub(crate) fn archive(
        &self,
        workspace_id: &str,
        project_id: Option<&str>,
        memory_id: &str,
        expected_hash: &str,
    ) -> Result<MemoryRecord, StorageError> {
        let current = self.read(workspace_id, project_id, memory_id)?;
        let mut next = current.clone();
        next.frontmatter.lifecycle = Lifecycle::Archived;
        let content = current.content.clone();
        self.update(&next, &content, expected_hash)
    }

    /// Hard-delete a canonical file.
    ///
    /// Lifecycle transitions are the normal way to retire a memory. This
    /// removal exists for tests and administrator operations only. Tombstone
    /// flows use the lifecycle field, never this function.
    #[cfg(test)]
    pub(crate) fn remove_canonical(
        &self,
        workspace_id: &str,
        project_id: Option<&str>,
        memory_id: &str,
    ) -> Result<(), StorageError> {
        let path = self.path_for(workspace_id, project_id, memory_id)?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(StorageError::NotFound(memory_id.to_owned()))
            }
            Err(e) => Err(StorageError::Io(e)),
        }
    }

    /// Sorted canonical `*.md` paths under one workspace/project directory.
    pub fn enumerate_paths(
        &self,
        workspace_id: &str,
        project_id: Option<&str>,
    ) -> Result<Vec<PathBuf>, StorageError> {
        let dir = self.memory_dir(workspace_id, project_id)?;
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut paths = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_file() && path.extension().map(|e| e == "md").unwrap_or(false) {
                paths.push(path);
            }
        }
        paths.sort();
        Ok(paths)
    }

    /// Parse one memory file without path-identifier or hash checks.
    /// Schema version is still enforced.
    pub fn parse_file(&self, path: &Path) -> Result<MemoryRecord, StorageError> {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(StorageError::NotFound(path.to_string_lossy().into_owned()))
            }
            Err(e) => return Err(StorageError::Io(e)),
        };
        let record = parse(&bytes)?;
        self.validate_frontmatter(&record.frontmatter)?;
        Ok(record)
    }
}

/// Serialize a record as JSON frontmatter inside `---` fences, followed by
/// the body content verbatim.
pub fn serialize(record: &MemoryRecord) -> Result<Vec<u8>, StorageError> {
    let json = serde_json::to_string_pretty(&record.frontmatter)?;
    Ok(format!("---\n{json}\n---\n{}", record.content).into_bytes())
}

/// Parse bytes in the serialize format. The body is everything after the
/// closing fence line's newline, verbatim (no trimming).
pub fn parse(bytes: &[u8]) -> Result<MemoryRecord, StorageError> {
    let text = String::from_utf8(bytes.to_vec())
        .map_err(|e| StorageError::InvalidFrontmatter(format!("file is not valid UTF-8: {e}")))?;
    let mut offset = 0usize;
    let mut opening_found = false;
    let mut json_start = 0usize;
    let mut json_end: Option<usize> = None;
    let mut content_start: Option<usize> = None;
    for segment in text.split_inclusive('\n') {
        let line_end = offset + segment.len();
        let trimmed = segment.trim_end_matches(['\n', '\r']);
        if !opening_found {
            if trimmed != "---" {
                return Err(StorageError::InvalidFrontmatter(
                    "missing opening --- fence".to_owned(),
                ));
            }
            opening_found = true;
            json_start = line_end;
        } else if trimmed == "---" {
            json_end = Some(offset);
            content_start = Some(line_end);
            break;
        }
        offset = line_end;
    }
    let (json_end, content_start) = match (json_end, content_start) {
        (Some(a), Some(b)) => (a, b),
        _ => {
            return Err(StorageError::InvalidFrontmatter(
                "missing closing --- fence".to_owned(),
            ))
        }
    };
    let json_text = &text[json_start..json_end];
    let frontmatter: Frontmatter = serde_json::from_str(json_text)?;
    if frontmatter.schema_version != SCHEMA_VERSION {
        return Err(StorageError::UnsupportedSchemaVersion(
            frontmatter.schema_version,
        ));
    }
    Ok(MemoryRecord {
        frontmatter,
        content: text[content_start..].to_owned(),
    })
}

/// Atomically write `bytes` to `path`.
///
/// Writes a temporary file in the same directory, flushes and syncs it,
/// renames it over the destination, then syncs the parent directory on
/// Unix. On any error the temporary file is removed and the destination is
/// never left partially written.
pub(crate) fn atomic_write_path(path: &Path, bytes: &[u8]) -> Result<(), StorageError> {
    let parent = path.parent().ok_or_else(|| {
        StorageError::Validation(format!("path has no parent: {}", path.display()))
    })?;
    std::fs::create_dir_all(parent)?;
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_owned());
    let tmp_path = parent.join(format!(".{file_name}.tmp-{}", random_hex()));
    let write_result = (|| -> Result<(), StorageError> {
        let mut file = std::fs::File::create(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp_path, path)?;
        sync_dir(parent);
        Ok(())
    })();
    if write_result.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    write_result
}

/// Sync a directory so a rename inside it is durable. Unix only; a no-op
/// elsewhere.
pub(crate) fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    {
        if let Ok(f) = std::fs::File::open(dir) {
            let _ = f.sync_all();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
}
