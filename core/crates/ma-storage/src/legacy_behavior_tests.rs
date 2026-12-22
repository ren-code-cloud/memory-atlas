//! Historical P8 storage behavior migrated to crate-local coverage.
//!
//! MA-IMP-02 seals direct canonical and operational mutations, so the
//! historical integration tests can no longer drive them from outside the
//! crate. These tests preserve the behavior assertions with internal storage
//! primitives. They never construct an `ma_identity::VerifiedDecision`.
//!
//! End-to-end approval settlement through a trusted decision is not
//! expressible until `ma-identity` ships a production verifier in MA-IMP-03.
//! Recovery and persistence primitives are covered instead.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::ids::new_memory_id;
use crate::markdown::{serialize, MarkdownRepository};
use crate::model::{
    canonical_content_hash, compute_and_set_hash, Frontmatter, Lifecycle, MemoryRecord, Provenance,
    Scope, HASH_ALGORITHM, SCHEMA_VERSION,
};
use crate::operational::{
    NewAudit, NewDecision, NewProposal, NewSettlementOp, NewUser, OperationalStore, RegistryUpsert,
};
use crate::scanner::scan_and_reconcile;
use crate::settlement::{
    Coordinator, DecisionFacts, IndexSink, RequiredAction, SettlementState, DEFAULT_AUDIENCE,
};
use crate::test_support::TestRoot;
use ma_identity::DecisionActionKind;

const PROPOSER_PRINCIPAL: &str = "proposer-principal-1";
const DECIDER_PRINCIPAL: &str = "decider-1";
const TITLE: &str = "Settlement title";
const SUMMARY: &str = "Settlement summary";
const BODY: &str = "Settlement body content.\n";
const T1: &str = "2026-01-01T00:00:00Z";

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
        title: TITLE.to_owned(),
        summary: SUMMARY.to_owned(),
        tags: vec!["tag1".to_owned()],
        feature_ids: vec![],
        importance: "high".to_owned(),
        confidence: 0.9,
        origin: "human".to_owned(),
        created_at: T1.to_owned(),
        updated_at: T1.to_owned(),
        revision: 1,
        previous_hash: None,
        content_hash: String::new(),
        hash_algorithm: HASH_ALGORITHM.to_owned(),
        provenance: Provenance {
            proposal_id: "proposal-1".to_owned(),
            decided_by: "decider-1".to_owned(),
            decided_at: T1.to_owned(),
            source_session_ref: None,
            source_refs: vec![],
        },
        relationships: vec![],
        embedding_ref: None,
    }
}

fn sample_record(memory_id: &str, workspace_id: &str) -> MemoryRecord {
    let mut record = MemoryRecord {
        frontmatter: sample_frontmatter(memory_id, workspace_id, None),
        content: BODY.to_owned(),
    };
    compute_and_set_hash(&mut record);
    record
}

fn write_record(path: &std::path::Path, record: &MemoryRecord) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent");
    }
    std::fs::write(path, serialize(record).expect("serialize")).expect("write record");
}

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
    let hash = canonical_content_hash(TITLE, SUMMARY, BODY, scope_str, project_id, workspace_id);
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
            created_at: T1.to_owned(),
        })
        .expect("create proposal")
        .content_hash
}

// --- Markdown repository behavior -------------------------------------------

#[test]
fn markdown_crud_and_hash_stability() {
    let root = TestRoot::create("crud");
    let repo = MarkdownRepository::new(root.path());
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
    assert_eq!(
        archived.frontmatter.content_hash, hash_v1,
        "lifecycle is not a hash input"
    );
    assert_eq!(archived.frontmatter.revision, 2);
    assert_eq!(
        archived.frontmatter.previous_hash.as_deref(),
        Some(hash_v1.as_str())
    );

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
    let final_read = repo
        .read("ws-1", Some("proj-1"), "mem-1")
        .expect("final read");
    assert_eq!(final_read.content, "Body v2 changed\n");
}

#[test]
fn path_traversal_rejected() {
    let root = TestRoot::create("traversal");
    let repo = MarkdownRepository::new(root.path());
    repo.ensure_layout().expect("layout");
    for bad in ["../evil", "a/b", "..", "", "a\\b"] {
        let fm = sample_frontmatter(bad, "ws-1", None);
        let created = repo.create(&fm, "body\n");
        assert!(
            matches!(created, Err(crate::StorageError::InvalidId(_))),
            "create with id {bad:?} must reject, got {created:?}"
        );
        let read = repo.read("ws-1", None, bad);
        assert!(
            matches!(read, Err(crate::StorageError::InvalidId(_))),
            "read with id {bad:?} must reject, got {read:?}"
        );
    }
}

#[test]
fn duplicate_memory_id_rejected() {
    let root = TestRoot::create("dupcreate");
    let repo = MarkdownRepository::new(root.path());
    repo.ensure_layout().expect("layout");
    let fm = sample_frontmatter("mem-dup", "ws-1", None);
    repo.create(&fm, "body\n").expect("first create");
    let second = repo.create(&fm, "body\n");
    assert!(
        matches!(second, Err(crate::StorageError::DuplicateId(_))),
        "got {second:?}"
    );
}

// --- Operational schema and timing ------------------------------------------

#[test]
fn sqlite_schema_constraints() {
    let root = TestRoot::create("sqlite");
    let path = root.path().join("state").join("ops.sqlite3");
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
            created_at: T1.to_owned(),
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
        created_at: T1.to_owned(),
    });
    assert!(
        matches!(conflict, Err(crate::StorageError::ProposalConflict(_))),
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
        decided_at: T1.to_owned(),
    });
    assert!(
        matches!(fk, Err(crate::StorageError::Sqlite(_))),
        "FK violation must fail, got {fk:?}"
    );
}

#[test]
fn sqlite_write_timing_measurement() {
    let root = TestRoot::create("timing");
    let path = root.path().join("state").join("ops.sqlite3");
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
                created_at: T1.to_owned(),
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
                created_at: T1.to_owned(),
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
}

// --- Scanner reconciliation --------------------------------------------------

#[test]
fn external_edit_detected_not_overwritten() {
    let root = TestRoot::create("extedit");
    let repo_root = root.path().join("repo");
    let store_path = root.path().join("state").join("operational.sqlite3");
    let repo = MarkdownRepository::new(&repo_root);
    repo.ensure_layout().expect("layout");
    let mut store = OperationalStore::open(&store_path).expect("open store");
    store.migrate().expect("migrate");

    let memory_id = "mem-ext";
    let record = sample_record(memory_id, "ws-1");
    let path = repo.path_for("ws-1", None, memory_id).expect("path");
    write_record(&path, &record);
    store
        .upsert_registry_committing(&RegistryUpsert {
            memory_id: memory_id.to_owned(),
            workspace_id: "ws-1".to_owned(),
            project_id: None,
            scope: "workspace".to_owned(),
            lifecycle: "active".to_owned(),
            content_hash: record.frontmatter.content_hash.clone(),
            file_ref: repo.relative_ref(&path),
            proposal_id: None,
            created_at: T1.to_owned(),
            updated_at: T1.to_owned(),
        })
        .expect("registry");
    store
        .mark_registry_active(memory_id, T1)
        .expect("activate registry");

    let original = std::fs::read_to_string(&path).expect("read file");
    let edited = original.replace(BODY.trim_end(), "Externally edited body.");
    assert_ne!(edited, original);
    std::fs::write(&path, &edited).expect("external edit");
    let before_scan = std::fs::read(&path).expect("bytes before scan");

    let report = scan_and_reconcile(&repo_root, &store);
    assert!(
        report.changed_vs_registry.contains(&memory_id.to_owned()),
        "report: {report:?}"
    );
    assert!(
        report.hash_mismatches.contains(&memory_id.to_owned()),
        "report: {report:?}"
    );
    let after_scan = std::fs::read(&path).expect("bytes after scan");
    assert_eq!(before_scan, after_scan, "scanner must never rewrite files");
}

