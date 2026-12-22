//! Historical P8 integration coverage that remains expressible through the
//! public safe surface.
//!
//! MA-IMP-02 sealed direct canonical and operational mutations. The migrated
//! behavior tests now live in `src/legacy_behavior_tests.rs` inside the crate.
//! This file keeps lock behavior and scanner behavior, which use public read
//! and pure serialization APIs only.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use ma_storage::lock::WriterGuard;
use ma_storage::markdown::{serialize, MarkdownRepository};
use ma_storage::model::{
    compute_and_set_hash, Frontmatter, Lifecycle, MemoryRecord, Provenance, Scope, HASH_ALGORITHM,
    SCHEMA_VERSION,
};
use ma_storage::scanner::scan_repository;
use ma_storage::StorageError;

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_root(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "ma-storage-test-{}-{tag}-{n}-{nanos}",
        std::process::id()
    ))
}

fn cleanup(path: &Path) {
    let _ = std::fs::remove_dir_all(path);
}

fn sample_frontmatter(
    memory_id: &str,
    workspace_id: &str,
    project_id: Option<&str>,
) -> Frontmatter {
    Frontmatter {
        schema_version: SCHEMA_VERSION,
        memory_id: memory_id.to_owned(),
        workspace_id: workspace_id.to_owned(),
        project_id: project_id.map(str::to_owned),
        scope: if project_id.is_some() {
            Scope::Project
        } else {
            Scope::Workspace
        },
        lifecycle: Lifecycle::Active,
        title: "A title".to_owned(),
        summary: "A summary".to_owned(),
        tags: vec!["tag1".to_owned()],
        feature_ids: vec![],
        importance: "high".to_owned(),
        confidence: 0.9,
        origin: "human".to_owned(),
        created_at: "2026-01-01T00:00:00Z".to_owned(),
        updated_at: "2026-01-01T00:00:00Z".to_owned(),
        revision: 1,
        previous_hash: None,
        content_hash: String::new(),
        hash_algorithm: HASH_ALGORITHM.to_owned(),
        provenance: Provenance {
            proposal_id: "proposal-1".to_owned(),
            decided_by: "decider-1".to_owned(),
            decided_at: "2026-01-01T00:00:00Z".to_owned(),
            source_session_ref: None,
            source_refs: vec![],
        },
        relationships: vec![],
        embedding_ref: None,
    }
}

fn seed_valid_memory(root: &Path, memory_id: &str) -> PathBuf {
    let repo = MarkdownRepository::new(root);
    let dir = repo.memory_dir("ws-1", None).expect("memory dir");
    std::fs::create_dir_all(&dir).expect("create memory dir");
    let mut record = MemoryRecord {
        frontmatter: sample_frontmatter(memory_id, "ws-1", None),
        content: "good body\n".to_owned(),
    };
    compute_and_set_hash(&mut record);
    let path = dir.join(format!("{memory_id}.md"));
    std::fs::write(&path, serialize(&record).expect("serialize")).expect("write memory");
    path
}

#[test]
fn lock_contention_rejected_and_released() {
    let root = temp_root("lock");
    let _guard = WriterGuard::acquire(&root).expect("first acquire");
    let second = WriterGuard::acquire(&root);
    assert!(
        matches!(second, Err(StorageError::LockContention)),
        "second acquire in same process must contend, got {second:?}"
    );
    drop(_guard);
    let third = WriterGuard::acquire(&root).expect("acquire after release");
    drop(third);
    cleanup(&root);
}

#[cfg(unix)]
#[test]
fn lock_blocks_second_process_and_recovers_after_kill() {
    let root = temp_root("lockchild");
    std::fs::create_dir_all(root.join(".state").join("locks")).expect("mkdir");
    let lock_path = root.join(".state").join("locks").join("writer.lock");
    // The holder is bash itself holding fd 9 under flock, so killing the
    // child leaves no grandchild inheriting the lock.
    let script = format!(
        "exec 9>\"{}\"; flock -n 9 || exit 1; while true; do :; done",
        lock_path.display()
    );
    let mut child = std::process::Command::new("bash")
        .arg("-c")
        .arg(&script)
        .spawn()
        .unwrap_or_else(|e| {
            panic!("bash and flock must exist in WSL to prove cross-process locking: {e}")
        });
    std::thread::sleep(std::time::Duration::from_millis(300));
    let attempt = WriterGuard::acquire(&root);
    assert!(
        matches!(attempt, Err(StorageError::LockContention)),
        "holder in another process must block us, got {attempt:?}"
    );
    child.kill().expect("kill holder");
    let _ = child.wait();
    let guard =
        WriterGuard::acquire(&root).expect("lock must be released by the OS when the holder dies");
    drop(guard);
    cleanup(&root);
}

#[test]
fn malformed_and_unsupported_detected_by_scanner() {
    let root = temp_root("scanbad");
    let repo = MarkdownRepository::new(&root);
    let dir = repo.memory_dir("ws-1", None).expect("dir");
    std::fs::create_dir_all(&dir).expect("create dir");
    let good_path = seed_valid_memory(&root, "mem-good");

    std::fs::write(dir.join("bad-json.md"), "---\nnot json\n---\nbody\n").expect("write bad");
    let good_text = std::fs::read_to_string(&good_path).expect("read good");
    let v99 = good_text.replace("\"schemaVersion\": 1", "\"schemaVersion\": 99");
    assert_ne!(v99, good_text, "schema replacement must apply");
    std::fs::write(dir.join("mem-v99.md"), v99).expect("write v99");

    let report = scan_repository(&root);
    assert_eq!(report.valid.len(), 1, "report: {report:?}");
    assert_eq!(report.valid[0].memory_id, "mem-good");
    assert_eq!(report.invalid.len(), 2, "report: {report:?}");
    let kinds: Vec<&str> = report.invalid.iter().map(|p| p.kind.as_str()).collect();
    assert!(kinds.contains(&"InvalidFrontmatter"), "kinds: {kinds:?}");
    assert!(
        kinds.contains(&"UnsupportedSchemaVersion"),
        "kinds: {kinds:?}"
    );
    cleanup(&root);
}

#[test]
fn interrupted_write_leaves_no_partial_canonical() {
    let root = temp_root("partial");
    let repo = MarkdownRepository::new(&root);
    let canonical = seed_valid_memory(&root, "mem-safe");
    let dir = canonical.parent().expect("parent").to_path_buf();
    std::fs::write(dir.join(".mem-safe.md.tmp-1234"), "partial garbage").expect("write tmp");
    std::fs::write(dir.join("other.tmp-9999"), "garbage").expect("write tmp2");

    let read = repo
        .read("ws-1", None, "mem-safe")
        .expect("canonical still reads");
    assert_eq!(read.content, "good body\n");
    let report = scan_repository(&root);
    assert_eq!(report.valid.len(), 1, "tmp files ignored: {report:?}");
    assert!(report.invalid.is_empty(), "report: {report:?}");
    cleanup(&root);
}
