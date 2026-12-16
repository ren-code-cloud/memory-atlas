use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use ma_storage::ids::new_memory_id;
use ma_storage::lock::WriterGuard;
use ma_storage::markdown::MarkdownRepository;
use ma_storage::model::{
    canonical_content_hash, Frontmatter, Lifecycle, MemoryRecord, Provenance, Scope,
    HASH_ALGORITHM, SCHEMA_VERSION,
};
use ma_storage::operational::{
    NewDecision, NewProposal, NewUser, OperationalStore,
};
use ma_storage::scanner::{scan_and_reconcile, scan_repository};
use ma_storage::settlement::{
    Coordinator, FailPoint, IndexSink, NewMemoryFields, SettleApproval, SettleReject,
    VerifiedDecision, DEFAULT_AUDIENCE,
};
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

fn sample_frontmatter(memory_id: &str, workspace_id: &str, project_id: Option<&str>) -> Frontmatter {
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

#[derive(Default)]
struct RecordingSink {
    calls: Mutex<Vec<String>>,
}

impl IndexSink for RecordingSink {
    fn index_memory(&self, record: &MemoryRecord) -> Result<(), String> {
        self.calls
            .lock()
            .map_err(|_| "poisoned".to_owned())?
            .push(record.frontmatter.memory_id.clone());
        Ok(())
    }
}

struct FailingSink;

impl IndexSink for FailingSink {
    fn index_memory(&self, _record: &MemoryRecord) -> Result<(), String> {
        Err("index unavailable".to_owned())
    }
}

const PROPOSER_PRINCIPAL: &str = "proposer-principal-1";
const DECIDER_PRINCIPAL: &str = "decider-1";
const TITLE: &str = "Settlement title";
const SUMMARY: &str = "Settlement summary";
const BODY: &str = "Settlement body content.\n";

fn create_proposal(
    store: &OperationalStore,
    proposal_id: &str,
    idempotency_key: &str,
    workspace_id: &str,
    project_id: Option<&str>,
) -> String {
    let scope_str = if project_id.is_some() {
        "project"
    } else {
        "workspace"
    };
    let hash = canonical_content_hash(
        TITLE,
        SUMMARY,
        BODY,
        scope_str,
        project_id,
        workspace_id,
    );
    store
        .create_proposal(&NewProposal {
            proposal_id: proposal_id.to_owned(),
            idempotency_key: idempotency_key.to_owned(),
            proposer_integration_id: "integration-1".to_owned(),
            proposer_principal: PROPOSER_PRINCIPAL.to_owned(),
            workspace_id: workspace_id.to_owned(),
            project_id: project_id.map(str::to_owned),
            title: TITLE.to_owned(),
            summary: SUMMARY.to_owned(),
            content: BODY.to_owned(),
            content_hash: hash.clone(),
            proposal_version: 1,
            created_at: "2026-01-01T00:00:00Z".to_owned(),
        })
        .expect("create proposal")
        .content_hash
}

fn decision(principal: &str, idempotency_key: &str) -> VerifiedDecision {
    VerifiedDecision {
        principal_id: principal.to_owned(),
        presentation_id: "presentation-1".to_owned(),
        challenge_id: "challenge-1".to_owned(),
        audience: DEFAULT_AUDIENCE.to_owned(),
        idempotency_key: idempotency_key.to_owned(),
    }
}

fn settle_input(
    proposal_id: &str,
    idempotency_key: &str,
    expected_hash: &str,
    workspace_id: &str,
    project_id: Option<&str>,
) -> SettleApproval {
    SettleApproval {
        idempotency_key: idempotency_key.to_owned(),
        proposal_id: proposal_id.to_owned(),
        expected_version: 1,
        expected_content_hash: expected_hash.to_owned(),
        decision: decision(DECIDER_PRINCIPAL, idempotency_key),
        new_memory: NewMemoryFields {
            workspace_id: workspace_id.to_owned(),
            project_id: project_id.map(str::to_owned),
            scope: if project_id.is_some() {
                Scope::Project
            } else {
                Scope::Workspace
            },
            title: TITLE.to_owned(),
            summary: SUMMARY.to_owned(),
            tags: vec![],
            feature_ids: vec![],
            importance: "medium".to_owned(),
            confidence: 0.5,
            origin: "human".to_owned(),
            provenance_source_session_ref: None,
            provenance_source_refs: vec![],
            relationships: vec![],
        },
        content: BODY.to_owned(),
    }
}

fn setup_proposal(root: &Path, proposal_id: &str, ws: &str, proj: Option<&str>) -> (PathBuf, PathBuf, String) {
    let repo_root = root.join("repo");
    let store_path = root.join("state").join("operational.sqlite3");
    let hash = {
        let mut store = OperationalStore::open(&store_path).expect("open store");
        store.migrate().expect("migrate");
        create_proposal(&store, proposal_id, &format!("{proposal_id}-prop-key"), ws, proj)
    };
    (repo_root, store_path, hash)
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
        .unwrap_or_else(|e| panic!("bash and flock must exist in WSL to prove cross-process locking: {e}"));
    std::thread::sleep(std::time::Duration::from_millis(300));
    let attempt = WriterGuard::acquire(&root);
    assert!(
        matches!(attempt, Err(StorageError::LockContention)),
        "holder in another process must block us, got {attempt:?}"
    );
    child.kill().expect("kill holder");
    let _ = child.wait();
    let guard = WriterGuard::acquire(&root)
        .expect("lock must be released by the OS when the holder dies");
    drop(guard);
    cleanup(&root);
}

#[test]
fn markdown_crud_and_hash_stability() {
    let root = temp_root("crud");
    let repo = MarkdownRepository::new(&root);
    repo.ensure_layout().expect("layout");
    let fm = sample_frontmatter("mem-1", "ws-1", Some("proj-1"));
    let created = repo.create(&fm, "Body v1\n").expect("create");
    let hash_v1 = created.frontmatter.content_hash.clone();
    assert!(!hash_v1.is_empty());

    let read_back = repo.read("ws-1", Some("proj-1"), "mem-1").expect("read");
    assert_eq!(created, read_back);

    let archived = repo
        .archive("ws-1", Some("proj-1"), "mem-1", &hash_v1)
        .expect("archive");
    assert_eq!(archived.frontmatter.lifecycle, Lifecycle::Archived);
    assert_eq!(archived.frontmatter.content_hash, hash_v1, "lifecycle is not a hash input");
    assert_eq!(archived.frontmatter.revision, 2);
    assert_eq!(archived.frontmatter.previous_hash.as_deref(), Some(hash_v1.as_str()));

    let mut unarchived = archived.clone();
    unarchived.frontmatter.lifecycle = Lifecycle::Active;
    let restored = repo
        .update(&unarchived, "Body v1\n", &hash_v1)
        .expect("unarchive via update");
    assert_eq!(restored.frontmatter.content_hash, hash_v1);
    assert_eq!(restored.frontmatter.revision, 3);

    let edited = repo
        .update(&restored, "Body v2 changed\n", &hash_v1)
        .expect("edit body");
    assert_ne!(edited.frontmatter.content_hash, hash_v1);
    assert_eq!(edited.frontmatter.revision, 4);
    assert_eq!(
        edited.frontmatter.previous_hash.as_deref(),
        Some(hash_v1.as_str())
    );
    let final_read = repo.read("ws-1", Some("proj-1"), "mem-1").expect("final read");
    assert_eq!(final_read.content, "Body v2 changed\n");
    cleanup(&root);
}

#[test]
fn path_traversal_rejected() {
    let root = temp_root("traversal");
    let repo = MarkdownRepository::new(&root);
    repo.ensure_layout().expect("layout");
    for bad in ["../evil", "a/b", "..", "", "a\\b"] {
        let fm = sample_frontmatter(bad, "ws-1", None);
        let created = repo.create(&fm, "body\n");
        assert!(
            matches!(created, Err(StorageError::InvalidId(_))),
            "create with id {bad:?} must reject, got {created:?}"
        );
        let read = repo.read("ws-1", None, bad);
        assert!(
            matches!(read, Err(StorageError::InvalidId(_))),
            "read with id {bad:?} must reject, got {read:?}"
        );
    }
    cleanup(&root);
}

#[test]
fn duplicate_memory_id_rejected() {
    let root = temp_root("dupcreate");
    let repo = MarkdownRepository::new(&root);
    repo.ensure_layout().expect("layout");
    let fm = sample_frontmatter("mem-dup", "ws-1", None);
    repo.create(&fm, "body\n").expect("first create");
    let second = repo.create(&fm, "body\n");
    assert!(
        matches!(second, Err(StorageError::DuplicateId(_))),
        "got {second:?}"
    );
    cleanup(&root);
}

#[test]
fn malformed_and_unsupported_detected_by_scanner() {
    let root = temp_root("scanbad");
    let repo = MarkdownRepository::new(&root);
    repo.ensure_layout().expect("layout");
    let fm = sample_frontmatter("mem-good", "ws-1", None);
    repo.create(&fm, "good body\n").expect("create good");
    let dir = repo.memory_dir("ws-1", None).expect("dir");

    std::fs::write(dir.join("bad-json.md"), "---\nnot json\n---\nbody\n").expect("write bad");
    let good_text = std::fs::read_to_string(dir.join("mem-good.md")).expect("read good");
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
fn external_edit_detected_not_overwritten() {
    let root = temp_root("extedit");
    let (repo_root, store_path, hash) = setup_proposal(&root, "prop-ext", "ws-1", None);
    let sink = Arc::new(RecordingSink::default());
    let mut coord = Coordinator::new(&repo_root, &store_path, sink).expect("coordinator");
    let outcome = coord
        .settle_approval(settle_input("prop-ext", "settle-ext", &hash, "ws-1", None))
        .expect("settle");
    let memory_id = outcome.memory_id.expect("memory id");
    let path = coord
        .repo()
        .path_for("ws-1", None, &memory_id)
        .expect("path");

    let original = std::fs::read_to_string(&path).expect("read file");
    let edited = original.replace(BODY.trim_end(), "Externally edited body.");
    assert_ne!(edited, original);
    std::fs::write(&path, &edited).expect("external edit");
    let before_scan = std::fs::read(&path).expect("bytes before scan");

    let report = scan_and_reconcile(&repo_root, coord.store());
    assert!(
        report.changed_vs_registry.contains(&memory_id),
        "report: {report:?}"
    );
    assert!(
        report.hash_mismatches.contains(&memory_id),
        "report: {report:?}"
    );
    let after_scan = std::fs::read(&path).expect("bytes after scan");
    assert_eq!(before_scan, after_scan, "scanner must never rewrite files");
    cleanup(&root);
}

#[test]
fn duplicate_ids_and_missing_and_unexpected() {
    let root = temp_root("scanrec");
    let (repo_root, store_path, hash) = setup_proposal(&root, "prop-rec", "ws-1", None);
    let sink = Arc::new(RecordingSink::default());
    let mut coord = Coordinator::new(&repo_root, &store_path, sink).expect("coordinator");
    let outcome = coord
        .settle_approval(settle_input("prop-rec", "settle-rec", &hash, "ws-1", None))
        .expect("settle");
    let memory_id = outcome.memory_id.expect("memory id");
    let canonical = coord
        .repo()
        .path_for("ws-1", None, &memory_id)
        .expect("path");
    let dir = canonical.parent().expect("parent").to_path_buf();

    // Duplicate id: same content under a second filename.
    let copy_path = dir.join("duplicate-copy.md");
    std::fs::copy(&canonical, &copy_path).expect("copy file");
    let report = scan_and_reconcile(&repo_root, coord.store());
    assert!(
        report.duplicate_ids.contains(&memory_id),
        "duplicates: {:?}",
        report.duplicate_ids
    );

    // Missing: delete the registered canonical file.
    std::fs::remove_file(&canonical).expect("delete canonical");
    // Unexpected: a valid orphan that was never registered.
    let orphan_id = new_memory_id();
    coord
        .repo()
        .create(
            &sample_frontmatter(&orphan_id, "ws-1", None),
            "orphan body\n",
        )
        .expect("create orphan");
    let orphan_path = coord
        .repo()
        .path_for("ws-1", None, &orphan_id)
        .expect("orphan path");

    let report = scan_and_reconcile(&repo_root, coord.store());
    assert!(
        report.missing_memory_ids.contains(&memory_id),
        "missing: {:?}",
        report.missing_memory_ids
    );
    assert!(
        report.unexpected_files.contains(&orphan_path),
        "unexpected: {:?}",
        report.unexpected_files
    );
    assert!(
        report.unexpected_files.contains(&copy_path),
        "unexpected must include the unregistered copy: {:?}",
        report.unexpected_files
    );
    cleanup(&root);
}

#[test]
fn interrupted_write_leaves_no_partial_canonical() {
    let root = temp_root("partial");
    let repo = MarkdownRepository::new(&root);
    repo.ensure_layout().expect("layout");
    let fm = sample_frontmatter("mem-safe", "ws-1", None);
    repo.create(&fm, "safe body\n").expect("create");
    let dir = repo.memory_dir("ws-1", None).expect("dir");
    std::fs::write(dir.join(".mem-safe.md.tmp-1234"), "partial garbage").expect("write tmp");
    std::fs::write(dir.join("other.tmp-9999"), "garbage").expect("write tmp2");

    let read = repo.read("ws-1", None, "mem-safe").expect("canonical still reads");
    assert_eq!(read.content, "safe body\n");
    let report = scan_repository(&root);
    assert_eq!(report.valid.len(), 1, "tmp files ignored: {report:?}");
    assert!(report.invalid.is_empty(), "report: {report:?}");
    cleanup(&root);
}

#[test]
fn sqlite_schema_constraints() {
    let root = temp_root("sqlite");
    let path = root.join("state").join("ops.sqlite3");
    let mut store = OperationalStore::open(&path).expect("open");
    store.migrate().expect("migrate 1");
    store.migrate().expect("migrate is idempotent");
    assert_eq!(store.user_version().expect("version"), 1);
    assert_eq!(store.journal_mode().expect("mode"), "wal");

    store
        .insert_user(&NewUser {
            user_id: "user-1".to_owned(),
            principal_id: PROPOSER_PRINCIPAL.to_owned(),
            display_name: Some("Proposer".to_owned()),
            status: "active".to_owned(),
            created_at: "2026-01-01T00:00:00Z".to_owned(),
        })
        .expect("insert user");
    let user = store
        .get_user_by_principal(PROPOSER_PRINCIPAL)
        .expect("get user")
        .expect("user exists");
    assert_eq!(user.user_id, "user-1");

    let first = create_proposal(&store, "prop-sql-1", "key-sql-1", "ws-1", None);
    let retry = create_proposal(&store, "prop-sql-other", "key-sql-1", "ws-1", None);
    assert_eq!(first, retry, "same key and hash returns the existing row");
    let conflict = store.create_proposal(&NewProposal {
        proposal_id: "prop-sql-2".to_owned(),
        idempotency_key: "key-sql-1".to_owned(),
        proposer_integration_id: "integration-1".to_owned(),
        proposer_principal: PROPOSER_PRINCIPAL.to_owned(),
        workspace_id: "ws-1".to_owned(),
        project_id: None,
        title: TITLE.to_owned(),
        summary: SUMMARY.to_owned(),
        content: "different body".to_owned(),
        content_hash: "differenthash".to_owned(),
        proposal_version: 1,
        created_at: "2026-01-01T00:00:00Z".to_owned(),
    });
    assert!(
        matches!(conflict, Err(StorageError::ProposalConflict(_))),
        "got {conflict:?}"
    );

    let fk = store.insert_decision(&NewDecision {
        decision_id: "dec-fk".to_owned(),
        proposal_id: "no-such-proposal".to_owned(),
        idempotency_key: "dec-key-fk".to_owned(),
        action: "approve".to_owned(),
        principal_id: DECIDER_PRINCIPAL.to_owned(),
        presentation_id: "p1".to_owned(),
        challenge_id: "c1".to_owned(),
        audience: DEFAULT_AUDIENCE.to_owned(),
        proposal_version: 1,
        content_hash: first.clone(),
        resulting_memory_id: None,
        decided_at: "2026-01-01T00:00:00Z".to_owned(),
    });
    assert!(
        matches!(fk, Err(StorageError::Sqlite(_))),
        "FK violation must fail, got {fk:?}"
    );
    cleanup(&root);
}

#[test]
fn settlement_happy_path() {
    let root = temp_root("happy");
    let (repo_root, store_path, hash) = setup_proposal(&root, "prop-happy", "ws-1", Some("proj-1"));
    let sink = Arc::new(RecordingSink::default());
    let mut coord = Coordinator::new(&repo_root, &store_path, sink.clone()).expect("coordinator");
    let outcome = coord
        .settle_approval(settle_input("prop-happy", "settle-happy", &hash, "ws-1", Some("proj-1")))
        .expect("settle");
    assert_eq!(outcome.status, "settled");
    assert_eq!(outcome.index_state.as_deref(), Some("done"));
    let memory_id = outcome.memory_id.clone().expect("memory id");

    let readable = coord
        .readable_memory("ws-1", Some("proj-1"), &memory_id)
        .expect("readable")
        .expect("memory present");
    assert_eq!(readable.frontmatter.title, TITLE);
    assert_eq!(readable.content, BODY);

    let registry = coord
        .store()
        .get_registry(&memory_id)
        .expect("registry")
        .expect("row");
    assert_eq!(registry.state, "active");
    assert_eq!(
        coord
            .store()
            .count_decisions_for_proposal("prop-happy")
            .expect("decisions"),
        1
    );
    assert_eq!(
        coord
            .store()
            .count_audit_for_proposal("prop-happy", "decision.approved")
            .expect("audit"),
        1
    );
    let calls = sink.calls.lock().expect("sink");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0], memory_id);
    let op = coord
        .store()
        .get_op_by_idempotency("settle-happy")
        .expect("op")
        .expect("op row");
    assert_eq!(op.state, "settled");
    cleanup(&root);
}