#[test]
fn duplicate_ids_and_missing_and_unexpected() {
    let root = TestRoot::create("scanrec");
    let repo_root = root.path().join("repo");
    let store_path = root.path().join("state").join("operational.sqlite3");
    let repo = MarkdownRepository::new(&repo_root);
    repo.ensure_layout().expect("layout");
    let mut store = OperationalStore::open(&store_path).expect("open store");
    store.migrate().expect("migrate");

    let memory_id = "mem-rec";
    let record = sample_record(memory_id, "ws-1");
    let canonical = repo.path_for("ws-1", None, memory_id).expect("path");
    write_record(&canonical, &record);
    store
        .upsert_registry_committing(&RegistryUpsert {
            memory_id: memory_id.to_owned(),
            workspace_id: "ws-1".to_owned(),
            project_id: None,
            scope: "workspace".to_owned(),
            lifecycle: "active".to_owned(),
            content_hash: record.frontmatter.content_hash.clone(),
            file_ref: repo.relative_ref(&canonical),
            proposal_id: None,
            created_at: T1.to_owned(),
            updated_at: T1.to_owned(),
        })
        .expect("registry");
    store
        .mark_registry_active(memory_id, T1)
        .expect("activate registry");
    let dir = canonical.parent().expect("parent").to_path_buf();

    // Duplicate id: same content under a second filename.
    let copy_path = dir.join("duplicate-copy.md");
    std::fs::copy(&canonical, &copy_path).expect("copy file");
    let report = scan_and_reconcile(&repo_root, &store);
    assert!(
        report.duplicate_ids.contains(&memory_id.to_owned()),
        "duplicates: {:?}",
        report.duplicate_ids
    );

    // Missing: delete the registered canonical file.
    std::fs::remove_file(&canonical).expect("delete canonical");
    // Unexpected: a valid orphan that was never registered.
    let orphan_id = new_memory_id();
    let orphan_path = repo
        .path_for("ws-1", None, &orphan_id)
        .expect("orphan path");
    write_record(&orphan_path, &sample_record(&orphan_id, "ws-1"));

    let report = scan_and_reconcile(&repo_root, &store);
    assert!(
        report.missing_memory_ids.contains(&memory_id.to_owned()),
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
}

// --- Recovery and persistence primitives ------------------------------------

#[derive(Default)]
struct RecordingSink {
    calls: Mutex<Vec<(String, String)>>,
}

impl RecordingSink {
    fn calls(&self) -> Vec<(String, String)> {
        self.calls.lock().expect("sink").clone()
    }
}

impl IndexSink for RecordingSink {
    fn index_memory(&self, record: &MemoryRecord) -> Result<(), String> {
        self.calls.lock().map_err(|_| "poisoned".to_owned())?.push((
            record.frontmatter.memory_id.clone(),
            record.frontmatter.content_hash.clone(),
        ));
        Ok(())
    }
}

struct FailingSink;

impl IndexSink for FailingSink {
    fn index_memory(&self, _record: &MemoryRecord) -> Result<(), String> {
        Err("index unavailable".to_owned())
    }
}

/// Fails the first indexing attempt, then succeeds.
#[derive(Default)]
struct FlakySink {
    attempts: Mutex<usize>,
    calls: Mutex<Vec<(String, String)>>,
}

impl IndexSink for FlakySink {
    fn index_memory(&self, record: &MemoryRecord) -> Result<(), String> {
        let attempt = {
            let mut attempts = self.attempts.lock().map_err(|_| "poisoned".to_owned())?;
            *attempts += 1;
            *attempts
        };
        if attempt == 1 {
            return Err("transient index failure".to_owned());
        }
        self.calls.lock().map_err(|_| "poisoned".to_owned())?.push((
            record.frontmatter.memory_id.clone(),
            record.frontmatter.content_hash.clone(),
        ));
        Ok(())
    }
}

struct SeededOperation {
    coordinator: Coordinator,
    op_id: String,
    memory_id: String,
    canonical: std::path::PathBuf,
    staging: std::path::PathBuf,
}

fn seed_operation(
    root: &TestRoot,
    state: SettlementState,
    sink: Arc<dyn IndexSink>,
) -> SeededOperation {
    let repo_root = root.path().join("repo");
    let store_path = root.path().join("state").join("operational.sqlite3");
    let coordinator = Coordinator::new(&repo_root, &store_path, sink).expect("coordinator");
    let proposal_id = "prop-recovery";
    let proposal_hash = create_proposal(
        coordinator.store(),
        proposal_id,
        "proposal-key-recovery",
        "ws-1",
        None,
    );
    let memory_id = new_memory_id();
    let record = sample_record(&memory_id, "ws-1");
    let canonical = coordinator
        .repo()
        .path_for("ws-1", None, &memory_id)
        .expect("canonical path");
    let staging = canonical
        .parent()
        .expect("parent")
        .join(".staging")
        .join(format!("{memory_id}.md"));
    write_record(&staging, &record);

    let op_id = crate::ids::new_uuid7();
    let decision_key = "decision-key-recovery";
    coordinator
        .store()
        .insert_op(&NewSettlementOp {
            op_id: op_id.clone(),
            idempotency_key: "op-key-recovery".to_owned(),
            proposal_id: proposal_id.to_owned(),
            memory_id: memory_id.clone(),
            staging_ref: Some(staging.to_string_lossy().into_owned()),
            canonical_ref: Some(canonical.to_string_lossy().into_owned()),
            content_hash: proposal_hash.clone(),
            created_at: T1.to_owned(),
            decision_principal_id: Some(DECIDER_PRINCIPAL.to_owned()),
            presentation_id: Some("presentation-1".to_owned()),
            challenge_id: Some("challenge-1".to_owned()),
            audience: Some(DEFAULT_AUDIENCE.to_owned()),
            decision_idempotency_key: Some(decision_key.to_owned()),
        })
        .expect("insert op");

    if !matches!(
        state,
        SettlementState::IntentRecorded | SettlementState::Staged
    ) {
        coordinator
            .store()
            .insert_decision(&NewDecision {
                decision_id: crate::ids::new_uuid7(),
                proposal_id: proposal_id.to_owned(),
                idempotency_key: decision_key.to_owned(),
                action: "approve".to_owned(),
                principal_id: DECIDER_PRINCIPAL.to_owned(),
                presentation_id: "presentation-1".to_owned(),
                challenge_id: "challenge-1".to_owned(),
                audience: DEFAULT_AUDIENCE.to_owned(),
                proposal_version: 1,
                content_hash: proposal_hash.clone(),
                resulting_memory_id: Some(memory_id.clone()),
                decided_at: T1.to_owned(),
            })
            .expect("insert decision");
        coordinator
            .store()
            .upsert_registry_committing(&RegistryUpsert {
                memory_id: memory_id.clone(),
                workspace_id: "ws-1".to_owned(),
                project_id: None,
                scope: "workspace".to_owned(),
                lifecycle: "active".to_owned(),
                content_hash: proposal_hash.clone(),
                file_ref: coordinator.repo().relative_ref(&canonical),
                proposal_id: Some(proposal_id.to_owned()),
                created_at: T1.to_owned(),
                updated_at: T1.to_owned(),
            })
            .expect("registry");
        coordinator
            .store()
            .conn
            .execute(
                "UPDATE proposals SET status = 'approved', decider_principal = ?2, decided_at = ?3 \
                 WHERE proposal_id = ?1",
                rusqlite::params![proposal_id, DECIDER_PRINCIPAL, T1],
            )
            .expect("mark proposal approved");
    }

    coordinator
        .store()
        .update_op_state(&op_id, state, T1)
        .expect("set op state");

    SeededOperation {
        coordinator,
        op_id,
        memory_id,
        canonical,
        staging,
    }
}

#[test]
fn staged_operation_is_not_auto_approved_by_recovery() {
    let root = TestRoot::create("recovery-staged");
    let mut seeded = seed_operation(
        &root,
        SettlementState::Staged,
        Arc::new(RecordingSink::default()),
    );

    let outcomes = seeded
        .coordinator
        .recover()
        .expect("recover reports, never approves");
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0].status, "recovery_required");
    assert!(
        !seeded.canonical.exists(),
        "recovery must not publish a staged file without fresh authorization"
    );
    assert!(
        seeded.staging.exists(),
        "recovery must preserve the staging file"
    );
    let op = seeded
        .coordinator
        .store()
        .get_op(&seeded.op_id)
        .expect("op read")
        .expect("op row");
    assert_eq!(op.state, "staged", "recovery must not advance the op");
    assert_eq!(
        seeded
            .coordinator
            .store()
            .count_decisions_for_proposal("prop-recovery")
            .expect("decisions"),
        0,
        "no decision row may be manufactured"
    );
    let proposal = seeded
        .coordinator
        .store()
        .get_proposal("prop-recovery")
        .expect("proposal")
        .expect("row");
    assert_eq!(proposal.status, "pending");

    let again = seeded.coordinator.recover().expect("recover is idempotent");
    assert_eq!(again[0].status, "recovery_required");
    assert!(!seeded.canonical.exists());
}

#[test]
fn rec_r1_03_decision_committed_matching_records_cannot_publish() {
    let root = TestRoot::create("recovery-committed");
    let sink = Arc::new(RecordingSink::default());
    let mut seeded = seed_operation(&root, SettlementState::DecisionCommitted, sink.clone());
    let staging_bytes = std::fs::read(&seeded.staging).expect("staging bytes");

    for _ in 0..2 {
        let outcomes = seeded.coordinator.recover().expect("recover reports");
        assert_eq!(outcomes.len(), 1);
        assert_eq!(outcomes[0].status, "recovery_required");
        assert!(
            !seeded.canonical.exists(),
            "canonical file is not published"
        );
        assert_eq!(
            std::fs::read(&seeded.staging).expect("staging bytes after"),
            staging_bytes,
            "staging file is preserved exactly"
        );
        let registry = seeded
            .coordinator
            .store()
            .get_registry(&seeded.memory_id)
            .expect("registry")
            .expect("row");
        assert_eq!(registry.state, "committing", "registry is not activated");
        let index_jobs: i64 = seeded
            .coordinator
            .store()
            .conn
            .query_row("SELECT count(*) FROM index_jobs", [], |row| {
                row.get::<_, i64>(0)
            })
            .expect("index job count");
        assert_eq!(index_jobs, 0, "no index job is created");
        assert_eq!(
            seeded
                .coordinator
                .store()
                .count_decisions_for_proposal("prop-recovery")
                .expect("decisions"),
            1,
            "no decision is manufactured or duplicated"
        );
        assert!(
            seeded
                .coordinator
                .readable_memory("ws-1", None, &seeded.memory_id)
                .expect("readable")
                .is_none(),
            "unresolved operation is not readable"
        );
        assert_eq!(sink.calls.lock().expect("sink").len(), 0, "no indexing");
        let op = seeded
            .coordinator
            .store()
            .get_op(&seeded.op_id)
            .expect("op read")
            .expect("op row");
        assert_eq!(op.state, "decision_committed", "state is preserved");
    }
}

