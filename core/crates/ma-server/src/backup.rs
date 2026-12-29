//! Deployment backup, verification and restore (MA-MVP-D, 06C/06D).
//!
//! A backup is a directory holding copies of one deployment data root plus
//! two bookkeeping files:
//!
//! - `MANIFEST.tsv`: one `path<TAB>bytes<TAB>sha256` line per backed-up
//!   file, sorted by path. Paths are relative to the data root and always
//!   use `/` separators.
//! - `BACKUP-RECEIPT.json`: label, UTC creation time, the manifest hash,
//!   file count, total bytes, a `PASS` verdict and the excluded paths
//!   (shape per the MA-AGENT-05 proposed receipt).
//!
//! Copy rules:
//!
//! - Every `*.sqlite3` database under the data root (the accounts database
//!   and each repository database) is snapshotted through the SQLite online
//!   backup API, so a snapshot is transactionally consistent even while the
//!   server is running. SQLite sidecar files (`-wal`, `-shm`, `-journal`)
//!   are never copied; their contents are already inside the snapshot.
//! - Everything else (canonical Markdown revisions and the other layout
//!   files) is copied as-is after the database snapshots. Revision files
//!   are immutable once published, so a plain copy is exact.
//! - The top-level `vector-index/` tree is excluded entirely. It is a
//!   derived, rebuildable index; the receipt lists it under `excluded`
//!   (excluded because it is rebuildable).
//!
//! Consistency note: each database snapshot is internally consistent, and
//! the file copy runs after the snapshots. A memory published *during* the
//! backup can therefore appear in the canonical tree with its journal row
//! missing from the database snapshot (or the reverse). Stop the
//! server for perfect cross-database consistency; the online path is safe
//! (no torn files) but not atomic across databases.
//!
//! Restore is fail-closed: the destination must be absent or an empty
//! directory, the backup must verify first, and existing destination
//! content is never deleted or overwritten.

use std::collections::BTreeSet;
use std::io::{BufReader, Read};
use std::path::{Component, Path, PathBuf};

use rusqlite::{Connection, DatabaseName, OpenFlags};
use sha2::{Digest, Sha256};

/// Manifest file name inside a backup directory.
pub const MANIFEST_FILENAME: &str = "MANIFEST.tsv";
/// Receipt file name inside a backup directory.
pub const RECEIPT_FILENAME: &str = "BACKUP-RECEIPT.json";
/// Top-level derived index directory that backups exclude.
pub const EXCLUDED_VECTOR_INDEX: &str = "vector-index";

const SQLITE_SUFFIX: &str = ".sqlite3";
const SIDECAR_SUFFIXES: [&str; 3] = ["-wal", "-shm", "-journal"];

/// Recorded outcome of a completed backup, as written to
/// `BACKUP-RECEIPT.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupReceipt {
    pub label: Option<String>,
    pub created_at: String,
    pub manifest_sha256: String,
    pub file_count: u64,
    pub total_bytes: u64,
    pub verdict: String,
    pub excluded: Vec<String>,
}

/// Result of recomputing every manifest entry against the files on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    pub passed: bool,
    pub file_count: u64,
    pub total_bytes: u64,
    pub manifest_sha256: String,
    pub mismatches: Vec<String>,
}

/// Summary of a completed restore.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    pub file_count: u64,
    pub total_bytes: u64,
    pub label: Option<String>,
    pub created_at: String,
}

struct ManifestEntry {
    path: String,
    bytes: u64,
    sha256: String,
}