#[test]
fn settlement_rejects_self_approval_and_stale() {
    let root = temp_root("rejects");
    let (repo_root, store_path, hash) = setup_proposal(&root, "prop-sa", "ws-1", None);
    let sink = Arc::new(RecordingSink::default());
    let mut coord = Coordinator::new(&repo_root, &store_path, sink).expect("coordinator");

    let mut self_approval = settle_input("prop-sa", "settle-sa", &hash, "ws-1", None);
    self_approval.decision = decision(PROPOSER_PRINCIPAL, "settle-sa");
    let err = coord.settle_approval(self_approval).expect_err("self approval must fail");
    assert!(matches!(err, StorageError::SettlementConflict(_)), "got {err:?}");
    assert_eq!(
        coord.store().count_decisions_for_proposal("prop-sa").expect("decisions"),
        0
    );
    assert!(
        coord
            .repo()
            .enumerate_paths("ws-1", None)
            .expect("enumerate")
            .is_empty(),
        "no canonical file may be written"
    );

    let mut stale = settle_input("prop-sa", "settle-stale", &hash, "ws-1", None);
    stale.expected_version = 99;
    let err = coord.settle_approval(stale).expect_err("stale version must fail");
    assert!(matches!(err, StorageError::ProposalConflict(_)), "got {err:?}");

    let mut bad_hash = settle_input("prop-sa", "settle-badhash", &hash, "ws-1", None);
    bad_hash.expected_content_hash = "deadbeef".to_owned();
    let err = coord.settle_approval(bad_hash).expect_err("hash mismatch must fail");
    assert!(matches!(err, StorageError::HashMismatch(_)), "got {err:?}");
    assert_eq!(
        coord.store().count_decisions_for_proposal("prop-sa").expect("decisions"),
        0
    );
    cleanup(&root);
}