#[test]
fn rec_r1_05_inconsistent_committed_bindings_fail_closed() {
    let root = TestRoot::create("recovery-tampered");
    let mut seeded = seed_operation(
        &root,
        SettlementState::DecisionCommitted,
        Arc::new(RecordingSink::default()),
    );
    seeded
        .coordinator
        .store()
        .conn
        .execute(
            "UPDATE decisions SET principal_id = 'tampered-principal' WHERE proposal_id = 'prop-recovery'",
            [],
        )
        .expect("tamper decision row");

    let error = seeded
        .coordinator
        .recover()
        .expect_err("inconsistent committed bindings must fail closed");
    assert!(
        matches!(error, crate::StorageError::SettlementConflict(_)),
        "got {error:?}"
    );
    assert!(!seeded.canonical.exists(), "no file may be published");
    let op = seeded
        .coordinator
        .store()
        .get_op(&seeded.op_id)
        .expect("op read")
        .expect("op row");
    assert_eq!(op.state, "decision_committed", "state is preserved");
    assert!(seeded.staging.exists(), "staging is preserved");
}

#[test]
fn rec_r1_04_file_published_matching_records_cannot_activate() {
    let root = TestRoot::create("recovery-published");
    let sink = Arc::new(RecordingSink::default());
    let mut seeded = seed_operation(&root, SettlementState::FilePublished, sink.clone());
    std::fs::rename(&seeded.staging, &seeded.canonical).expect("publish file");
    let canonical_bytes = std::fs::read(&seeded.canonical).expect("canonical bytes");

    let outcomes = seeded.coordinator.recover().expect("recover reports");
    assert_eq!(outcomes[0].status, "recovery_required");
    assert_eq!(
        std::fs::read(&seeded.canonical).expect("canonical bytes after"),
        canonical_bytes,
        "published canonical file is preserved"
    );
    let registry = seeded
        .coordinator
        .store()
        .get_registry(&seeded.memory_id)
        .expect("registry")
        .expect("row");
    assert_eq!(registry.state, "committing", "registry is not activated");
    assert!(
        seeded
            .coordinator
            .readable_memory("ws-1", None, &seeded.memory_id)
            .expect("readable")
            .is_none(),
        "unresolved publication is not readable"
    );
    assert_eq!(sink.calls.lock().expect("sink").len(), 0, "no indexing");
    let index_jobs: i64 = seeded
        .coordinator
        .store()
        .conn
        .query_row("SELECT count(*) FROM index_jobs", [], |row| {
            row.get::<_, i64>(0)
        })
        .expect("index job count");
    assert_eq!(index_jobs, 0, "no index job is created");
    let op = seeded
        .coordinator
        .store()
        .get_op(&seeded.op_id)
        .expect("op read")
        .expect("op row");
    assert_eq!(op.state, "file_published", "state is preserved");
}

#[test]
fn index_failure_does_not_block_canonical_read() {
    let root = TestRoot::create("index-failure");
    let repo_root = root.path().join("repo");
    let store_path = root.path().join("state").join("operational.sqlite3");
    let repo = MarkdownRepository::new(&repo_root);
    repo.ensure_layout().expect("layout");
    let mut store = OperationalStore::open(&store_path).expect("open");
    store.migrate().expect("migrate");
    let memory_id = new_memory_id();
    let record = sample_record(&memory_id, "ws-1");
    let canonical = repo.path_for("ws-1", None, &memory_id).expect("path");
    write_record(&canonical, &record);
    store
        .upsert_registry_committing(&RegistryUpsert {
            memory_id: memory_id.clone(),
            workspace_id: "ws-1".to_owned(),
            project_id: None,
            scope: "workspace".to_owned(),
            lifecycle: "active".to_owned(),
            content_hash: record.frontmatter.content_hash.clone(),
            file_ref: repo.relative_ref(&canonical),
            proposal_id: None,
            created_at: T1.to_owned(),
            updated_at: T1.to_owned(),
        })
        .expect("registry");
    store
        .mark_registry_active(&memory_id, T1)
        .expect("activate registry");

    let mut coordinator =
        Coordinator::new(&repo_root, &store_path, Arc::new(FailingSink)).expect("coordinator");
    let attempted = coordinator.sync_index_jobs().expect("sync attempts");
    assert_eq!(attempted, 0, "no job exists yet");
    let job_id = crate::ids::new_uuid7();
    store
        .conn
        .execute(
            "INSERT INTO index_jobs(job_id, memory_id, content_hash, state, attempts, created_at, updated_at) \
             VALUES (?1, ?2, ?3, 'pending', 0, ?4, ?4)",
            rusqlite::params![job_id, memory_id, record.frontmatter.content_hash, T1],
        )
        .expect("seed index job");
    let attempted = coordinator.sync_index_jobs().expect("sync retries");
    assert_eq!(attempted, 1);
    let job = coordinator
        .store()
        .get_index_job(&memory_id, &record.frontmatter.content_hash)
        .expect("job")
        .expect("row");
    assert_eq!(job.state, "failed");
    assert!(
        coordinator
            .readable_memory("ws-1", None, &memory_id)
            .expect("readable")
            .is_some(),
        "canonical read survives index failure"
    );
}

#[test]
fn intent_recorded_recovery_aborts_without_approval() {
    let root = TestRoot::create("recovery-intent");
    let mut seeded = seed_operation(
        &root,
        SettlementState::IntentRecorded,
        Arc::new(RecordingSink::default()),
    );
    let outcomes = seeded.coordinator.recover().expect("recover");
    assert_eq!(outcomes[0].status, "aborted");
    assert!(!seeded.canonical.exists());
    assert!(!seeded.staging.exists(), "unapproved staging is cleared");
    let proposal = seeded
        .coordinator
        .store()
        .get_proposal("prop-recovery")
        .expect("proposal")
        .expect("row");
    assert_eq!(proposal.status, "pending");
}

#[test]
fn rejection_primitive_commits_decision_and_audit_without_file() {
    let root = TestRoot::create("rejection-primitive");
    let store_path = root.path().join("state").join("operational.sqlite3");
    let repo_root = root.path().join("repo");
    let repo = MarkdownRepository::new(&repo_root);
    repo.ensure_layout().expect("layout");
    let mut store = OperationalStore::open(&store_path).expect("open");
    store.migrate().expect("migrate");
    let hash = create_proposal(&store, "prop-rej", "prop-key-rej", "ws-1", None);

    store
        .commit_rejection(
            &NewDecision {
                decision_id: "decision-rej".to_owned(),
                proposal_id: "prop-rej".to_owned(),
                idempotency_key: "reject-1".to_owned(),
                action: "reject".to_owned(),
                principal_id: DECIDER_PRINCIPAL.to_owned(),
                presentation_id: "presentation-1".to_owned(),
                challenge_id: "challenge-1".to_owned(),
                audience: DEFAULT_AUDIENCE.to_owned(),
                proposal_version: 1,
                content_hash: hash,
                resulting_memory_id: None,
                decided_at: T1.to_owned(),
            },
            &NewAudit {
                audit_id: "audit-rej".to_owned(),
                occurred_at: T1.to_owned(),
                event_type: "decision.rejected".to_owned(),
                request_id: "reject-1".to_owned(),
                user_id: DECIDER_PRINCIPAL.to_owned(),
                integration_id: Some("integration-1".to_owned()),
                workspace_id: "ws-1".to_owned(),
                proposal_id: Some("prop-rej".to_owned()),
                principal_id: Some(DECIDER_PRINCIPAL.to_owned()),
                result: "success".to_owned(),
                details: None,
            },
        )
        .expect("commit rejection");
    let proposal = store
        .get_proposal("prop-rej")
        .expect("proposal")
        .expect("row");
    assert_eq!(proposal.status, "rejected");
    assert_eq!(
        store
            .count_audit_for_proposal("prop-rej", "decision.rejected")
            .expect("audit"),
        1
    );
    assert!(repo
        .enumerate_paths("ws-1", None)
        .expect("enumerate")
        .is_empty());
}

#[test]
fn approval_decision_primitive_is_transactional() {
    let root = TestRoot::create("approval-primitive");
    let store_path = root.path().join("state").join("operational.sqlite3");
    let repo_root = root.path().join("repo");
    let repo = MarkdownRepository::new(&repo_root);
    repo.ensure_layout().expect("layout");
    let mut store = OperationalStore::open(&store_path).expect("open");
    store.migrate().expect("migrate");
    let hash = create_proposal(&store, "prop-appr", "prop-key-appr", "ws-1", None);
    let memory_id = new_memory_id();
    let canonical = repo.path_for("ws-1", None, &memory_id).expect("path");
    let op_id = crate::ids::new_uuid7();
    store
        .insert_op(&NewSettlementOp {
            op_id: op_id.clone(),
            idempotency_key: "op-key-appr".to_owned(),
            proposal_id: "prop-appr".to_owned(),
            memory_id: memory_id.clone(),
            staging_ref: None,
            canonical_ref: Some(canonical.to_string_lossy().into_owned()),
            content_hash: hash.clone(),
            created_at: T1.to_owned(),
            decision_principal_id: Some(DECIDER_PRINCIPAL.to_owned()),
            presentation_id: Some("presentation-1".to_owned()),
            challenge_id: Some("challenge-1".to_owned()),
            audience: Some(DEFAULT_AUDIENCE.to_owned()),
            decision_idempotency_key: Some("decision-key-appr".to_owned()),
        })
        .expect("op");
    store
        .update_op_state(&op_id, SettlementState::Staged, T1)
        .expect("staged");

    store
        .commit_approval_decision(
            &NewDecision {
                decision_id: "decision-appr".to_owned(),
                proposal_id: "prop-appr".to_owned(),
                idempotency_key: "decision-key-appr".to_owned(),
                action: "approve".to_owned(),
                principal_id: DECIDER_PRINCIPAL.to_owned(),
                presentation_id: "presentation-1".to_owned(),
                challenge_id: "challenge-1".to_owned(),
                audience: DEFAULT_AUDIENCE.to_owned(),
                proposal_version: 1,
                content_hash: hash.clone(),
                resulting_memory_id: Some(memory_id.clone()),
                decided_at: T1.to_owned(),
            },
            &NewAudit {
                audit_id: "audit-appr".to_owned(),
                occurred_at: T1.to_owned(),
                event_type: "decision.approved".to_owned(),
                request_id: "decision-key-appr".to_owned(),
                user_id: DECIDER_PRINCIPAL.to_owned(),
                integration_id: Some("integration-1".to_owned()),
                workspace_id: "ws-1".to_owned(),
                proposal_id: Some("prop-appr".to_owned()),
                principal_id: Some(DECIDER_PRINCIPAL.to_owned()),
                result: "success".to_owned(),
                details: Some(memory_id.clone()),
            },
            &RegistryUpsert {
                memory_id: memory_id.clone(),
                workspace_id: "ws-1".to_owned(),
                project_id: None,
                scope: "workspace".to_owned(),
                lifecycle: "active".to_owned(),
                content_hash: hash,
                file_ref: repo.relative_ref(&canonical),
                proposal_id: Some("prop-appr".to_owned()),
                created_at: T1.to_owned(),
                updated_at: T1.to_owned(),
            },
            &op_id,
            T1,
        )
        .expect("commit approval decision");

    let op = store.get_op(&op_id).expect("op").expect("row");
    assert_eq!(op.state, "decision_committed");
    let proposal = store
        .get_proposal("prop-appr")
        .expect("proposal")
        .expect("row");
    assert_eq!(proposal.status, "approved");
    assert_eq!(
        store
            .count_audit_for_proposal("prop-appr", "decision.approved")
            .expect("audit"),
        1
    );
    let registry = store
        .get_registry(&memory_id)
        .expect("registry")
        .expect("row");
    assert_eq!(registry.state, "committing");
}