/// Creates a backup of the deployment at `data_root` in `out`.
///
/// `out` must be absent or an empty directory and must not be inside the
/// data root. On failure the partial output this call created is removed.
pub fn create_backup(
    data_root: &Path,
    out: &Path,
    label: Option<&str>,
) -> Result<BackupReceipt, String> {
    let label = normalize_label(label)?;
    if !data_root.is_dir() {
        return Err(format!(
            "data root is not a directory: {}",
            data_root.display()
        ));
    }
    let accounts_db = data_root.join("accounts.sqlite3");
    if !accounts_db.is_file() {
        return Err(format!(
            "accounts database not found under data root ({}): refusing to back up an uninitialized deployment",
            accounts_db.display()
        ));
    }
    let pre_existing = out.exists();
    if pre_existing {
        if !out.is_dir() {
            return Err(format!(
                "backup output exists and is not a directory: {}",
                out.display()
            ));
        }
        if std::fs::read_dir(out)
            .map_err(|error| format!("could not read backup output {}: {error}", out.display()))?
            .next()
            .is_some()
        {
            return Err(format!(
                "backup output directory is not empty: {}",
                out.display()
            ));
        }
    }
    if path_is_inside(out, data_root) {
        return Err(format!(
            "backup output must not be inside the data root: {}",
            out.display()
        ));
    }

    let entries = collect_backup_files(data_root)?;
    let result = write_backup(data_root, out, &entries, label);
    if result.is_err() {
        let _ = std::fs::remove_dir_all(out);
        if pre_existing {
            let _ = std::fs::create_dir_all(out);
        }
    }
    result
}

fn write_backup(
    data_root: &Path,
    out: &Path,
    entries: &[PathBuf],
    label: Option<String>,
) -> Result<BackupReceipt, String> {
    std::fs::create_dir_all(out)
        .map_err(|error| format!("could not create backup output {}: {error}", out.display()))?;

    // Database snapshots first, then the plain file copy (see the module
    // consistency note).
    for rel in entries.iter().filter(|rel| is_database(rel)) {
        let destination = out.join(rel);
        create_parent_dirs(&destination)?;
        snapshot_database(&data_root.join(rel), &destination)?;
    }
    for rel in entries.iter().filter(|rel| !is_database(rel)) {
        let destination = out.join(rel);
        create_parent_dirs(&destination)?;
        let copied = std::fs::copy(data_root.join(rel), &destination).map_err(|error| {
            format!("could not copy {} into the backup: {error}", rel.display())
        })?;
        let source_bytes = std::fs::metadata(data_root.join(rel))
            .map_err(|error| format!("could not stat {}: {error}", rel.display()))?
            .len();
        if copied != source_bytes {
            return Err(format!(
                "copied size differs from source size for {}",
                rel.display()
            ));
        }
    }

    let mut manifest_entries = Vec::with_capacity(entries.len());
    for rel in entries {
        let destination = out.join(rel);
        let bytes = std::fs::metadata(&destination)
            .map_err(|error| format!("could not stat backed-up {}: {error}", rel.display()))?
            .len();
        manifest_entries.push(ManifestEntry {
            path: relative_key(rel)?,
            bytes,
            sha256: sha256_file(&destination)?,
        });
    }
    manifest_entries.sort_by(|left, right| left.path.cmp(&right.path));

    let mut manifest_text = String::new();
    for entry in &manifest_entries {
        manifest_text.push_str(&format!(
            "{}\t{}\t{}\n",
            entry.path, entry.bytes, entry.sha256
        ));
    }
    let manifest_path = out.join(MANIFEST_FILENAME);
    std::fs::write(&manifest_path, &manifest_text)
        .map_err(|error| format!("could not write {}: {error}", manifest_path.display()))?;
    let manifest_sha256 = sha256_file(&manifest_path)?;
    let total_bytes: u64 = manifest_entries.iter().map(|entry| entry.bytes).sum();

    let receipt = BackupReceipt {
        label,
        created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        manifest_sha256,
        file_count: manifest_entries.len() as u64,
        total_bytes,
        verdict: "PASS".to_owned(),
        excluded: vec![EXCLUDED_VECTOR_INDEX.to_owned()],
    };
    let receipt_text = serde_json::to_string_pretty(&serde_json::json!({
        "label": receipt.label,
        "created_at": receipt.created_at,
        "manifest_sha256": receipt.manifest_sha256,
        "file_count": receipt.file_count,
        "total_bytes": receipt.total_bytes,
        "verdict": receipt.verdict,
        "excluded": receipt.excluded,
    }))
    .map_err(|error| format!("could not serialize backup receipt: {error}"))?;
    let receipt_path = out.join(RECEIPT_FILENAME);
    std::fs::write(&receipt_path, format!("{receipt_text}\n"))
        .map_err(|error| format!("could not write {}: {error}", receipt_path.display()))?;

    Ok(receipt)
}