#[test]
fn settlement_reject_no_file() {
    let root = temp_root("sreject");
    let (repo_root, store_path, hash) = setup_proposal(&root, "prop-rej", "ws-1", None);
    let sink = Arc::new(RecordingSink::default());
    let mut coord = Coordinator::new(&repo_root, &store_path, sink).expect("coordinator");
    let outcome = coord
        .settle_reject(SettleReject {
            idempotency_key: "reject-1".to_owned(),
            proposal_id: "prop-rej".to_owned(),
            expected_version: 1,
            expected_content_hash: hash,
            decision: decision(DECIDER_PRINCIPAL, "reject-1"),
        })
        .expect("reject");
    assert_eq!(outcome.status, "rejected");
    assert!(outcome.memory_id.is_none());
    assert!(
        coord.repo().enumerate_paths("ws-1", None).expect("enumerate").is_empty(),
        "reject writes no file"
    );
    let proposal = coord
        .store()
        .get_proposal("prop-rej")
        .expect("proposal")
        .expect("row");
    assert_eq!(proposal.status, "rejected");
    assert_eq!(
        coord.store().count_audit_for_proposal("prop-rej", "decision.rejected").expect("audit"),
        1
    );
    cleanup(&root);
}

fn assert_invariants(
    coord: &Coordinator,
    proposal_id: &str,
    ws: &str,
    proj: Option<&str>,
    expect_readable: bool,
) {
    let files = coord.repo().enumerate_paths(ws, proj).expect("enumerate");
    let decisions = coord
        .store()
        .count_decisions_for_proposal(proposal_id)
        .expect("decisions");
    let audits = coord
        .store()
        .count_audit_for_proposal(proposal_id, "decision.approved")
        .expect("audits");
    if expect_readable {
        assert_eq!(files.len(), 1, "exactly one canonical file, got {files:?}");
        let memory_id = files[0]
            .file_stem()
            .expect("stem")
            .to_string_lossy()
            .into_owned();
        let readable = coord
            .readable_memory(ws, proj, &memory_id)
            .expect("readable probe")
            .expect("memory must be readable");
        assert_eq!(readable.frontmatter.memory_id, memory_id);
        assert_eq!(decisions, 1, "exactly one decision");
        assert_eq!(audits, 1, "exactly one approval audit");
        let registry = coord
            .store()
            .get_registry(&memory_id)
            .expect("registry")
            .expect("row");
        assert_eq!(registry.state, "active");
    } else {
        assert!(files.is_empty(), "no canonical file may exist, got {files:?}");
        assert_eq!(decisions, 0, "no decision may exist before commit");
        assert_eq!(audits, 0);
        let proposal = coord
            .store()
            .get_proposal(proposal_id)
            .expect("proposal")
            .expect("row");
        assert_eq!(proposal.status, "pending", "proposal stays pending pre-commit");
    }
}