#[test]
fn canonical_removal_primitive_is_explicit() {
    let root = TestRoot::create("remove-canonical");
    let repo = MarkdownRepository::new(root.path());
    repo.ensure_layout().expect("layout");
    repo.create(&sample_frontmatter("mem-remove", "ws-1", None), "body\n")
        .expect("create");
    repo.remove_canonical("ws-1", None, "mem-remove")
        .expect("remove");
    assert!(
        matches!(
            repo.read("ws-1", None, "mem-remove"),
            Err(crate::StorageError::NotFound(_))
        ),
        "removed canonical file must be absent"
    );
}

#[test]
fn rec_r1_07_repeated_unresolved_recovery_preserves_state_and_skips_failpoints() {
    let root = TestRoot::create("recovery-failpoint");
    let seeded = seed_operation(
        &root,
        SettlementState::DecisionCommitted,
        Arc::new(RecordingSink::default()),
    );
    let op_id = seeded.op_id.clone();
    let mut guarded = seeded
        .coordinator
        .with_fail_point(crate::settlement::FailPoint::AfterRename);

    // Recovery returns before the rename, so the injected failpoint is never
    // reached and no unauthorized effect accumulates.
    let outcomes = guarded.recover().expect("recover reports");
    assert_eq!(outcomes[0].status, "recovery_required");
    assert!(!seeded.canonical.exists());
    let op = guarded.store().get_op(&op_id).expect("op").expect("row");
    assert_eq!(op.state, "decision_committed");

    guarded.set_fail_point(None);
    let again = guarded.recover().expect("recover repeats safely");
    assert_eq!(again[0].status, "recovery_required");
    let op = guarded.store().get_op(&op_id).expect("op").expect("row");
    assert_eq!(op.state, "decision_committed");
}

#[test]
fn rec_r1_06_missing_durable_decision_does_not_publish() {
    let root = TestRoot::create("recovery-missing-decision");
    let mut seeded = seed_operation(
        &root,
        SettlementState::DecisionCommitted,
        Arc::new(RecordingSink::default()),
    );
    seeded
        .coordinator
        .store()
        .conn
        .execute(
            "DELETE FROM decisions WHERE proposal_id = 'prop-recovery'",
            [],
        )
        .expect("remove durable decision");

    let error = seeded
        .coordinator
        .recover()
        .expect_err("missing decision evidence fails closed");
    assert!(
        matches!(error, crate::StorageError::SettlementConflict(_)),
        "got {error:?}"
    );
    assert!(!seeded.canonical.exists());
    assert!(seeded.staging.exists());
    let op = seeded
        .coordinator
        .store()
        .get_op(&seeded.op_id)
        .expect("op read")
        .expect("op row");
    assert_eq!(op.state, "decision_committed");
}

#[test]
fn rec_r1_12_settled_operation_is_not_duplicated_by_recovery() {
    let root = TestRoot::create("recovery-settled");
    let sink = Arc::new(RecordingSink::default());
    let mut seeded = seed_operation(&root, SettlementState::Settled, sink.clone());
    std::fs::rename(&seeded.staging, &seeded.canonical).expect("publish");
    seeded
        .coordinator
        .store()
        .mark_registry_active(&seeded.memory_id, T1)
        .expect("activate registry");

    let decisions_before: i64 = seeded
        .coordinator
        .store()
        .conn
        .query_row("SELECT count(*) FROM decisions", [], |row| {
            row.get::<_, i64>(0)
        })
        .expect("decision count");
    let audits_before: i64 = seeded
        .coordinator
        .store()
        .conn
        .query_row("SELECT count(*) FROM audit_events", [], |row| {
            row.get::<_, i64>(0)
        })
        .expect("audit count");

    let outcomes = seeded.coordinator.recover().expect("recover");
    assert!(
        outcomes.is_empty(),
        "a settled operation is terminal and is not reopened by recovery"
    );
    assert_eq!(
        seeded
            .coordinator
            .store()
            .conn
            .query_row("SELECT count(*) FROM decisions", [], |row| row
                .get::<_, i64>(0))
            .expect("decision count"),
        decisions_before,
        "no duplicate decision"
    );
    assert_eq!(
        seeded
            .coordinator
            .store()
            .conn
            .query_row("SELECT count(*) FROM audit_events", [], |row| row
                .get::<_, i64>(0))
            .expect("audit count"),
        audits_before,
        "no duplicate audit"
    );
    assert_eq!(sink.calls.lock().expect("sink").len(), 0, "no re-indexing");
    assert!(seeded
        .coordinator
        .readable_memory("ws-1", None, &seeded.memory_id)
        .expect("readable")
        .is_some());
}

// --- R1-02 and R1-04 authorization validation --------------------------------

fn auth_facts(action: DecisionActionKind) -> DecisionFacts {
    DecisionFacts {
        proposal_id: "prop-auth".to_owned(),
        version: 1,
        content_hash: "a".repeat(64),
        idempotency_key: "key-auth".to_owned(),
        principal_id: "principal-auth".to_owned(),
        presentation_id: "presentation-auth".to_owned(),
        challenge_id: "challenge-auth".to_owned(),
        audience: DEFAULT_AUDIENCE.to_owned(),
        action,
    }
}

fn empty_coordinator(root: &TestRoot) -> Coordinator {
    Coordinator::new(
        root.path().join("repo"),
        root.path().join("state").join("operational.sqlite3"),
        Arc::new(RecordingSink::default()),
    )
    .expect("coordinator")
}

fn validate(
    coordinator: &Coordinator,
    facts: &DecisionFacts,
    required: RequiredAction,
) -> Result<(), crate::StorageError> {
    coordinator.validate_settlement_input(
        facts,
        &facts.proposal_id,
        facts.version,
        &facts.content_hash,
        &facts.idempotency_key,
        required,
    )
}

#[test]
fn auth_r1_01_rejection_decision_cannot_enter_approval_settlement() {
    let root = TestRoot::create("auth-r1-01");
    let coordinator = empty_coordinator(&root);
    let error = validate(
        &coordinator,
        &auth_facts(DecisionActionKind::Reject),
        RequiredAction::Approve,
    )
    .expect_err("rejection cannot enter approval");
    assert!(matches!(error, crate::StorageError::SettlementConflict(_)));
}

#[test]
fn auth_r1_02_approval_decision_cannot_enter_rejection_settlement() {
    let root = TestRoot::create("auth-r1-02");
    let coordinator = empty_coordinator(&root);
    let error = validate(
        &coordinator,
        &auth_facts(DecisionActionKind::Approve),
        RequiredAction::Reject,
    )
    .expect_err("approval cannot enter rejection");
    assert!(matches!(error, crate::StorageError::SettlementConflict(_)));
}

#[test]
fn auth_r1_03_wrong_action_cannot_receive_successful_duplicate_approval() {
    let root = TestRoot::create("auth-r1-03");
    let coordinator = empty_coordinator(&root);
    // Every non-action field matches, so only the action check can reject.
    let mut facts = auth_facts(DecisionActionKind::Reject);
    facts.audience = DEFAULT_AUDIENCE.to_owned();
    assert!(validate(&coordinator, &facts, RequiredAction::Approve).is_err());
}

#[test]
fn auth_r1_04_wrong_action_cannot_receive_successful_duplicate_rejection() {
    let root = TestRoot::create("auth-r1-04");
    let coordinator = empty_coordinator(&root);
    let facts = auth_facts(DecisionActionKind::Approve);
    assert!(validate(&coordinator, &facts, RequiredAction::Reject).is_err());
}

#[test]
fn auth_r1_05_wrong_action_cannot_resume_existing_operation() {
    let root = TestRoot::create("auth-r1-05");
    let seeded = seed_operation(
        &root,
        SettlementState::IntentRecorded,
        Arc::new(RecordingSink::default()),
    );
    let op = seeded
        .coordinator
        .store()
        .get_op(&seeded.op_id)
        .expect("op")
        .expect("row");
    let mut facts = auth_facts(DecisionActionKind::Defer);
    facts.proposal_id = op.proposal_id.clone();
    facts.version = 1;
    facts.content_hash = op.content_hash.clone();
    facts.idempotency_key = op.idempotency_key.clone();
    facts.principal_id = op.decision_principal_id.clone().expect("principal");
    facts.presentation_id = op.presentation_id.clone().expect("presentation");
    facts.challenge_id = op.challenge_id.clone().expect("challenge");
    facts.audience = op.audience.clone().expect("audience");
    assert!(
        seeded
            .coordinator
            .validate_settlement_input(
                &facts,
                &op.proposal_id,
                1,
                &op.content_hash,
                &op.idempotency_key,
                RequiredAction::Approve
            )
            .is_err(),
        "a defer decision cannot resume an approval operation"
    );
}