/// Recomputes every manifest hash and size in `backup_dir`.
///
/// Structural damage (missing or unparsable manifest/receipt) is an `Err`.
/// Content mismatches are reported in the returned report with
/// `passed == false`.
pub fn verify_backup(backup_dir: &Path) -> Result<VerifyReport, String> {
    if !backup_dir.is_dir() {
        return Err(format!(
            "backup directory does not exist: {}",
            backup_dir.display()
        ));
    }
    let manifest_path = backup_dir.join(MANIFEST_FILENAME);
    let manifest_bytes = std::fs::read(&manifest_path)
        .map_err(|error| format!("could not read {}: {error}", manifest_path.display()))?;
    let manifest_sha256 = sha256_bytes(&manifest_bytes);
    let manifest_text = String::from_utf8(manifest_bytes)
        .map_err(|_| format!("{} is not valid UTF-8", manifest_path.display()))?;
    let entries = parse_manifest(&manifest_text)?;
    let receipt = read_receipt(backup_dir)?;

    let mut mismatches = Vec::new();
    if manifest_sha256 != receipt.manifest_sha256 {
        mismatches.push(format!(
            "{MANIFEST_FILENAME}: manifest_sha256 mismatch (receipt {}, recomputed {})",
            receipt.manifest_sha256, manifest_sha256
        ));
    }
    if receipt.verdict != "PASS" {
        mismatches.push(format!(
            "{RECEIPT_FILENAME}: verdict is {:?}, expected \"PASS\"",
            receipt.verdict
        ));
    }
    let total_bytes: u64 = entries.iter().map(|entry| entry.bytes).sum();
    if receipt.file_count != entries.len() as u64 {
        mismatches.push(format!(
            "{RECEIPT_FILENAME}: file_count mismatch (receipt {}, manifest {})",
            receipt.file_count,
            entries.len()
        ));
    }
    if receipt.total_bytes != total_bytes {
        mismatches.push(format!(
            "{RECEIPT_FILENAME}: total_bytes mismatch (receipt {}, manifest {})",
            receipt.total_bytes, total_bytes
        ));
    }

    let mut expected: BTreeSet<String> = BTreeSet::new();
    for entry in &entries {
        expected.insert(entry.path.clone());
        let path = backup_dir.join(&entry.path);
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(_) => {
                mismatches.push(format!("{}: missing", entry.path));
                continue;
            }
        };
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            mismatches.push(format!("{}: not a regular file", entry.path));
            continue;
        }
        if metadata.len() != entry.bytes {
            mismatches.push(format!(
                "{}: size mismatch (manifest {}, actual {})",
                entry.path,
                entry.bytes,
                metadata.len()
            ));
            continue;
        }
        let actual = sha256_file(&path)?;
        if actual != entry.sha256 {
            mismatches.push(format!(
                "{}: sha256 mismatch (manifest {}, actual {})",
                entry.path, entry.sha256, actual
            ));
        }
    }
    for extra in unexpected_files(backup_dir, &expected) {
        mismatches.push(format!("{extra}: unexpected file not in manifest"));
    }

    Ok(VerifyReport {
        passed: mismatches.is_empty(),
        file_count: entries.len() as u64,
        total_bytes,
        manifest_sha256,
        mismatches,
    })
}