#[test]
fn crash_at_every_failpoint() {
    let failpoints = [
        FailPoint::AfterIntent,
        FailPoint::DuringStagingWrite,
        FailPoint::AfterStaging,
        FailPoint::AfterDecisionCommit,
        FailPoint::AfterRename,
        FailPoint::BeforeActivation,
        FailPoint::DuringIndexSync,
    ];
    for fp in failpoints {
        let root = temp_root(&format!("crash-{fp:?}"));
        let (repo_root, store_path, hash) = setup_proposal(&root, "prop-crash", "ws-1", None);
        let input = settle_input("prop-crash", "settle-crash", &hash, "ws-1", None);
        let readable_after = !matches!(fp, FailPoint::AfterIntent | FailPoint::DuringStagingWrite);

        let sink1 = Arc::new(RecordingSink::default());
        let mut crashed =
            Coordinator::new(&repo_root, &store_path, sink1.clone())
                .expect("coordinator")
                .with_fail_point(fp);
        let attempt = crashed.settle_approval(input.clone());
        if fp == FailPoint::DuringIndexSync {
            let outcome = attempt.unwrap_or_else(|e| panic!("{fp:?}: expected settled ok, got {e:?}"));
            assert_eq!(outcome.status, "settled");
            assert_eq!(outcome.index_state.as_deref(), Some("pending"));
            assert_eq!(
                sink1.calls.lock().expect("sink").len(),
                0,
                "sink must not be called at DuringIndexSync"
            );
        } else {
            assert!(
                matches!(attempt, Err(StorageError::Injected(got)) if got == fp),
                "{fp:?}: expected Injected, got {attempt:?}"
            );
        }
        drop(crashed);

        // Reopen fresh and recover. Recovery must be idempotent.
        let sink2 = Arc::new(RecordingSink::default());
        let mut coord = Coordinator::new(&repo_root, &store_path, sink2.clone()).expect("reopen");
        coord.recover().unwrap_or_else(|e| panic!("{fp:?}: recover failed: {e:?}"));
        assert_invariants(&coord, "prop-crash", "ws-1", None, readable_after);
        coord.recover().unwrap_or_else(|e| panic!("{fp:?}: second recover failed: {e:?}"));
        assert_invariants(&coord, "prop-crash", "ws-1", None, readable_after);

        if fp == FailPoint::DuringIndexSync {
            let attempted = coord.sync_index_jobs().expect("sync index");
            assert!(attempted >= 1, "pending job must be attempted");
            assert!(
                !sink2.calls.lock().expect("sink2").is_empty(),
                "index must complete via sync_index_jobs"
            );
            assert_invariants(&coord, "prop-crash", "ws-1", None, true);
        } else {
            // Retry with the same idempotency key converges with no duplicates.
            let outcome = coord
                .settle_approval(input.clone())
                .unwrap_or_else(|e| panic!("{fp:?}: retry failed: {e:?}"));
            assert_eq!(outcome.status, "settled", "{fp:?}");
            assert_invariants(&coord, "prop-crash", "ws-1", None, true);
        }
        cleanup(&root);
    }
}