#[test]
fn auth_r1_06_matching_idempotency_key_with_different_principal_is_rejected() {
    let root = TestRoot::create("auth-r1-06");
    let seeded = seed_operation(
        &root,
        SettlementState::IntentRecorded,
        Arc::new(RecordingSink::default()),
    );
    let op = seeded
        .coordinator
        .store()
        .get_op(&seeded.op_id)
        .expect("op")
        .expect("row");
    let mut facts = auth_facts(DecisionActionKind::Approve);
    facts.proposal_id = op.proposal_id.clone();
    facts.content_hash = op.content_hash.clone();
    facts.idempotency_key = op.idempotency_key.clone();
    facts.principal_id = "different-principal".to_owned();
    facts.presentation_id = op.presentation_id.clone().expect("presentation");
    facts.challenge_id = op.challenge_id.clone().expect("challenge");
    facts.audience = op.audience.clone().expect("audience");
    assert!(seeded
        .coordinator
        .validate_decision_against_op(&facts, &op)
        .is_err());
}

#[test]
fn auth_r1_07_matching_idempotency_key_with_different_content_is_rejected() {
    let root = TestRoot::create("auth-r1-07");
    let seeded = seed_operation(
        &root,
        SettlementState::IntentRecorded,
        Arc::new(RecordingSink::default()),
    );
    let op = seeded
        .coordinator
        .store()
        .get_op(&seeded.op_id)
        .expect("op")
        .expect("row");
    let mut facts = auth_facts(DecisionActionKind::Approve);
    facts.proposal_id = op.proposal_id.clone();
    facts.version = 1;
    facts.content_hash = "b".repeat(64);
    facts.idempotency_key = op.idempotency_key.clone();
    facts.principal_id = op.decision_principal_id.clone().expect("principal");
    facts.presentation_id = op.presentation_id.clone().expect("presentation");
    facts.challenge_id = op.challenge_id.clone().expect("challenge");
    facts.audience = op.audience.clone().expect("audience");
    assert!(seeded
        .coordinator
        .validate_decision_against_op(&facts, &op)
        .is_err());
}

#[test]
fn auth_r1_08_matching_idempotency_key_with_different_version_is_rejected() {
    let root = TestRoot::create("auth-r1-08");
    let seeded = seed_operation(
        &root,
        SettlementState::IntentRecorded,
        Arc::new(RecordingSink::default()),
    );
    let op = seeded
        .coordinator
        .store()
        .get_op(&seeded.op_id)
        .expect("op")
        .expect("row");
    let mut facts = auth_facts(DecisionActionKind::Approve);
    facts.proposal_id = op.proposal_id.clone();
    facts.version = 99;
    facts.content_hash = op.content_hash.clone();
    facts.idempotency_key = op.idempotency_key.clone();
    facts.principal_id = op.decision_principal_id.clone().expect("principal");
    facts.presentation_id = op.presentation_id.clone().expect("presentation");
    facts.challenge_id = op.challenge_id.clone().expect("challenge");
    facts.audience = op.audience.clone().expect("audience");
    assert!(seeded
        .coordinator
        .validate_decision_against_op(&facts, &op)
        .is_err());
}

#[test]
fn auth_r1_09_matching_idempotency_key_with_different_presentation_or_challenge_is_rejected() {
    let root = TestRoot::create("auth-r1-09");
    let seeded = seed_operation(
        &root,
        SettlementState::IntentRecorded,
        Arc::new(RecordingSink::default()),
    );
    let op = seeded
        .coordinator
        .store()
        .get_op(&seeded.op_id)
        .expect("op")
        .expect("row");
    let base = || {
        let mut facts = auth_facts(DecisionActionKind::Approve);
        facts.proposal_id = op.proposal_id.clone();
        facts.version = 1;
        facts.content_hash = op.content_hash.clone();
        facts.idempotency_key = op.idempotency_key.clone();
        facts.principal_id = op.decision_principal_id.clone().expect("principal");
        facts.presentation_id = op.presentation_id.clone().expect("presentation");
        facts.challenge_id = op.challenge_id.clone().expect("challenge");
        facts.audience = op.audience.clone().expect("audience");
        facts
    };
    let mut wrong_presentation = base();
    wrong_presentation.presentation_id = "other-presentation".to_owned();
    assert!(seeded
        .coordinator
        .validate_decision_against_op(&wrong_presentation, &op)
        .is_err());
    let mut wrong_challenge = base();
    wrong_challenge.challenge_id = "other-challenge".to_owned();
    assert!(seeded
        .coordinator
        .validate_decision_against_op(&wrong_challenge, &op)
        .is_err());
}

#[test]
fn auth_r1_10_unexpected_audience_is_rejected_across_first_use_and_replay() {
    let root = TestRoot::create("auth-r1-10");
    let seeded = seed_operation(
        &root,
        SettlementState::IntentRecorded,
        Arc::new(RecordingSink::default()),
    );
    let op = seeded
        .coordinator
        .store()
        .get_op(&seeded.op_id)
        .expect("op")
        .expect("row");
    let mut facts = auth_facts(DecisionActionKind::Approve);
    facts.proposal_id = op.proposal_id.clone();
    facts.version = 1;
    facts.content_hash = op.content_hash.clone();
    facts.idempotency_key = op.idempotency_key.clone();
    facts.principal_id = op.decision_principal_id.clone().expect("principal");
    facts.presentation_id = op.presentation_id.clone().expect("presentation");
    facts.challenge_id = op.challenge_id.clone().expect("challenge");
    facts.audience = "unexpected-audience".to_owned();

    assert!(
        validate(&seeded.coordinator, &facts, RequiredAction::Approve).is_err(),
        "first use rejects an unexpected audience"
    );
    assert!(
        seeded
            .coordinator
            .validate_decision_against_op(&facts, &op)
            .is_err(),
        "replay path rejects an unexpected audience"
    );
}

#[test]
fn auth_r1_11_defer_decision_cannot_be_interpreted_as_settlement() {
    let root = TestRoot::create("auth-r1-11");
    let coordinator = empty_coordinator(&root);
    let facts = auth_facts(DecisionActionKind::Defer);
    assert!(validate(&coordinator, &facts, RequiredAction::Approve).is_err());
    assert!(validate(&coordinator, &facts, RequiredAction::Reject).is_err());
}

#[test]
fn auth_r1_12_revise_decision_cannot_be_interpreted_as_settlement() {
    let root = TestRoot::create("auth-r1-12");
    let coordinator = empty_coordinator(&root);
    let facts = auth_facts(DecisionActionKind::Revise);
    assert!(validate(&coordinator, &facts, RequiredAction::Approve).is_err());
    assert!(validate(&coordinator, &facts, RequiredAction::Reject).is_err());
}

#[test]
fn auth_r1_13_rejected_validation_produces_no_mutation() {
    let root = TestRoot::create("auth-r1-13");
    let seeded = seed_operation(
        &root,
        SettlementState::IntentRecorded,
        Arc::new(RecordingSink::default()),
    );
    let op = seeded
        .coordinator
        .store()
        .get_op(&seeded.op_id)
        .expect("op")
        .expect("row");
    let before = (
        op.state.clone(),
        seeded
            .coordinator
            .store()
            .conn
            .query_row("SELECT count(*) FROM decisions", [], |row| {
                row.get::<_, i64>(0)
            })
            .expect("decisions"),
        seeded
            .coordinator
            .store()
            .conn
            .query_row("SELECT count(*) FROM index_jobs", [], |row| {
                row.get::<_, i64>(0)
            })
            .expect("index jobs"),
    );
    let mut facts = auth_facts(DecisionActionKind::Reject);
    facts.proposal_id = op.proposal_id.clone();
    facts.content_hash = op.content_hash.clone();
    facts.idempotency_key = op.idempotency_key.clone();
    assert!(seeded
        .coordinator
        .validate_decision_against_op(&facts, &op)
        .is_err());
    let op_after = seeded
        .coordinator
        .store()
        .get_op(&seeded.op_id)
        .expect("op")
        .expect("row");
    let after = (
        op_after.state.clone(),
        seeded
            .coordinator
            .store()
            .conn
            .query_row("SELECT count(*) FROM decisions", [], |row| {
                row.get::<_, i64>(0)
            })
            .expect("decisions"),
        seeded
            .coordinator
            .store()
            .conn
            .query_row("SELECT count(*) FROM index_jobs", [], |row| {
                row.get::<_, i64>(0)
            })
            .expect("index jobs"),
    );
    assert_eq!(before, after);
}

#[test]
fn auth_r1_14_context_content_must_match_operation() {
    let root = TestRoot::create("auth-r1-14");
    let seeded = seed_operation(
        &root,
        SettlementState::IntentRecorded,
        Arc::new(RecordingSink::default()),
    );
    let op = seeded
        .coordinator
        .store()
        .get_op(&seeded.op_id)
        .expect("op")
        .expect("row");
    let matching = sample_record(&seeded.memory_id, "ws-1");
    seeded
        .coordinator
        .validate_context_against_op(&matching, &op)
        .expect("matching context is accepted");
    let mut different = matching;
    different.content = "different body\n".to_owned();
    compute_and_set_hash(&mut different);
    assert!(
        seeded
            .coordinator
            .validate_context_against_op(&different, &op)
            .is_err(),
        "content that does not match the operation is rejected"
    );
}