/// Restores a verified backup into `dest`.
///
/// `dest` must be absent or an empty directory. The backup is verified
/// before anything is copied, and a failed verification copies nothing.
pub fn restore_backup(backup_dir: &Path, dest: &Path) -> Result<RestoreReport, String> {
    if dest.exists() {
        if !dest.is_dir() {
            return Err(format!(
                "restore destination exists and is not a directory: {}",
                dest.display()
            ));
        }
        if std::fs::read_dir(dest)
            .map_err(|error| {
                format!(
                    "could not read restore destination {}: {error}",
                    dest.display()
                )
            })?
            .next()
            .is_some()
        {
            return Err(format!(
                "restore destination is not empty (refusing to overwrite): {}",
                dest.display()
            ));
        }
    }
    if path_is_inside(dest, backup_dir) || path_is_inside(backup_dir, dest) {
        return Err(format!(
            "restore destination must not overlap the backup directory: {}",
            dest.display()
        ));
    }

    let report = verify_backup(backup_dir)?;
    if !report.passed {
        return Err(format!(
            "backup verification failed with {} mismatch(es); refusing to restore",
            report.mismatches.len()
        ));
    }
    let manifest_text = std::fs::read_to_string(backup_dir.join(MANIFEST_FILENAME))
        .map_err(|error| format!("could not re-read manifest: {error}"))?;
    let entries = parse_manifest(&manifest_text)?;
    let receipt = read_receipt(backup_dir)?;

    std::fs::create_dir_all(dest).map_err(|error| {
        format!(
            "could not create restore destination {}: {error}",
            dest.display()
        )
    })?;
    for entry in &entries {
        let destination = dest.join(&entry.path);
        create_parent_dirs(&destination)?;
        std::fs::copy(backup_dir.join(&entry.path), &destination)
            .map_err(|error| format!("could not copy {} out of the backup: {error}", entry.path))?;
        let metadata = std::fs::metadata(&destination)
            .map_err(|error| format!("could not stat restored {}: {error}", entry.path))?;
        if metadata.len() != entry.bytes {
            return Err(format!(
                "restored size differs from manifest size for {}",
                entry.path
            ));
        }
    }

    Ok(RestoreReport {
        file_count: report.file_count,
        total_bytes: report.total_bytes,
        label: receipt.label,
        created_at: receipt.created_at,
    })
}

fn normalize_label(label: Option<&str>) -> Result<Option<String>, String> {
    match label {
        None => Ok(None),
        Some(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                Err("label must not be empty".to_owned())
            } else {
                Ok(Some(trimmed.to_owned()))
            }
        }
    }
}

/// Collects the relative paths to back up: every regular file under the
/// data root except the top-level `vector-index/` tree, SQLite sidecars of
/// backed-up databases, and links (refused).
fn collect_backup_files(data_root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    collect_into(data_root, Path::new(""), true, &mut files)?;
    let databases: BTreeSet<String> = files
        .iter()
        .filter(|rel| is_database(rel))
        .map(|rel| relative_key(rel))
        .collect::<Result<BTreeSet<String>, String>>()?;
    files.retain(|rel| {
        let key = relative_key(rel).unwrap_or_default();
        !SIDECAR_SUFFIXES.iter().any(|suffix| {
            key.strip_suffix(suffix)
                .is_some_and(|base| databases.contains(base))
        })
    });
    files.sort_by_key(|rel| relative_key(rel).unwrap_or_default());
    Ok(files)
}

fn collect_into(
    root: &Path,
    rel_dir: &Path,
    top_level: bool,
    files: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let mut children: Vec<PathBuf> = Vec::new();
    let read_dir = std::fs::read_dir(root.join(rel_dir))
        .map_err(|error| format!("could not read {}: {error}", root.join(rel_dir).display()))?;
    for entry in read_dir {
        let entry = entry.map_err(|error| format!("could not list {}: {error}", root.display()))?;
        children.push(entry.path());
    }
    children.sort();
    for child in children {
        let name = child
            .file_name()
            .and_then(|value| value.to_str())
            .ok_or_else(|| {
                format!(
                    "non-UTF-8 file name under {}: refusing to back up",
                    child
                        .parent()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default()
                )
            })?
            .to_owned();
        let rel = rel_dir.join(&name);
        if top_level && name == EXCLUDED_VECTOR_INDEX {
            continue;
        }
        let metadata = std::fs::symlink_metadata(&child)
            .map_err(|error| format!("could not stat {}: {error}", child.display()))?;
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            return Err(format!(
                "refusing to back up a symbolic link: {}",
                child.display()
            ));
        }
        if file_type.is_dir() {
            collect_into(root, &rel, false, files)?;
        } else if file_type.is_file() {
            files.push(rel);
        } else {
            return Err(format!(
                "refusing to back up a non-regular file: {}",
                child.display()
            ));
        }
    }
    Ok(())
}

fn unexpected_files(backup_dir: &Path, expected: &BTreeSet<String>) -> Vec<String> {
    let mut found = Vec::new();
    collect_unexpected(backup_dir, Path::new(""), expected, &mut found);
    found
}