#[test]
fn index_failure_does_not_block_canonical() {
    let root = temp_root("idxfail");
    let (repo_root, store_path, hash) = setup_proposal(&root, "prop-idx", "ws-1", None);
    let mut coord =
        Coordinator::new(&repo_root, &store_path, Arc::new(FailingSink)).expect("coordinator");
    let outcome = coord
        .settle_approval(settle_input("prop-idx", "settle-idx", &hash, "ws-1", None))
        .expect("settle succeeds despite index failure");
    assert_eq!(outcome.status, "settled");
    assert_eq!(outcome.index_state.as_deref(), Some("failed"));
    let memory_id = outcome.memory_id.expect("memory id");
    assert!(
        coord
            .readable_memory("ws-1", None, &memory_id)
            .expect("readable")
            .is_some()
    );
    let job = coord
        .store()
        .get_index_job(&memory_id, &hash)
        .expect("job")
        .expect("job row");
    assert_eq!(job.state, "failed");
    assert!(job.attempts >= 1);

    let attempted = coord.sync_index_jobs().expect("sync retries");
    assert_eq!(attempted, 1);
    let job = coord
        .store()
        .get_index_job(&memory_id, &hash)
        .expect("job")
        .expect("job row");
    assert_eq!(job.state, "failed");
    assert!(
        coord
            .readable_memory("ws-1", None, &memory_id)
            .expect("still readable")
            .is_some(),
        "canonical read survives index failure"
    );
    cleanup(&root);
}