#[test]
fn auth_r1_15_self_approval_cannot_resume_operation() {
    let root = TestRoot::create("auth-r1-15");
    let seeded = seed_operation(
        &root,
        SettlementState::IntentRecorded,
        Arc::new(RecordingSink::default()),
    );
    seeded
        .coordinator
        .store()
        .conn
        .execute(
            "UPDATE settlement_ops SET decision_principal_id = ?1 WHERE op_id = ?2",
            rusqlite::params![PROPOSER_PRINCIPAL, seeded.op_id],
        )
        .expect("tamper op principal");
    let op = seeded
        .coordinator
        .store()
        .get_op(&seeded.op_id)
        .expect("op")
        .expect("row");
    let mut facts = auth_facts(DecisionActionKind::Approve);
    facts.proposal_id = op.proposal_id.clone();
    facts.version = 1;
    facts.content_hash = op.content_hash.clone();
    facts.idempotency_key = op.idempotency_key.clone();
    facts.principal_id = PROPOSER_PRINCIPAL.to_owned();
    facts.presentation_id = op.presentation_id.clone().expect("presentation");
    facts.challenge_id = op.challenge_id.clone().expect("challenge");
    facts.audience = op.audience.clone().expect("audience");
    assert!(
        seeded
            .coordinator
            .validate_decision_against_op(&facts, &op)
            .is_err(),
        "the proposer cannot resume their own approval"
    );
}

#[test]
fn unresolved_operation_does_not_corrupt_another_operation() {
    let root = TestRoot::create("recovery-two-ops");
    let mut seeded = seed_operation(
        &root,
        SettlementState::DecisionCommitted,
        Arc::new(RecordingSink::default()),
    );
    let second_op_id = crate::ids::new_uuid7();
    let second_staging = root.path().join("repo").join("second-staging.md");
    std::fs::create_dir_all(second_staging.parent().expect("parent")).expect("parent dir");
    std::fs::write(&second_staging, b"partial second staging").expect("second staging");
    seeded
        .coordinator
        .store()
        .insert_op(&NewSettlementOp {
            op_id: second_op_id.clone(),
            idempotency_key: "op-key-second".to_owned(),
            proposal_id: "prop-second".to_owned(),
            memory_id: "memory-second".to_owned(),
            staging_ref: Some(second_staging.to_string_lossy().into_owned()),
            canonical_ref: Some(
                root.path()
                    .join("repo")
                    .join("second-canonical.md")
                    .to_string_lossy()
                    .into_owned(),
            ),
            content_hash: "c".repeat(64),
            created_at: T1.to_owned(),
            decision_principal_id: None,
            presentation_id: None,
            challenge_id: None,
            audience: None,
            decision_idempotency_key: None,
        })
        .expect("second op");

    let outcomes = seeded.coordinator.recover().expect("recover both");
    assert_eq!(outcomes.len(), 2);
    assert!(outcomes
        .iter()
        .any(|outcome| outcome.status == "recovery_required"));
    assert!(outcomes.iter().any(|outcome| outcome.status == "aborted"));

    let first = seeded
        .coordinator
        .store()
        .get_op(&seeded.op_id)
        .expect("first op")
        .expect("row");
    assert_eq!(first.state, "decision_committed");
    assert!(seeded.staging.exists(), "first operation staging preserved");
    assert!(!seeded.canonical.exists(), "first operation not published");
    let second = seeded
        .coordinator
        .store()
        .get_op(&second_op_id)
        .expect("second op")
        .expect("row");
    assert_eq!(second.state, "aborted");
    assert!(
        !second_staging.exists(),
        "unapproved second staging cleared"
    );
}

// --- R2 indexing eligibility -------------------------------------------------

use crate::operational::IndexJobRow;

struct IndexableFixture {
    coordinator: Coordinator,
    memory_id: String,
    content_hash: String,
    canonical: std::path::PathBuf,
}

fn seed_indexable_memory(root: &TestRoot, sink: Arc<dyn IndexSink>) -> IndexableFixture {
    let seeded = seed_operation(root, SettlementState::Settled, sink);
    std::fs::rename(&seeded.staging, &seeded.canonical).expect("publish");
    seeded
        .coordinator
        .store()
        .mark_registry_active(&seeded.memory_id, T1)
        .expect("activate registry");
    let record = seeded
        .coordinator
        .repo()
        .read("ws-1", None, &seeded.memory_id)
        .expect("read canonical");
    IndexableFixture {
        coordinator: seeded.coordinator,
        memory_id: seeded.memory_id,
        content_hash: record.frontmatter.content_hash,
        canonical: seeded.canonical,
    }
}

fn insert_job(
    coordinator: &Coordinator,
    job_id: &str,
    memory_id: &str,
    content_hash: &str,
    state: &str,
    attempts: i64,
    created_at: &str,
) {
    coordinator
        .store()
        .conn
        .execute(
            "INSERT INTO index_jobs(job_id, memory_id, content_hash, state, attempts, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
            rusqlite::params![job_id, memory_id, content_hash, state, attempts, created_at],
        )
        .expect("insert index job");
}

fn job_of(coordinator: &Coordinator, memory_id: &str, content_hash: &str) -> IndexJobRow {
    coordinator
        .store()
        .get_index_job(memory_id, content_hash)
        .expect("job read")
        .expect("job row")
}

fn seed_registry_for_op(coordinator: &Coordinator, op: &NewSettlementOp) -> RegistryUpsert {
    let canonical = coordinator
        .repo()
        .path_for("ws-1", None, &op.memory_id)
        .expect("canonical path");
    let registry = RegistryUpsert {
        memory_id: op.memory_id.clone(),
        workspace_id: "ws-1".to_owned(),
        project_id: None,
        scope: "workspace".to_owned(),
        lifecycle: "active".to_owned(),
        content_hash: op.content_hash.clone(),
        file_ref: coordinator.repo().relative_ref(&canonical),
        proposal_id: Some(op.proposal_id.clone()),
        created_at: T1.to_owned(),
        updated_at: T1.to_owned(),
    };
    coordinator
        .store()
        .upsert_registry_committing(&registry)
        .expect("registry");
    registry
}

#[test]
fn idx_r2_01_active_eligible_memory_is_indexed() {
    let root = TestRoot::create("idx-r2-01");
    let sink = Arc::new(RecordingSink::default());
    let mut fixture = seed_indexable_memory(&root, sink.clone());
    insert_job(
        &fixture.coordinator,
        "job-01",
        &fixture.memory_id,
        &fixture.content_hash,
        "pending",
        0,
        T1,
    );
    assert_eq!(fixture.coordinator.sync_index_jobs().expect("sync"), 1);
    assert_eq!(
        sink.calls(),
        vec![(fixture.memory_id.clone(), fixture.content_hash.clone())],
        "exactly the validated identity and hash reach the sink"
    );
    assert_eq!(
        job_of(
            &fixture.coordinator,
            &fixture.memory_id,
            &fixture.content_hash
        )
        .state,
        "done"
    );
}

#[test]
fn idx_r2_02_previously_failed_job_is_retried_successfully() {
    let root = TestRoot::create("idx-r2-02");
    let sink = Arc::new(RecordingSink::default());
    let mut fixture = seed_indexable_memory(&root, sink.clone());
    insert_job(
        &fixture.coordinator,
        "job-02",
        &fixture.memory_id,
        &fixture.content_hash,
        "failed",
        1,
        T1,
    );
    assert_eq!(fixture.coordinator.sync_index_jobs().expect("sync"), 1);
    assert_eq!(sink.calls().len(), 1);
    assert_eq!(
        job_of(
            &fixture.coordinator,
            &fixture.memory_id,
            &fixture.content_hash
        )
        .state,
        "done"
    );
}

#[test]
fn idx_r2_03_missing_registry_prevents_indexing() {
    let root = TestRoot::create("idx-r2-03");
    let sink = Arc::new(RecordingSink::default());
    let mut fixture = seed_indexable_memory(&root, sink.clone());
    fixture
        .coordinator
        .store()
        .conn
        .execute(
            "DELETE FROM memory_registry WHERE memory_id = ?1",
            rusqlite::params![fixture.memory_id],
        )
        .expect("remove registry");
    insert_job(
        &fixture.coordinator,
        "job-03",
        &fixture.memory_id,
        &fixture.content_hash,
        "pending",
        0,
        T1,
    );
    fixture.coordinator.sync_index_jobs().expect("sync");
    assert!(sink.calls().is_empty());
    let job = job_of(
        &fixture.coordinator,
        &fixture.memory_id,
        &fixture.content_hash,
    );
    assert_ne!(job.state, "done");
    assert!(job.last_error.unwrap_or_default().contains("registry"));
}

#[test]
fn idx_r2_04_inactive_registry_prevents_indexing() {
    let root = TestRoot::create("idx-r2-04");
    let sink = Arc::new(RecordingSink::default());
    let mut fixture = seed_indexable_memory(&root, sink.clone());
    fixture
        .coordinator
        .store()
        .conn
        .execute(
            "UPDATE memory_registry SET state = 'committing' WHERE memory_id = ?1",
            rusqlite::params![fixture.memory_id],
        )
        .expect("set committing");
    insert_job(
        &fixture.coordinator,
        "job-04",
        &fixture.memory_id,
        &fixture.content_hash,
        "pending",
        0,
        T1,
    );
    fixture.coordinator.sync_index_jobs().expect("sync");
    assert!(sink.calls().is_empty());
    assert_ne!(
        job_of(
            &fixture.coordinator,
            &fixture.memory_id,
            &fixture.content_hash
        )
        .state,
        "done"
    );
}