fn collect_unexpected(
    root: &Path,
    rel_dir: &Path,
    expected: &BTreeSet<String>,
    found: &mut Vec<String>,
) {
    let Ok(read_dir) = std::fs::read_dir(root.join(rel_dir)) else {
        return;
    };
    for entry in read_dir.flatten() {
        let child = entry.path();
        let Some(name) = child.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        let rel = rel_dir.join(name);
        let Ok(metadata) = std::fs::symlink_metadata(&child) else {
            continue;
        };
        if metadata.file_type().is_dir() && !metadata.file_type().is_symlink() {
            collect_unexpected(root, &rel, expected, found);
        } else if relative_key(&rel).is_ok_and(|key| {
            key != MANIFEST_FILENAME && key != RECEIPT_FILENAME && !expected.contains(&key)
        }) {
            if let Ok(key) = relative_key(&rel) {
                found.push(key);
            }
        }
    }
}

fn is_database(rel: &Path) -> bool {
    rel.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(SQLITE_SUFFIX))
}

/// Snapshots one SQLite database through the online backup API. The
/// destination must not already hold a live database file; callers create
/// a fresh output path.
fn snapshot_database(source: &Path, destination: &Path) -> Result<(), String> {
    let source_connection = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| {
        format!(
            "could not open database {} for backup: {error}",
            source.display()
        )
    })?;
    source_connection
        .backup(DatabaseName::Main, destination, None)
        .map_err(|error| format!("database backup failed for {}: {error}", source.display()))
}

fn parse_manifest(text: &str) -> Result<Vec<ManifestEntry>, String> {
    let mut entries = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for (index, line) in text.lines().enumerate() {
        let line_number = index + 1;
        if line.is_empty() {
            return Err(format!("{MANIFEST_FILENAME} line {line_number} is blank"));
        }
        let mut parts = line.splitn(3, '\t');
        let path = parts.next().unwrap_or_default();
        let bytes: u64 = parts
            .next()
            .and_then(|value| value.parse().ok())
            .ok_or_else(|| {
                format!("{MANIFEST_FILENAME} line {line_number} has no valid byte count")
            })?;
        let sha256 = parts
            .next()
            .ok_or_else(|| format!("{MANIFEST_FILENAME} line {line_number} has no sha256"))?;
        if parts.next().is_some() {
            return Err(format!(
                "{MANIFEST_FILENAME} line {line_number} has extra fields"
            ));
        }
        validate_manifest_path(path, line_number)?;
        if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(format!(
                "{MANIFEST_FILENAME} line {line_number} sha256 is not 64 hex characters"
            ));
        }
        if !seen.insert(path.to_owned()) {
            return Err(format!(
                "{MANIFEST_FILENAME} line {line_number} duplicates {path}"
            ));
        }
        entries.push(ManifestEntry {
            path: path.to_owned(),
            bytes,
            sha256: sha256.to_owned(),
        });
    }
    if entries.windows(2).any(|pair| pair[0].path >= pair[1].path) {
        return Err(format!("{MANIFEST_FILENAME} entries are not sorted"));
    }
    Ok(entries)
}

fn validate_manifest_path(path: &str, line_number: usize) -> Result<(), String> {
    let malformed =
        || format!("{MANIFEST_FILENAME} line {line_number} has an unsafe path {path:?}");
    if path.is_empty()
        || path.contains('\\')
        || path.starts_with('/')
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(malformed());
    }
    Ok(())
}