// P8 section 6 measurement. Single-writer SQLite write behavior.
// Prints timings for the run log. Asserts only correctness and counts.
#[test]
fn sqlite_write_timing_measurement() {
    use std::time::Instant;
    let root = temp_root("timing");
    let path = root.join("state").join("ops.sqlite3");
    let mut store = OperationalStore::open(&path).expect("open");
    store.migrate().expect("migrate");

    let t0 = Instant::now();
    for i in 0..1000 {
        store
            .insert_user(&NewUser {
                user_id: format!("timing-user-{i}"),
                principal_id: format!("timing-principal-{i}"),
                display_name: None,
                status: "active".to_owned(),
                created_at: "2026-01-01T00:00:00Z".to_owned(),
            })
            .expect("insert user");
    }
    let user_elapsed = t0.elapsed();

    let t0 = Instant::now();
    for i in 0..200 {
        store
            .create_proposal(&NewProposal {
                proposal_id: format!("timing-prop-{i}"),
                idempotency_key: format!("timing-key-{i}"),
                proposer_integration_id: "timing-integration".to_owned(),
                proposer_principal: "timing-principal-0".to_owned(),
                workspace_id: "ws-timing".to_owned(),
                project_id: None,
                title: format!("Title {i}"),
                summary: "Summary".to_owned(),
                content: "Content".to_owned(),
                content_hash: "a".repeat(64),
                proposal_version: 1,
                created_at: "2026-01-01T00:00:00Z".to_owned(),
            })
            .expect("insert proposal");
    }
    let prop_elapsed = t0.elapsed();

    let got = store
        .get_user_by_principal("timing-principal-999")
        .expect("get last user")
        .expect("last user exists");
    assert_eq!(got.user_id, "timing-user-999");
    println!(
        "SQLITE_TIMING users=1000 elapsed_ms={} proposals=200 elapsed_ms={}",
        user_elapsed.as_millis(),
        prop_elapsed.as_millis()
    );
    cleanup(&root);
}