#[test]
fn idx_r2_05_unsupported_registry_state_prevents_indexing() {
    let root = TestRoot::create("idx-r2-05");
    let sink = Arc::new(RecordingSink::default());
    let mut fixture = seed_indexable_memory(&root, sink.clone());
    fixture
        .coordinator
        .store()
        .conn
        .execute(
            "UPDATE memory_registry SET state = 'tombstoned' WHERE memory_id = ?1",
            rusqlite::params![fixture.memory_id],
        )
        .expect("set tombstoned");
    insert_job(
        &fixture.coordinator,
        "job-05",
        &fixture.memory_id,
        &fixture.content_hash,
        "pending",
        0,
        T1,
    );
    fixture.coordinator.sync_index_jobs().expect("sync");
    assert!(sink.calls().is_empty());
}

#[test]
fn idx_r2_06_ineligible_lifecycle_prevents_indexing() {
    let root = TestRoot::create("idx-r2-06");
    let sink = Arc::new(RecordingSink::default());
    let mut fixture = seed_indexable_memory(&root, sink.clone());
    let mut record = fixture
        .coordinator
        .repo()
        .read("ws-1", None, &fixture.memory_id)
        .expect("read");
    record.frontmatter.lifecycle = Lifecycle::Archived;
    std::fs::write(&fixture.canonical, serialize(&record).expect("serialize")).expect("write");
    insert_job(
        &fixture.coordinator,
        "job-06",
        &fixture.memory_id,
        &fixture.content_hash,
        "pending",
        0,
        T1,
    );
    fixture.coordinator.sync_index_jobs().expect("sync");
    assert!(sink.calls().is_empty());
}

#[test]
fn idx_r2_07_job_memory_identity_mismatch_prevents_indexing() {
    let root = TestRoot::create("idx-r2-07");
    let sink = Arc::new(RecordingSink::default());
    let mut fixture = seed_indexable_memory(&root, sink.clone());
    insert_job(
        &fixture.coordinator,
        "job-07",
        "other-memory",
        &fixture.content_hash,
        "pending",
        0,
        T1,
    );
    fixture.coordinator.sync_index_jobs().expect("sync");
    assert!(sink.calls().is_empty());
    assert_ne!(
        job_of(&fixture.coordinator, "other-memory", &fixture.content_hash).state,
        "done"
    );
}

#[test]
fn idx_r2_08_stale_job_content_hash_prevents_indexing() {
    let root = TestRoot::create("idx-r2-08");
    let sink = Arc::new(RecordingSink::default());
    let mut fixture = seed_indexable_memory(&root, sink.clone());
    let stale = "d".repeat(64);
    insert_job(
        &fixture.coordinator,
        "job-08",
        &fixture.memory_id,
        &stale,
        "pending",
        0,
        T1,
    );
    fixture.coordinator.sync_index_jobs().expect("sync");
    assert!(sink.calls().is_empty());
    assert_ne!(
        job_of(&fixture.coordinator, &fixture.memory_id, &stale).state,
        "done"
    );
}

#[test]
fn idx_r2_09_registry_hash_inconsistent_with_canonical_prevents_indexing() {
    let root = TestRoot::create("idx-r2-09");
    let sink = Arc::new(RecordingSink::default());
    let mut fixture = seed_indexable_memory(&root, sink.clone());
    let wrong = "d".repeat(64);
    fixture
        .coordinator
        .store()
        .conn
        .execute(
            "UPDATE memory_registry SET content_hash = ?1 WHERE memory_id = ?2",
            rusqlite::params![wrong, fixture.memory_id],
        )
        .expect("set wrong registry hash");
    insert_job(
        &fixture.coordinator,
        "job-09",
        &fixture.memory_id,
        &wrong,
        "pending",
        0,
        T1,
    );
    fixture.coordinator.sync_index_jobs().expect("sync");
    assert!(sink.calls().is_empty());
}

#[test]
fn idx_r2_10_modified_body_with_unchanged_frontmatter_hash_prevents_indexing() {
    let root = TestRoot::create("idx-r2-10");
    let sink = Arc::new(RecordingSink::default());
    let mut fixture = seed_indexable_memory(&root, sink.clone());
    let original = std::fs::read_to_string(&fixture.canonical).expect("read text");
    let edited = original.replace(BODY.trim_end(), "Edited body without a hash update.");
    assert_ne!(edited, original);
    std::fs::write(&fixture.canonical, edited).expect("external edit");
    let before = std::fs::read(&fixture.canonical).expect("bytes");
    insert_job(
        &fixture.coordinator,
        "job-10",
        &fixture.memory_id,
        &fixture.content_hash,
        "pending",
        0,
        T1,
    );
    fixture.coordinator.sync_index_jobs().expect("sync");
    assert!(sink.calls().is_empty());
    assert_eq!(
        std::fs::read(&fixture.canonical).expect("bytes after"),
        before,
        "ineligible indexing must not modify canonical content"
    );
    assert_ne!(
        job_of(
            &fixture.coordinator,
            &fixture.memory_id,
            &fixture.content_hash
        )
        .state,
        "done"
    );
}

#[test]
fn idx_r2_11_inconsistent_workspace_binding_prevents_indexing() {
    let root = TestRoot::create("idx-r2-11");
    let sink = Arc::new(RecordingSink::default());
    let mut fixture = seed_indexable_memory(&root, sink.clone());
    fixture
        .coordinator
        .store()
        .conn
        .execute(
            "UPDATE memory_registry SET workspace_id = 'ws-other' WHERE memory_id = ?1",
            rusqlite::params![fixture.memory_id],
        )
        .expect("set wrong workspace");
    insert_job(
        &fixture.coordinator,
        "job-11",
        &fixture.memory_id,
        &fixture.content_hash,
        "pending",
        0,
        T1,
    );
    fixture.coordinator.sync_index_jobs().expect("sync");
    assert!(sink.calls().is_empty());
}

#[test]
fn idx_r2_12_inconsistent_scope_binding_prevents_indexing() {
    let root = TestRoot::create("idx-r2-12");
    let sink = Arc::new(RecordingSink::default());
    let mut fixture = seed_indexable_memory(&root, sink.clone());
    fixture
        .coordinator
        .store()
        .conn
        .execute(
            "UPDATE memory_registry SET scope = 'project' WHERE memory_id = ?1",
            rusqlite::params![fixture.memory_id],
        )
        .expect("set wrong scope");
    insert_job(
        &fixture.coordinator,
        "job-12",
        &fixture.memory_id,
        &fixture.content_hash,
        "pending",
        0,
        T1,
    );
    fixture.coordinator.sync_index_jobs().expect("sync");
    assert!(sink.calls().is_empty());
}

#[test]
fn idx_r2_13_missing_or_malformed_canonical_prevents_indexing() {
    let root = TestRoot::create("idx-r2-13");
    let sink = Arc::new(RecordingSink::default());
    let mut fixture = seed_indexable_memory(&root, sink.clone());
    insert_job(
        &fixture.coordinator,
        "job-13",
        &fixture.memory_id,
        &fixture.content_hash,
        "pending",
        0,
        T1,
    );
    std::fs::remove_file(&fixture.canonical).expect("remove canonical");
    fixture.coordinator.sync_index_jobs().expect("sync missing");
    assert!(sink.calls().is_empty());

    std::fs::write(&fixture.canonical, b"not a memory").expect("write malformed");
    let before = std::fs::read(&fixture.canonical).expect("bytes");
    fixture
        .coordinator
        .sync_index_jobs()
        .expect("sync malformed");
    assert!(sink.calls().is_empty());
    assert_eq!(
        std::fs::read(&fixture.canonical).expect("bytes after"),
        before,
        "malformed canonical is never repaired by indexing"
    );
}

#[test]
fn idx_r2_14_pending_job_for_staged_operation_is_not_indexed() {
    let root = TestRoot::create("idx-r2-14");
    let sink = Arc::new(RecordingSink::default());
    let mut seeded = seed_operation(&root, SettlementState::Staged, sink.clone());
    let op = seeded
        .coordinator
        .store()
        .get_op(&seeded.op_id)
        .expect("op")
        .expect("row");
    let template = NewSettlementOp {
        op_id: op.op_id.clone(),
        idempotency_key: op.idempotency_key.clone(),
        proposal_id: op.proposal_id.clone(),
        memory_id: op.memory_id.clone(),
        staging_ref: op.staging_ref.clone(),
        canonical_ref: op.canonical_ref.clone(),
        content_hash: op.content_hash.clone(),
        created_at: op.created_at.clone(),
        decision_principal_id: op.decision_principal_id.clone(),
        presentation_id: op.presentation_id.clone(),
        challenge_id: op.challenge_id.clone(),
        audience: op.audience.clone(),
        decision_idempotency_key: op.decision_idempotency_key.clone(),
    };
    seed_registry_for_op(&seeded.coordinator, &template);
    insert_job(
        &seeded.coordinator,
        "job-14",
        &op.memory_id,
        &op.content_hash,
        "pending",
        0,
        T1,
    );
    seeded.coordinator.sync_index_jobs().expect("sync");
    assert!(sink.calls().is_empty());
}

#[test]
fn idx_r2_15_failed_job_for_decision_committed_operation_is_not_indexed() {
    let root = TestRoot::create("idx-r2-15");
    let sink = Arc::new(RecordingSink::default());
    let mut seeded = seed_operation(&root, SettlementState::DecisionCommitted, sink.clone());
    let op = seeded
        .coordinator
        .store()
        .get_op(&seeded.op_id)
        .expect("op")
        .expect("row");
    insert_job(
        &seeded.coordinator,
        "job-15",
        &op.memory_id,
        &op.content_hash,
        "failed",
        1,
        T1,
    );
    seeded.coordinator.sync_index_jobs().expect("sync");
    assert!(sink.calls().is_empty());
    assert_ne!(
        job_of(&seeded.coordinator, &op.memory_id, &op.content_hash).state,
        "done"
    );
}