fn read_receipt(backup_dir: &Path) -> Result<BackupReceipt, String> {
    let path = backup_dir.join(RECEIPT_FILENAME);
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|_| format!("{} is not valid JSON", path.display()))?;
    let string_field = |field: &str| -> Result<String, String> {
        value
            .get(field)
            .and_then(|item| item.as_str())
            .map(str::to_owned)
            .ok_or_else(|| format!("{RECEIPT_FILENAME} field {field} must be a string"))
    };
    let label = match value.get("label") {
        Some(serde_json::Value::Null) | None => None,
        Some(serde_json::Value::String(text)) => Some(text.clone()),
        Some(_) => {
            return Err(format!(
                "{RECEIPT_FILENAME} field label must be a string or null"
            ))
        }
    };
    let excluded = value
        .get("excluded")
        .and_then(|item| item.as_array())
        .ok_or_else(|| format!("{RECEIPT_FILENAME} field excluded must be an array"))?
        .iter()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect::<Vec<String>>();
    if value
        .get("excluded")
        .and_then(|item| item.as_array())
        .is_some_and(|items| items.iter().any(|item| item.as_str().is_none()))
    {
        return Err(format!(
            "{RECEIPT_FILENAME} field excluded must contain only strings"
        ));
    }
    Ok(BackupReceipt {
        label,
        created_at: string_field("created_at")?,
        manifest_sha256: string_field("manifest_sha256")?,
        file_count: value
            .get("file_count")
            .and_then(|item| item.as_u64())
            .ok_or_else(|| format!("{RECEIPT_FILENAME} field file_count must be a number"))?,
        total_bytes: value
            .get("total_bytes")
            .and_then(|item| item.as_u64())
            .ok_or_else(|| format!("{RECEIPT_FILENAME} field total_bytes must be a number"))?,
        verdict: string_field("verdict")?,
        excluded,
    })
}

fn sha256_bytes(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let file = std::fs::File::open(path)
        .map_err(|error| format!("could not open {}: {error}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|error| format!("could not read {}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn relative_key(rel: &Path) -> Result<String, String> {
    let mut parts = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => parts.push(
                part.to_str()
                    .ok_or_else(|| "non-UTF-8 path component in backup".to_owned())?,
            ),
            _ => return Err("path is not a plain relative path".to_owned()),
        }
    }
    Ok(parts.join("/"))
}

fn create_parent_dirs(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
    }
    Ok(())
}

/// Lexical containment check on absolute paths, resolving `.`/`..` and the
/// nearest existing ancestor so symlinked prefixes (for example a
/// temporary directory) compare equal on both sides.
fn path_is_inside(child: &Path, parent: &Path) -> bool {
    let child = resolved_absolute(child);
    let parent = resolved_absolute(parent);
    child != parent && child.starts_with(&parent)
}

fn resolved_absolute(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let (canonical_ancestor, remainder) = {
        let mut ancestor = absolute.clone();
        let mut remainder = PathBuf::new();
        loop {
            if ancestor.exists() {
                break (
                    std::fs::canonicalize(&ancestor).unwrap_or(ancestor.clone()),
                    remainder,
                );
            }
            match (ancestor.parent(), ancestor.file_name()) {
                (Some(parent), Some(name)) => {
                    remainder = PathBuf::from(name).join(remainder);
                    ancestor = parent.to_path_buf();
                }
                _ => break (absolute.clone(), PathBuf::new()),
            }
        }
    };
    normalize_lexically(&canonical_ancestor.join(remainder))
}

