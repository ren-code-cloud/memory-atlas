use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::error::StorageError;
use crate::markdown::MarkdownRepository;
use crate::model::{computed_hash, MemoryRecord};
use crate::operational::OperationalStore;

/// One valid scanned memory file.
#[derive(Debug, Clone, PartialEq)]
pub struct ScannedMemory {
    pub memory_id: String,
    pub workspace_id: String,
    pub project_id: Option<String>,
    pub path: PathBuf,
    pub content_hash_stored: String,
    pub content_hash_computed: String,
}

/// One file that could not be parsed or validated.
#[derive(Debug, Clone, PartialEq)]
pub struct ScanProblem {
    pub path: PathBuf,
    pub kind: String,
    pub message: String,
}

/// Result of walking the repository, optionally reconciled with the
/// operational registry.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ScanReport {
    pub valid: Vec<ScannedMemory>,
    pub invalid: Vec<ScanProblem>,
    pub duplicate_ids: Vec<String>,
    pub hash_mismatches: Vec<String>,
    pub unexpected_files: Vec<PathBuf>,
    pub missing_memory_ids: Vec<String>,
    pub changed_vs_registry: Vec<String>,
}

/// Walk `workspaces/**/*.md` under `root` and parse every file.
///
/// Hidden path segments (starting with `.`, which covers `.state` and
/// `.staging`) and `*.tmp-*` temporary files are ignored. This function is
/// pure filesystem work; it never writes.
pub fn scan_repository(root: &Path) -> ScanReport {
    let repo = MarkdownRepository::new(root);
    let mut report = ScanReport::default();
    let workspaces = root.join("workspaces");
    if !workspaces.is_dir() {
        return report;
    }
    let mut paths = Vec::new();
    collect_md_files(&workspaces, &mut paths);
    paths.sort();

    let mut counts: HashMap<String, usize> = HashMap::new();
    for path in &paths {
        match repo.parse_file(path) {
            Ok(record) => {
                let computed = recompute(&record);
                let stored = record.frontmatter.content_hash.clone();
                if stored != computed
                    && !report
                        .hash_mismatches
                        .contains(&record.frontmatter.memory_id)
                {
                    report
                        .hash_mismatches
                        .push(record.frontmatter.memory_id.clone());
                }
                *counts
                    .entry(record.frontmatter.memory_id.clone())
                    .or_insert(0) += 1;
                report.valid.push(ScannedMemory {
                    memory_id: record.frontmatter.memory_id.clone(),
                    workspace_id: record.frontmatter.workspace_id.clone(),
                    project_id: record.frontmatter.project_id.clone(),
                    path: path.clone(),
                    content_hash_stored: stored,
                    content_hash_computed: computed,
                });
            }
            Err(e) => {
                report.invalid.push(ScanProblem {
                    path: path.clone(),
                    kind: e.kind().to_owned(),
                    message: e.to_string(),
                });
            }
        }
    }
    let mut duplicates: Vec<String> = counts
        .into_iter()
        .filter(|(_, n)| *n > 1)
        .map(|(id, _)| id)
        .collect();
    duplicates.sort();
    report.duplicate_ids = duplicates;
    report
}

/// Scan and reconcile against the registry in `store`.
///
/// - `missing_memory_ids`: registry `active` ids with no valid scanned file
///   at the registered canonical path.
/// - `unexpected_files`: valid scanned files whose memory is not registered
///   as `active` or `committing`, or whose path differs from the registry.
/// - `changed_vs_registry`: scanned computed hash differs from the registry
///   hash for the same memory id.
pub fn scan_and_reconcile(root: &Path, store: &OperationalStore) -> ScanReport {
    let mut report = scan_repository(root);
    let registry = match store.list_registry() {
        Ok(rows) => rows,
        Err(_) => return report,
    };
    let repo_root = root.to_path_buf();

    for row in registry.iter().filter(|r| r.state == "active") {
        let expected_path = repo_root.join(&row.file_ref);
        let found = report
            .valid
            .iter()
            .any(|s| s.memory_id == row.memory_id && s.path == expected_path);
        if !found {
            report.missing_memory_ids.push(row.memory_id.clone());
        }
    }

    for scanned in report.valid.iter() {
        let registered = registry.iter().find(|r| {
            (r.state == "active" || r.state == "committing") && r.memory_id == scanned.memory_id
        });
        match registered {
            None => report.unexpected_files.push(scanned.path.clone()),
            Some(row) => {
                let expected_path = repo_root.join(&row.file_ref);
                if scanned.path != expected_path {
                    report.unexpected_files.push(scanned.path.clone());
                }
                if scanned.content_hash_computed != row.content_hash
                    && !report.changed_vs_registry.contains(&scanned.memory_id)
                {
                    report.changed_vs_registry.push(scanned.memory_id.clone());
                }
            }
        }
    }
    report.missing_memory_ids.sort();
    report.changed_vs_registry.sort();
    report.unexpected_files.sort();
    report
}

fn recompute(record: &MemoryRecord) -> String {
    computed_hash(record)
}

fn collect_md_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.path());
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        if name.contains(".tmp-") {
            continue;
        }
        if path.is_dir() {
            collect_md_files(&path, out);
        } else if path.extension().map(|e| e == "md").unwrap_or(false) {
            out.push(path);
        }
    }
}

/// Re-export helper so callers can parse one file through the scanner
/// module's repository handle without constructing a repository.
pub fn parse_scanned_file(root: &Path, path: &Path) -> Result<MemoryRecord, StorageError> {
    MarkdownRepository::new(root).parse_file(path)
}