#[test]
fn idx_r2_16_17_file_published_inactive_memory_is_not_indexed() {
    for (label, state) in [("16", "pending"), ("17", "failed")] {
        let root = TestRoot::create(&format!("idx-r2-{label}"));
        let sink = Arc::new(RecordingSink::default());
        let mut seeded = seed_operation(&root, SettlementState::FilePublished, sink.clone());
        std::fs::rename(&seeded.staging, &seeded.canonical).expect("publish");
        let op = seeded
            .coordinator
            .store()
            .get_op(&seeded.op_id)
            .expect("op")
            .expect("row");
        insert_job(
            &seeded.coordinator,
            &format!("job-{label}"),
            &op.memory_id,
            &op.content_hash,
            state,
            0,
            T1,
        );
        seeded.coordinator.sync_index_jobs().expect("sync");
        assert!(sink.calls().is_empty(), "case {label} must not index");
        assert_ne!(
            job_of(&seeded.coordinator, &op.memory_id, &op.content_hash).state,
            "done"
        );
    }
}

#[test]
fn idx_r2_18_inconsistent_settlement_and_registry_fails_closed() {
    let root = TestRoot::create("idx-r2-18");
    let sink = Arc::new(RecordingSink::default());
    let mut seeded = seed_operation(&root, SettlementState::Settled, sink.clone());
    std::fs::rename(&seeded.staging, &seeded.canonical).expect("publish");
    let op = seeded
        .coordinator
        .store()
        .get_op(&seeded.op_id)
        .expect("op")
        .expect("row");
    // Registry stays committing while the operation is settled.
    insert_job(
        &seeded.coordinator,
        "job-18",
        &op.memory_id,
        &op.content_hash,
        "pending",
        0,
        T1,
    );
    seeded.coordinator.sync_index_jobs().expect("sync");
    assert!(sink.calls().is_empty());
}

#[test]
fn idx_r2_19_aborted_operation_is_not_indexed() {
    let root = TestRoot::create("idx-r2-19");
    let sink = Arc::new(RecordingSink::default());
    let mut seeded = seed_operation(&root, SettlementState::Aborted, sink.clone());
    let op = seeded
        .coordinator
        .store()
        .get_op(&seeded.op_id)
        .expect("op")
        .expect("row");
    insert_job(
        &seeded.coordinator,
        "job-19",
        &op.memory_id,
        &op.content_hash,
        "pending",
        0,
        T1,
    );
    seeded.coordinator.sync_index_jobs().expect("sync");
    assert!(sink.calls().is_empty());
}

#[test]
fn idx_r2_20_repeated_unresolved_sync_has_no_effect_and_no_activation() {
    let root = TestRoot::create("idx-r2-20");
    let sink = Arc::new(RecordingSink::default());
    let mut seeded = seed_operation(&root, SettlementState::FilePublished, sink.clone());
    std::fs::rename(&seeded.staging, &seeded.canonical).expect("publish");
    let op = seeded
        .coordinator
        .store()
        .get_op(&seeded.op_id)
        .expect("op")
        .expect("row");
    insert_job(
        &seeded.coordinator,
        "job-20",
        &op.memory_id,
        &op.content_hash,
        "pending",
        0,
        T1,
    );
    for _ in 0..3 {
        seeded.coordinator.sync_index_jobs().expect("sync");
        assert!(sink.calls().is_empty());
        let registry = seeded
            .coordinator
            .store()
            .get_registry(&op.memory_id)
            .expect("registry")
            .expect("row");
        assert_eq!(registry.state, "committing", "sync never activates");
        let op_now = seeded
            .coordinator
            .store()
            .get_op(&seeded.op_id)
            .expect("op")
            .expect("row");
        assert_eq!(
            op_now.state, "file_published",
            "sync never advances settlement"
        );
    }
}

#[test]
fn idx_r2_21_sink_failure_preserves_readability_and_retry() {
    let root = TestRoot::create("idx-r2-21");
    let sink = Arc::new(FlakySink::default());
    let mut fixture = seed_indexable_memory(&root, sink.clone());
    insert_job(
        &fixture.coordinator,
        "job-21",
        &fixture.memory_id,
        &fixture.content_hash,
        "pending",
        0,
        T1,
    );
    fixture
        .coordinator
        .sync_index_jobs()
        .expect("first sync fails");
    let job = job_of(
        &fixture.coordinator,
        &fixture.memory_id,
        &fixture.content_hash,
    );
    assert_eq!(job.state, "failed");
    assert_eq!(job.attempts, 1);
    assert!(fixture
        .coordinator
        .readable_memory("ws-1", None, &fixture.memory_id)
        .expect("readable")
        .is_some());

    fixture
        .coordinator
        .sync_index_jobs()
        .expect("second sync succeeds");
    let job = job_of(
        &fixture.coordinator,
        &fixture.memory_id,
        &fixture.content_hash,
    );
    assert_eq!(job.state, "done");
    assert_eq!(sink.calls.lock().expect("calls").len(), 1);
}

#[test]
fn idx_r2_23_ineligible_indexing_alters_no_authoritative_record() {
    let root = TestRoot::create("idx-r2-23");
    let sink = Arc::new(RecordingSink::default());
    let mut fixture = seed_indexable_memory(&root, sink.clone());
    fixture
        .coordinator
        .store()
        .conn
        .execute(
            "UPDATE memory_registry SET state = 'committing' WHERE memory_id = ?1",
            rusqlite::params![fixture.memory_id],
        )
        .expect("set committing");
    insert_job(
        &fixture.coordinator,
        "job-23",
        &fixture.memory_id,
        &fixture.content_hash,
        "pending",
        0,
        T1,
    );
    let snapshot = |coordinator: &Coordinator| -> (String, String, i64, i64) {
        (
            coordinator
                .store()
                .get_proposal("prop-recovery")
                .expect("proposal")
                .expect("row")
                .status,
            coordinator
                .store()
                .get_registry(&fixture.memory_id)
                .expect("registry")
                .expect("row")
                .state,
            coordinator
                .store()
                .conn
                .query_row("SELECT count(*) FROM decisions", [], |row| {
                    row.get::<_, i64>(0)
                })
                .expect("decisions"),
            coordinator
                .store()
                .conn
                .query_row("SELECT count(*) FROM audit_events", [], |row| {
                    row.get::<_, i64>(0)
                })
                .expect("audits"),
        )
    };
    let before = snapshot(&fixture.coordinator);
    fixture.coordinator.sync_index_jobs().expect("sync");
    let after = snapshot(&fixture.coordinator);
    assert_eq!(
        before, after,
        "no proposal, decision, audit or registry change"
    );
    assert!(sink.calls().is_empty());
}

#[test]
fn idx_r2_25_eligible_job_runs_beside_unrelated_ineligible_job() {
    let root = TestRoot::create("idx-r2-25");
    let sink = Arc::new(RecordingSink::default());
    let mut fixture = seed_indexable_memory(&root, sink.clone());
    let ghost_hash = "e".repeat(64);
    insert_job(
        &fixture.coordinator,
        "job-ghost",
        "ghost-memory",
        &ghost_hash,
        "pending",
        0,
        "2025-01-01T00:00:00Z",
    );
    insert_job(
        &fixture.coordinator,
        "job-25",
        &fixture.memory_id,
        &fixture.content_hash,
        "pending",
        0,
        T1,
    );
    assert_eq!(fixture.coordinator.sync_index_jobs().expect("sync"), 2);
    assert_eq!(
        sink.calls(),
        vec![(fixture.memory_id.clone(), fixture.content_hash.clone())]
    );
    assert_eq!(
        job_of(
            &fixture.coordinator,
            &fixture.memory_id,
            &fixture.content_hash
        )
        .state,
        "done"
    );
}

#[test]
fn idx_r2_26_completed_job_is_not_reindexed() {
    let root = TestRoot::create("idx-r2-26");
    let sink = Arc::new(RecordingSink::default());
    let mut fixture = seed_indexable_memory(&root, sink.clone());
    insert_job(
        &fixture.coordinator,
        "job-26",
        &fixture.memory_id,
        &fixture.content_hash,
        "pending",
        0,
        T1,
    );
    assert_eq!(fixture.coordinator.sync_index_jobs().expect("sync"), 1);
    assert_eq!(
        fixture.coordinator.sync_index_jobs().expect("second sync"),
        0
    );
    assert_eq!(sink.calls().len(), 1, "done job is not reindexed");
}

#[test]
fn idx_r2_27_ineligible_batch_cannot_starve_an_eligible_job() {
    let root = TestRoot::create("idx-r2-27");
    let sink = Arc::new(RecordingSink::default());
    let mut fixture = seed_indexable_memory(&root, sink.clone());
    for index in 0..101 {
        insert_job(
            &fixture.coordinator,
            &format!("job-starve-{index:03}"),
            &format!("missing-memory-{index:03}"),
            &format!("{index:064x}"),
            "pending",
            0,
            "2025-01-01T00:00:00Z",
        );
    }
    insert_job(
        &fixture.coordinator,
        "job-eligible",
        &fixture.memory_id,
        &fixture.content_hash,
        "pending",
        0,
        T1,
    );
    assert_eq!(
        fixture.coordinator.sync_index_jobs().expect("first batch"),
        100
    );
    let second = fixture.coordinator.sync_index_jobs().expect("second batch");
    assert!(second <= 100, "synchronization stays bounded, got {second}");
    assert_eq!(
        job_of(
            &fixture.coordinator,
            &fixture.memory_id,
            &fixture.content_hash
        )
        .state,
        "done",
        "attempts ordering lets the eligible job through"
    );
    assert_eq!(sink.calls().len(), 1);
}