fn normalize_lexically(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn create(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let base = std::env::temp_dir().join("ma-backup-tests");
            std::fs::create_dir_all(&base).expect("fixture base");
            for _ in 0..64 {
                let nanos = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|duration| duration.as_nanos())
                    .unwrap_or(0);
                let count = COUNTER.fetch_add(1, Ordering::Relaxed);
                let candidate = base.join(format!(
                    "{label}-{}-{nanos:x}-{count:x}",
                    std::process::id()
                ));
                match std::fs::create_dir(&candidate) {
                    Ok(()) => return Self { path: candidate },
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("create fixture directory: {error}"),
                }
            }
            panic!("could not create a unique fixture directory");
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    const SEEDED_MEMORY: &str = "# Seeded memory\n\nApproval body.\n";
    const REVISION_REL: &str = "repositories/repo-1/memories/mem-1/revisions/1.md";

    /// Builds a minimal deployment: an accounts database with one row, one
    /// repository database with one seeded memory row, the canonical
    /// Markdown revision, plus junk that must be excluded (SQLite sidecars
    /// and the vector index).
    fn fixture_deployment(root: &Path) {
        let accounts = Connection::open(root.join("accounts.sqlite3")).expect("accounts db");
        accounts
            .execute_batch(
                "CREATE TABLE seeded(x TEXT NOT NULL); INSERT INTO seeded VALUES('alpha');",
            )
            .expect("seed accounts");
        drop(accounts);
        std::fs::write(root.join("accounts.sqlite3-wal"), b"stale sidecar").expect("junk wal");

        let state = root.join("repositories/repo-1/.state");
        std::fs::create_dir_all(state.join("locks")).expect("state dirs");
        let repository = Connection::open(state.join("repository.sqlite3")).expect("repository db");
        repository
            .execute_batch(
                "CREATE TABLE memories(title TEXT NOT NULL); \
                 INSERT INTO memories VALUES('Seeded memory');",
            )
            .expect("seed repository");
        drop(repository);
        std::fs::write(state.join("locks/writer.lock"), b"").expect("writer lock");
        std::fs::write(state.join("repository.sqlite3-shm"), b"stale sidecar").expect("junk shm");

        let revision = root.join(REVISION_REL);
        std::fs::create_dir_all(revision.parent().expect("revision parent")).expect("revision dir");
        std::fs::write(&revision, SEEDED_MEMORY).expect("revision file");

        let index_file = root.join("vector-index/index/data.bin");
        std::fs::create_dir_all(index_file.parent().expect("index parent")).expect("index dir");
        std::fs::write(index_file, b"derived vectors").expect("index file");
    }

    fn manifest_paths(backup: &Path) -> Vec<String> {
        let text = std::fs::read_to_string(backup.join(MANIFEST_FILENAME)).expect("manifest");
        text.lines()
            .map(|line| line.split('\t').next().expect("path field").to_owned())
            .collect()
    }

    #[test]
    fn backup_verify_tamper_restore_roundtrip() {
        let fixture = TempDir::create("roundtrip");
        let root = fixture.path().join("deployment");
        std::fs::create_dir_all(&root).expect("deployment root");
        fixture_deployment(&root);
        let backup = fixture.path().join("backup-out");

        let receipt =
            create_backup(&root, &backup, Some("MA-MVP-D-test")).expect("backup succeeds");
        assert_eq!(receipt.label.as_deref(), Some("MA-MVP-D-test"));
        assert_eq!(receipt.verdict, "PASS");
        assert_eq!(receipt.excluded, vec!["vector-index".to_owned()]);
        assert_eq!(
            receipt.file_count, 4,
            "accounts, repository db, lock, revision"
        );
        assert!(
            receipt.created_at.ends_with('Z'),
            "UTC timestamp: {}",
            receipt.created_at
        );

        let paths = manifest_paths(&backup);
        let mut sorted = paths.clone();
        sorted.sort();
        assert_eq!(paths, sorted, "manifest paths are sorted");
        assert_eq!(paths.len() as u64, receipt.file_count);
        assert!(
            !paths.iter().any(|path| path.starts_with("vector-index")),
            "vector index excluded: {paths:?}"
        );
        assert!(
            !paths
                .iter()
                .any(|path| path.ends_with("-wal") || path.ends_with("-shm")),
            "sqlite sidecars excluded: {paths:?}"
        );
        assert!(!backup.join("vector-index").exists());
        assert!(!backup.join("accounts.sqlite3-wal").exists());

        let report = verify_backup(&backup).expect("verify runs");
        assert!(
            report.passed,
            "fresh backup verifies: {:?}",
            report.mismatches
        );
        assert_eq!(report.file_count, receipt.file_count);
        assert_eq!(report.total_bytes, receipt.total_bytes);
        assert_eq!(report.manifest_sha256, receipt.manifest_sha256);

        // Restore the verified backup and read the seeded state back.
        let restored = fixture.path().join("restored");
        let restore = restore_backup(&backup, &restored).expect("restore succeeds");
        assert_eq!(restore.file_count, receipt.file_count);
        assert_eq!(restore.label.as_deref(), Some("MA-MVP-D-test"));
        assert_eq!(
            std::fs::read_to_string(restored.join(REVISION_REL)).expect("restored revision"),
            SEEDED_MEMORY
        );
        let accounts =
            Connection::open(restored.join("accounts.sqlite3")).expect("restored accounts");
        let seeded: String = accounts
            .query_row("SELECT x FROM seeded", [], |row| row.get(0))
            .expect("restored accounts row");
        assert_eq!(seeded, "alpha");
        let repository =
            Connection::open(restored.join("repositories/repo-1/.state/repository.sqlite3"))
                .expect("restored repository db");
        let title: String = repository
            .query_row("SELECT title FROM memories", [], |row| row.get(0))
            .expect("restored memory row");
        assert_eq!(title, "Seeded memory");
        assert!(
            restored
                .join("repositories/repo-1/.state/locks/writer.lock")
                .is_file(),
            "repository writer-lock placeholder restored"
        );
        assert!(!restored.join("vector-index").exists());

        // Tamper one copied file: verification must fail closed and
        // restore must refuse without creating the destination.
        let tampered = backup.join(REVISION_REL);
        let mut content = std::fs::read_to_string(&tampered).expect("revision before tamper");
        content.push('!');
        std::fs::write(&tampered, content).expect("tamper revision");
        let report = verify_backup(&backup).expect("verify runs after tamper");
        assert!(!report.passed, "tampered backup must not verify");
        assert!(
            report
                .mismatches
                .iter()
                .any(|mismatch| mismatch.contains(REVISION_REL)),
            "mismatch names the tampered file: {:?}",
            report.mismatches
        );
        let refused_dest = fixture.path().join("restored-refused");
        assert!(
            restore_backup(&backup, &refused_dest).is_err(),
            "tampered backup restore is refused"
        );
        assert!(!refused_dest.exists(), "refused restore creates nothing");
    }

    #[test]
    fn backup_refuses_bad_inputs() {
        let fixture = TempDir::create("refusals");
        let root = fixture.path().join("deployment");
        std::fs::create_dir_all(&root).expect("deployment root");
        fixture_deployment(&root);

        let inside = root.join("backups/out");
        let error = create_backup(&root, &inside, None).expect_err("inside output refused");
        assert!(error.contains("inside the data root"), "{error}");
        assert!(!inside.exists());

        let nonempty = fixture.path().join("nonempty-out");
        std::fs::create_dir_all(&nonempty).expect("nonempty out");
        std::fs::write(nonempty.join("keep.txt"), b"keep").expect("seed out");
        let error = create_backup(&root, &nonempty, None).expect_err("nonempty output refused");
        assert!(error.contains("not empty"), "{error}");
        assert_eq!(
            std::fs::read(nonempty.join("keep.txt")).expect("pre-existing file kept"),
            b"keep"
        );

        let uninitialized = fixture.path().join("uninitialized");
        std::fs::create_dir_all(&uninitialized).expect("uninitialized root");
        assert!(
            create_backup(&uninitialized, &fixture.path().join("out-x"), None).is_err(),
            "deployment without accounts database refused"
        );
        assert!(
            create_backup(&root, &fixture.path().join("out-y"), Some("  ")).is_err(),
            "blank label refused"
        );
    }

    #[test]
    fn restore_refuses_nonempty_destination_and_verify_detects_missing_file() {
        let fixture = TempDir::create("restore-refusal");
        let root = fixture.path().join("deployment");
        std::fs::create_dir_all(&root).expect("deployment root");
        fixture_deployment(&root);
        let backup = fixture.path().join("backup-out");
        create_backup(&root, &backup, None).expect("backup succeeds");

        let dest = fixture.path().join("occupied");
        std::fs::create_dir_all(&dest).expect("occupied dest");
        std::fs::write(dest.join("keep.txt"), b"keep").expect("seed dest");
        let error = restore_backup(&backup, &dest).expect_err("occupied destination refused");
        assert!(error.contains("not empty"), "{error}");
        assert_eq!(
            std::fs::read(dest.join("keep.txt")).expect("destination content kept"),
            b"keep"
        );

        std::fs::remove_file(backup.join(REVISION_REL)).expect("delete backed-up revision");
        let report = verify_backup(&backup).expect("verify runs after deletion");
        assert!(!report.passed);
        assert!(
            report
                .mismatches
                .iter()
                .any(|mismatch| mismatch.contains("missing")),
            "missing file reported: {:?}",
            report.mismatches
        );
    }
}
