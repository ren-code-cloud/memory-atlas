//! MVP-03B indexing ledger tests (IDX-01..IDX-09, storage half).
//!
//! Every test uses a real temporary deployment, a synthetic account and
//! the accepted publish flow. No production database or credential is
//! touched. Direct SQLite writes stage only clock states (backdating a
//! lease or a backoff) that production code deliberately cannot reach.

use std::path::PathBuf;
use std::sync::Arc;

use ma_identity::approval_store::{Choice, Command, Outcome};
use ma_identity::SessionSecret;
use rusqlite::{params, Connection};

use super::super::personal::{Change, Draft, Error as PersonalError, Request, Response};
use super::super::tests::{database_path, opened_layout, BindingFixture};
use super::super::PersonalRepositoryService;
use super::*;
use crate::{new_uuid7, EmbeddingIdentity, Normalization};

fn identity(revision: &str) -> EmbeddingIdentity {
    EmbeddingIdentity::new(
        "ollama",
        "nomic-embed-text",
        revision,
        768,
        "plain-v1",
        Normalization::L2 { epsilon: 1e-12 },
    )
    .expect("valid identity")
}

fn draft(content: &str) -> Draft {
    Draft {
        content: content.into(),
        summary: "summary".into(),
        knowledge_type: "lesson".into(),
        title: "Title".into(),
        importance: "medium".into(),
        confidence: 0.9,
        ..Draft::default()
    }
}

struct Fixture {
    service: PersonalRepositoryService,
    session: SessionSecret,
    root: PathBuf,
    #[allow(dead_code)]
    fixture: BindingFixture,
    space: String,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        Self::with_identity(tag, identity("rev-a"))
    }

    fn with_identity(tag: &str, identity: EmbeddingIdentity) -> Self {
        Self::build(tag, identity, true)
    }

    fn with_default_identity(tag: &str) -> Self {
        Self::build(tag, EmbeddingIdentity::local_default(), false)
    }

    fn build(tag: &str, identity: EmbeddingIdentity, configure_identity: bool) -> Self {
        let mut fixture = BindingFixture::create(tag);
        let (root, _) = opened_layout(&fixture, &fixture.binding());
        let session = SessionSecret::from_presented(fixture.session_secret()).unwrap();
        let authority = Arc::new(fixture.take_authority());
        let service =
            PersonalRepositoryService::new(fixture.deployment().clone(), authority).unwrap();
        let space = identity.space_key();
        if configure_identity {
            service.configure_indexing_identity(Some(identity));
        }
        Self {
            service,
            session,
            root,
            fixture,
            space,
        }
    }

    async fn run(&self, request: Request) -> std::result::Result<Response, PersonalError> {
        self.service.memory(&self.session, request).await
    }

    async fn decide(&self, review: &super::super::personal::Review, action: Choice) -> String {
        let mut candidate = review.candidate();
        candidate.action = action;
        let Outcome::Presented(prompt) = self
            .service
            .approval(&self.session, Command::Present(candidate))
            .await
            .unwrap()
        else {
            panic!("expected Presented");
        };
        let Outcome::Committed(receipt) = self
            .service
            .approval(
                &self.session,
                Command::Decide {
                    prompt,
                    request: new_uuid7(),
                },
            )
            .await
            .unwrap()
        else {
            panic!("expected Committed");
        };
        receipt.operation
    }

    async fn publish(&self, change: Change) -> (String, i64) {
        let Response::Prepared(review) = self.run(Request::Prepare(change)).await.unwrap() else {
            panic!("expected Prepared");
        };
        let operation = self.decide(&review, Choice::Approve).await;
        let Response::Saved { memory, revision } = self
            .run(Request::Publish { review, operation })
            .await
            .unwrap()
        else {
            panic!("expected Saved");
        };
        (memory, revision)
    }

    async fn create(&self, body: &str) -> (String, i64) {
        self.publish(Change::Create {
            project: Some("proj".into()),
            draft: draft(body),
        })
        .await
    }

    async fn read(&self, memory: &str) -> Box<super::super::personal::Document> {
        let Response::Document(document) = self
            .run(Request::Read {
                memory: memory.into(),
            })
            .await
            .unwrap()
        else {
            panic!("expected Document");
        };
        document
    }

    fn db(&self) -> Connection {
        let conn = Connection::open(database_path(&self.root)).expect("open repository db");
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        conn
    }

    /// Stages a clock state production code cannot reach: moves every
    /// lease expiry / next-attempt time of one job into the past.
    fn backdate_job(&self, job_key: &str) {
        let conn = self.db();
        conn.execute(
            "UPDATE personal_index_jobs \
             SET lease_expires_at='2000-01-01T00:00:00Z', next_attempt_at='2000-01-01T00:00:00Z' \
             WHERE job_key=?1",
            params![job_key],
        )
        .expect("backdate");
    }

    async fn principal(&self) -> IndexingPrincipal {
        self.service
            .indexing_principal(&self.session)
            .await
            .expect("mint principal")
    }

    async fn index(
        &self,
        principal: &IndexingPrincipal,
        command: IndexingCommand,
    ) -> std::result::Result<IndexingResponse, IndexingError> {
        self.service.indexing(principal, command).await
    }

    async fn claim_one(&self, principal: &IndexingPrincipal, space: &str) -> Option<IndexJob> {
        match self
            .index(
                principal,
                IndexingCommand::Claim {
                    space_key: space.to_owned(),
                    limit: 2,
                    lease_seconds: 120,
                },
            )
            .await
            .expect("claim")
        {
            IndexingResponse::Claimed(mut jobs) => {
                assert!(jobs.len() <= 2, "claim batch bound");
                jobs.pop()
            }
            other => panic!("expected Claimed, got {other:?}"),
        }
    }

    async fn status(&self, principal: &IndexingPrincipal) -> IndexingStatus {
        match self
            .index(principal, IndexingCommand::Status)
            .await
            .expect("status")
        {
            IndexingResponse::Status(status) => status,
            other => panic!("expected Status, got {other:?}"),
        }
    }

    async fn readiness(&self, principal: &IndexingPrincipal, space: &str) -> (usize, usize) {
        match self
            .index(
                principal,
                IndexingCommand::SemanticReadiness {
                    space_key: space.to_owned(),
                },
            )
            .await
            .expect("readiness")
        {
            IndexingResponse::SemanticReadiness {
                active_heads,
                ready_heads,
            } => (active_heads, ready_heads),
            other => panic!("expected SemanticReadiness, got {other:?}"),
        }
    }

    async fn complete_one(&self, principal: &IndexingPrincipal, space: &str) {
        let job = self
            .claim_one(principal, space)
            .await
            .expect("one claimable job");
        let lease = job.lease_id.clone().expect("lease");
        match self
            .index(
                principal,
                IndexingCommand::LoadForEmbed {
                    job_key: job.job_key.clone(),
                    lease_id: lease.clone(),
                },
            )
            .await
            .expect("load")
        {
            IndexingResponse::Loaded { .. } => {}
            other => panic!("expected Loaded, got {other:?}"),
        }
        match self
            .index(
                principal,
                IndexingCommand::CompleteEmbed {
                    job_key: job.job_key.clone(),
                    lease_id: lease,
                    space_key: space.to_owned(),
                },
            )
            .await
            .expect("complete")
        {
            IndexingResponse::Done => {}
            other => panic!("expected Done, got {other:?}"),
        }
    }
}

// -- pure policy -------------------------------------------------------------------

#[test]
fn backoff_doubles_to_cap_and_dead_letter_at_max_attempts() {
    assert_eq!(backoff_seconds(1), 5);
    assert_eq!(backoff_seconds(2), 10);
    assert_eq!(backoff_seconds(3), 20);
    assert_eq!(backoff_seconds(4), 40);
    assert_eq!(backoff_seconds(5), 80);
    assert_eq!(backoff_seconds(50), 300);
    assert_eq!(retry_state(1), IndexJobState::FailedRetryable);
    assert_eq!(
        retry_state(MAX_ATTEMPTS - 1),
        IndexJobState::FailedRetryable
    );
    assert_eq!(retry_state(MAX_ATTEMPTS), IndexJobState::DeadLetter);
}

#[test]
fn lease_expiry_is_fail_closed_and_timestamp_math_is_exact() {
    assert!(lease_expired(
        "2026-01-01T00:00:00Z",
        "2026-01-01T00:00:00Z"
    ));
    assert!(lease_expired(
        "2026-01-01T00:00:00Z",
        "2026-01-01T00:00:01Z"
    ));
    assert!(!lease_expired(
        "2026-01-01T00:01:00Z",
        "2026-01-01T00:00:00Z"
    ));
    assert!(lease_expired("not-a-time", "2026-01-01T00:00:00Z"));
    assert_eq!(
        add_seconds("2026-01-01T23:59:30Z", 60).as_deref(),
        Some("2026-01-02T00:00:30Z")
    );
    assert_eq!(add_seconds("bogus", 5), None);
}

#[test]
fn error_codes_are_allowlisted() {
    assert_eq!(sanitized_error_code("unavailable"), "unavailable");
    assert_eq!(sanitized_error_code("timeout"), "timeout");
    assert_eq!(sanitized_error_code("some raw driver text"), "internal");
    assert_eq!(sanitized_error_code(""), "internal");
}

// -- IDX-03/IDX-01: scheduling at publish, restricted authority ----------------------

#[tokio::test]
async fn idx03_publish_schedules_embed_job_and_principal_claims_it() {
    let f = Fixture::new("idx03-publish");
    let (memory, revision) = f.create("embeddable body one").await;
    assert_eq!(revision, 1);
    let principal = f.principal().await;
    assert_eq!(principal.generation(), 1);
    assert_eq!(principal.namespace().len(), 64);

    let status = f.status(&principal).await;
    assert_eq!(status.counts.pending, 1, "publish scheduled one embed job");

    let job = f.claim_one(&principal, &f.space).await.expect("one job");
    assert_eq!(job.memory, memory);
    assert_eq!(job.revision, 1);
    assert_eq!(job.kind, IndexJobKind::Embed);
    assert_eq!(job.state, IndexJobState::Running);
    assert_eq!(job.attempts, 1);
    let lease = job.lease_id.clone().expect("lease");

    let loaded = f
        .index(
            &principal,
            IndexingCommand::LoadForEmbed {
                job_key: job.job_key.clone(),
                lease_id: lease.clone(),
            },
        )
        .await
        .expect("load");
    let IndexingResponse::Loaded { text } = loaded else {
        panic!("expected Loaded");
    };
    assert!(text.contains("embeddable body one"), "verified text loaded");

    match f
        .index(
            &principal,
            IndexingCommand::CompleteEmbed {
                job_key: job.job_key.clone(),
                lease_id: lease.clone(),
                space_key: f.space.clone(),
            },
        )
        .await
    {
        Ok(IndexingResponse::Done) => {}
        other => panic!("expected Done, got {other:?}"),
    }
    // Duplicate completion converges (IDX-04).
    match f
        .index(
            &principal,
            IndexingCommand::CompleteEmbed {
                job_key: job.job_key.clone(),
                lease_id: lease,
                space_key: f.space.clone(),
            },
        )
        .await
    {
        Ok(IndexingResponse::Done) => {}
        other => panic!("duplicate completion: {other:?}"),
    }
    let status = f.status(&principal).await;
    assert_eq!(status.counts.succeeded, 1);
    assert_eq!(status.counts.running, 0);
}

#[tokio::test]
async fn idx01_wrong_repository_generation_and_namespace_are_rejected() {
    let f = Fixture::new("idx01-authority");
    let other = Fixture::new("idx01-authority-other");
    f.create("authority body").await;
    let principal = f.principal().await;
    let _ = other.principal().await;

    // Repo B's principal against repo A's service: unknown repository.
    let foreign = other.principal().await;
    assert_ne!(foreign.repository_id(), principal.repository_id());
    assert_eq!(
        f.index(
            &foreign,
            IndexingCommand::Claim {
                space_key: f.space.clone(),
                limit: 1,
                lease_seconds: 60,
            },
        )
        .await,
        Err(IndexingError::Denied)
    );

    // Forged generation on the right repository fails closed on the worker.
    let forged = IndexingPrincipal {
        generation: principal.generation() + 9,
        ..principal.clone()
    };
    assert_eq!(
        f.index(
            &forged,
            IndexingCommand::Claim {
                space_key: f.space.clone(),
                limit: 1,
                lease_seconds: 60,
            },
        )
        .await,
        Err(IndexingError::StaleGeneration)
    );

    // Forged namespace is rejected before dispatch.
    let wrong_namespace = IndexingPrincipal {
        namespace: "f".repeat(64),
        ..principal.clone()
    };
    assert_eq!(
        f.index(
            &wrong_namespace,
            IndexingCommand::Claim {
                space_key: f.space.clone(),
                limit: 1,
                lease_seconds: 60,
            },
        )
        .await,
        Err(IndexingError::Denied)
    );

    // The second repository sees none of the first's jobs (IDX-01 isolation,
    // storage half; LanceDB namespace isolation is proven in ma-server).
    let other_status = other.status(&other.principal().await).await;
    assert_eq!(other_status.counts.pending, 0);
}

#[tokio::test]
async fn idx01_revocation_stops_claim_and_completion_until_reenabled() {
    let f = Fixture::new("idx01-revoke");
    f.create("revocable body").await;
    let principal = f.principal().await;
    let job = f.claim_one(&principal, &f.space).await.expect("claimed");
    let lease = job.lease_id.clone().expect("lease");

    let Response::IndexingControl {
        revoked,
        generation,
    } = f.run(Request::RevokeIndexing).await.expect("revoke")
    else {
        panic!("expected IndexingControl");
    };
    assert!(revoked);
    assert_eq!(generation, principal.generation() + 1);

    // Already-claimed work fails closed at completion.
    assert_eq!(
        f.index(
            &principal,
            IndexingCommand::CompleteEmbed {
                job_key: job.job_key.clone(),
                lease_id: lease.clone(),
                space_key: f.space.clone(),
            },
        )
        .await,
        Err(IndexingError::Revoked)
    );
    // New claims stop immediately.
    assert_eq!(
        f.index(
            &principal,
            IndexingCommand::Claim {
                space_key: f.space.clone(),
                limit: 1,
                lease_seconds: 60,
            },
        )
        .await,
        Err(IndexingError::Revoked)
    );

    let Response::IndexingControl { revoked, .. } =
        f.run(Request::ReenableIndexing).await.expect("reenable")
    else {
        panic!("expected IndexingControl");
    };
    assert!(!revoked);
    // The pre-revocation principal stays stale; a refreshed one works.
    assert_eq!(
        f.index(
            &principal,
            IndexingCommand::Claim {
                space_key: f.space.clone(),
                limit: 1,
                lease_seconds: 60,
            },
        )
        .await,
        Err(IndexingError::StaleGeneration)
    );
    let refreshed = f
        .service
        .refresh_indexing_principal(&principal)
        .await
        .expect("refresh");
    assert_eq!(refreshed.generation, generation + 1);
    let status = f.status(&refreshed).await;
    assert_eq!(
        status.counts.running, 1,
        "claimed job unchanged by revoke cycle"
    );
}

// -- IDX-05: retries, backoff, dead letter ------------------------------------------

#[tokio::test]
async fn idx05_unavailable_retries_with_backoff_then_dead_letters() {
    let f = Fixture::new("idx05-retry");
    f.create("retry body").await;
    let principal = f.principal().await;

    for attempt in 1..=MAX_ATTEMPTS {
        let job = f
            .claim_one(&principal, &f.space)
            .await
            .unwrap_or_else(|| panic!("claim at attempt {attempt}"));
        assert_eq!(job.attempts, attempt);
        let job_key = job.job_key.clone();
        let lease = job.lease_id.clone().expect("lease");
        match f
            .index(
                &principal,
                IndexingCommand::Fail {
                    job_key: job.job_key.clone(),
                    lease_id: lease,
                    error_code: "unavailable".into(),
                },
            )
            .await
        {
            Ok(IndexingResponse::Done) => {}
            other => panic!("fail: {other:?}"),
        }
        let status = f.status(&principal).await;
        if attempt < MAX_ATTEMPTS {
            assert_eq!(status.counts.failed_retryable, 1, "attempt {attempt}");
            // Backoff has not elapsed: nothing is claimable yet.
            assert!(
                f.claim_one(&principal, &f.space).await.is_none(),
                "backoff must gate the next claim (attempt {attempt})"
            );
        } else {
            assert_eq!(status.counts.dead_letter, 1);
            assert_eq!(status.counts.failed_retryable, 0);
        }
        f.backdate_job(&job_key);
    }

    // Dead-lettered work is not claimed again on its own...
    assert!(f.claim_one(&principal, &f.space).await.is_none());
    // ...but an explicit reconcile revives it (documented choice, IDX-05).
    match f
        .index(
            &principal,
            IndexingCommand::Reconcile {
                identity: identity("rev-a"),
            },
        )
        .await
        .expect("reconcile")
    {
        IndexingResponse::Reconciled(report) => assert!(report.enqueued >= 1),
        other => panic!("expected Reconciled, got {other:?}"),
    }
    let revived = f
        .claim_one(&principal, &f.space)
        .await
        .expect("revived job");
    assert_eq!(revived.attempts, 1, "fresh attempt budget after reconcile");
}

// -- IDX-05: concurrent edits supersede ---------------------------------------------

#[tokio::test]
async fn idx05_newer_revision_supersedes_running_older_job() {
    let f = Fixture::new("idx05-supersede");
    let (memory, _) = f.create("revision one body").await;
    let principal = f.principal().await;
    let rev1 = f
        .claim_one(&principal, &f.space)
        .await
        .expect("rev1 claimed");
    let rev1_lease = rev1.lease_id.clone().expect("lease");

    let document = f.read(&memory).await;
    let integrity = document.integrity().unwrap();
    let (edited_memory, edited_revision) = f
        .publish(Change::Edit {
            memory: memory.clone(),
            expected: integrity,
            draft: draft("revision two body"),
        })
        .await;
    assert_eq!(edited_memory, memory);
    assert_eq!(edited_revision, 2);

    // The rev1 completion is rejected as superseded.
    assert_eq!(
        f.index(
            &principal,
            IndexingCommand::CompleteEmbed {
                job_key: rev1.job_key.clone(),
                lease_id: rev1_lease,
                space_key: f.space.clone(),
            },
        )
        .await,
        Err(IndexingError::StaleJob)
    );
    let status = f.status(&principal).await;
    assert_eq!(status.counts.superseded, 1);
    assert_eq!(
        status.counts.pending, 1,
        "only the rev2 job remains claimable"
    );

    let rev2 = f
        .claim_one(&principal, &f.space)
        .await
        .expect("rev2 claimed");
    assert_eq!(rev2.revision, 2);
    assert_ne!(rev2.job_key, rev1.job_key);
}

// -- IDX-03/IDX-04: crash recovery via lease expiry ----------------------------------

#[tokio::test]
async fn idx04_expired_lease_is_reclaimed_and_completes_once() {
    let f = Fixture::new("idx04-crash");
    f.create("crash body").await;
    let principal = f.principal().await;
    let first = f
        .claim_one(&principal, &f.space)
        .await
        .expect("first claim");

    // Simulate crash between embed and complete: never complete, expire lease.
    f.backdate_job(&first.job_key);
    let second = f.claim_one(&principal, &f.space).await.expect("reclaimed");
    assert_eq!(
        second.job_key, first.job_key,
        "same job, duplicate delivery"
    );
    assert_eq!(second.attempts, 2);
    let lease = second.lease_id.clone().expect("second lease");
    assert_ne!(lease.as_str(), first.lease_id.clone().unwrap().as_str());

    // The crashed worker's late completion is rejected.
    assert_eq!(
        f.index(
            &principal,
            IndexingCommand::CompleteEmbed {
                job_key: first.job_key.clone(),
                lease_id: first.lease_id.clone().unwrap(),
                space_key: f.space.clone(),
            },
        )
        .await,
        Err(IndexingError::StaleJob)
    );
    match f
        .index(
            &principal,
            IndexingCommand::CompleteEmbed {
                job_key: second.job_key.clone(),
                lease_id: lease,
                space_key: f.space.clone(),
            },
        )
        .await
    {
        Ok(IndexingResponse::Done) => {}
        other => panic!("expected Done, got {other:?}"),
    }
    let status = f.status(&principal).await;
    assert_eq!(status.counts.succeeded, 1);
}

// -- IDX-06: archive purge / restore embed --------------------------------------------

#[tokio::test]
async fn idx06_archive_schedules_purge_and_restore_schedules_embed() {
    let f = Fixture::new("idx06-lifecycle");
    let (memory, _) = f.create("lifecycle body").await;
    let principal = f.principal().await;
    let job = f
        .claim_one(&principal, &f.space)
        .await
        .expect("embed claimed");
    let lease = job.lease_id.clone().expect("lease");
    let _ = f
        .index(
            &principal,
            IndexingCommand::CompleteEmbed {
                job_key: job.job_key.clone(),
                lease_id: lease,
                space_key: f.space.clone(),
            },
        )
        .await
        .expect("embed completes");

    let integrity = f.read(&memory).await.integrity().unwrap();
    let (_, archive_revision) = f
        .publish(Change::Archive {
            memory: memory.clone(),
            expected: integrity,
        })
        .await;
    assert_eq!(archive_revision, 2);

    let purge = f
        .claim_one(&principal, &f.space)
        .await
        .expect("purge claimed");
    assert_eq!(purge.kind, IndexJobKind::Purge);
    assert_eq!(purge.revision, 2);
    let purge_lease = purge.lease_id.clone().expect("lease");
    match f
        .index(
            &principal,
            IndexingCommand::CompletePurge {
                job_key: purge.job_key.clone(),
                lease_id: purge_lease,
                space_key: f.space.clone(),
            },
        )
        .await
    {
        Ok(IndexingResponse::Done) => {}
        other => panic!("purge complete: {other:?}"),
    }
    let status = f.status(&principal).await;
    assert_eq!(status.counts.purged, 1);
    assert_eq!(
        status.counts.succeeded, 1,
        "historical embed remains succeeded"
    );

    // Restore republishes an older revision as active. The expected
    // token is the current (archived) head integrity, obtained through
    // the history read, which the canonical loader accepts for any
    // committed revision.
    let head_integrity = {
        let Response::Document(doc) = f
            .run(Request::History {
                memory: memory.clone(),
                revision: archive_revision,
            })
            .await
            .unwrap()
        else {
            panic!("expected head document");
        };
        doc.integrity().unwrap()
    };
    let (_, restore_revision) = f
        .publish(Change::Restore {
            memory: memory.clone(),
            expected: head_integrity,
            revision: 1,
        })
        .await;
    assert_eq!(restore_revision, 3);
    let embed = f
        .claim_one(&principal, &f.space)
        .await
        .expect("restore embed");
    assert_eq!(embed.kind, IndexJobKind::Embed);
    assert_eq!(embed.revision, 3);
}

// -- IDX-06: eligibility --------------------------------------------------------------

#[tokio::test]
async fn idx06_unpublished_and_externally_modified_never_load() {
    let f = Fixture::new("idx06-eligible");
    // A prepared (pending) proposal schedules nothing.
    let Response::Prepared(review) = f
        .run(Request::Prepare(Change::Create {
            project: Some("proj".into()),
            draft: draft("pending body"),
        }))
        .await
        .unwrap()
    else {
        panic!("expected Prepared");
    };
    let principal = f.principal().await;
    let status = f.status(&principal).await;
    assert_eq!(status.counts.pending, 0, "pending proposals never schedule");
    drop(review);

    let (memory, _) = f.create("eligible body").await;
    let job = f.claim_one(&principal, &f.space).await.expect("claimed");
    let lease = job.lease_id.clone().expect("lease");

    // Externally modify the canonical file: integrity now disagrees and
    // the load must fail before any text reaches inference.
    let document = f.read(&memory).await;
    let base = &document.metadata.base;
    let path = crate::MarkdownRepository::new(&f.root)
        .path_for(
            &base.workspace_id,
            base.project_id.as_deref(),
            &base.memory_id,
        )
        .unwrap();
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.extend_from_slice(b"tampered");
    std::fs::write(&path, &bytes).unwrap();

    assert_eq!(
        f.index(
            &principal,
            IndexingCommand::LoadForEmbed {
                job_key: job.job_key.clone(),
                lease_id: lease.clone(),
            },
        )
        .await,
        Err(IndexingError::Ineligible)
    );
    // Completion also fails closed.
    assert!(matches!(
        f.index(
            &principal,
            IndexingCommand::CompleteEmbed {
                job_key: job.job_key.clone(),
                lease_id: lease,
                space_key: f.space.clone(),
            },
        )
        .await,
        Err(IndexingError::Ineligible)
    ));
}

// -- IDX-07: model change + reconcile + canonical untouched ----------------------------

#[tokio::test]
async fn idx07_model_change_reconcile_enqueues_new_space_and_preserves_canonical() {
    let f = Fixture::new("idx07-model");
    let (memory, _) = f.create("model change body").await;
    let principal = f.principal().await;
    let old_job = f
        .claim_one(&principal, &f.space)
        .await
        .expect("old space claim");
    let old_lease = old_job.lease_id.clone().expect("lease");

    let document = f.read(&memory).await;
    let base = &document.metadata.base;
    let path = crate::MarkdownRepository::new(&f.root)
        .path_for(
            &base.workspace_id,
            base.project_id.as_deref(),
            &base.memory_id,
        )
        .unwrap();
    let canonical_before = std::fs::read(&path).unwrap();
    let digest_before = {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(&canonical_before))
    };

    let new_identity = identity("rev-b");
    assert_ne!(new_identity.space_key(), f.space);
    match f
        .index(
            &principal,
            IndexingCommand::Reconcile {
                identity: new_identity.clone(),
            },
        )
        .await
        .expect("reconcile")
    {
        IndexingResponse::Reconciled(report) => {
            assert_eq!(report.scanned, 1);
            assert_eq!(report.enqueued, 1);
        }
        other => panic!("expected Reconciled, got {other:?}"),
    }

    // Old-space completion is rejected; only the new-space job is live.
    assert_eq!(
        f.index(
            &principal,
            IndexingCommand::CompleteEmbed {
                job_key: old_job.job_key.clone(),
                lease_id: old_lease,
                space_key: f.space.clone(),
            },
        )
        .await,
        Err(IndexingError::StaleJob)
    );
    let new_job = f
        .claim_one(&principal, &new_identity.space_key())
        .await
        .expect("new space job");
    assert_eq!(new_job.space_key, new_identity.space_key());
    assert_eq!(new_job.memory, memory);
    assert!(
        f.claim_one(&principal, &f.space).await.is_none(),
        "old space holds no claimable work"
    );

    let canonical_after = std::fs::read(&path).unwrap();
    let digest_after = {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(&canonical_after))
    };
    assert_eq!(
        digest_before, digest_after,
        "reconcile never writes canonical Markdown"
    );
    assert_eq!(canonical_before, canonical_after);
}

#[tokio::test]
async fn idx07_reconcile_rebuilds_missing_ledger_from_canonical_heads() {
    let f = Fixture::new("idx07-rebuild");
    let (active, _) = f.create("active body").await;
    let (archived, _) = f.create("archived body").await;
    let principal = f.principal().await;
    let integrity = f.read(&archived).await.integrity().unwrap();
    f.publish(Change::Archive {
        memory: archived.clone(),
        expected: integrity,
    })
    .await;

    // Simulate total ledger loss.
    {
        let conn = f.db();
        conn.execute_batch(
            "DROP TABLE IF EXISTS personal_index_jobs;
             DROP TABLE IF EXISTS personal_index_audit;
             DROP TABLE IF EXISTS personal_index_control;",
        )
        .expect("drop ledger");
    }

    match f
        .index(
            &principal,
            IndexingCommand::Reconcile {
                identity: identity("rev-a"),
            },
        )
        .await
        .expect("reconcile after loss")
    {
        IndexingResponse::Reconciled(report) => {
            assert_eq!(report.scanned, 2);
            assert!(report.enqueued >= 2, "active embed + archive purge");
        }
        other => panic!("expected Reconciled, got {other:?}"),
    }
    let status = f.status(&principal).await;
    assert!(status.installed);
    assert_eq!(status.counts.pending, 2);
    let _ = active;
}

// -- IDX-09: scheduling durable without a worker --------------------------------------------

#[tokio::test]
async fn idx09_scheduling_is_durable_without_any_worker() {
    let f = Fixture::new("idx09-durable");
    f.create("durable body").await;
    // No claim ever happens. The job is nevertheless durably scheduled:
    // a fresh status read (through a new principal mint) still sees it.
    let principal = f.principal().await;
    let status = f.status(&principal).await;
    assert_eq!(status.counts.pending, 1);
    let conn = f.db();
    let stored: i64 = conn
        .query_row("SELECT COUNT(*) FROM personal_index_jobs", [], |row| {
            row.get(0)
        })
        .expect("ledger rows");
    assert_eq!(stored, 1);
}

// -- MVP-03B remediation regressions (C2/C3/C4/C6/C7) --------------------------------

#[tokio::test]
async fn idx07_rebuild_missing_resets_succeeded_job_to_pending_and_claimable() {
    let f = Fixture::new("c2-rebuild-missing");
    f.create("rebuild body").await;
    let principal = f.principal().await;
    let job = f.claim_one(&principal, &f.space).await.expect("claimed");
    let lease = job.lease_id.clone().expect("lease");
    match f
        .index(
            &principal,
            IndexingCommand::CompleteEmbed {
                job_key: job.job_key.clone(),
                lease_id: lease,
                space_key: f.space.clone(),
            },
        )
        .await
    {
        Ok(IndexingResponse::Done) => {}
        other => panic!("expected Done, got {other:?}"),
    }
    assert_eq!(f.status(&principal).await.counts.succeeded, 1);

    match f
        .index(
            &principal,
            IndexingCommand::RebuildMissing {
                identity: identity("rev-a"),
            },
        )
        .await
        .expect("rebuild missing")
    {
        IndexingResponse::Reconciled(report) => assert_eq!(report.reset, 1),
        other => panic!("expected Reconciled, got {other:?}"),
    }
    // Idempotent: nothing left to reset.
    match f
        .index(
            &principal,
            IndexingCommand::RebuildMissing {
                identity: identity("rev-a"),
            },
        )
        .await
        .expect("rebuild missing again")
    {
        IndexingResponse::Reconciled(report) => assert_eq!(report.reset, 0),
        other => panic!("expected Reconciled, got {other:?}"),
    }
    let status = f.status(&principal).await;
    assert_eq!(status.counts.pending, 1);
    assert_eq!(status.counts.succeeded, 0);
    let reclaimed = f
        .claim_one(&principal, &f.space)
        .await
        .expect("reset job is claimable again");
    assert_eq!(reclaimed.job_key, job.job_key);
    assert_eq!(reclaimed.attempts, 1, "attempt budget was reset to zero");
}

#[tokio::test]
async fn idx07_heads_paginates_beyond_first_page_and_reconcile_keeps_wanted_job() {
    let f = Fixture::new("c3-heads-page");
    let (memory, _) = f.create("wanted beyond page one").await;
    let principal = f.principal().await;
    assert_eq!(f.status(&principal).await.counts.pending, 1);

    // Stage 501 fake heads sorting before the real memory, directly in
    // the revisions table. Publishing 501 real memories is too heavy;
    // heads/reconcile only need the row ordering and the one real head.
    {
        let conn = f.db();
        // Fake operations have no approval_operations parent rows, so
        // personal_revisions.operation REFERENCES approval_operations
        // rejects them. FK enforcement is per-connection: turn it off
        // only on this staging connection, which is dropped at the end
        // of this block and never reused (f.db() opens a fresh one).
        conn.execute_batch("PRAGMA foreign_keys=OFF;")
            .expect("disable FK enforcement for fake-head staging");
        for i in 0..501 {
            conn.execute(
                "INSERT INTO personal_revisions VALUES(?,?,?,?,?,?,?)",
                params![
                    format!("00000000-0000-7000-8000-{i:012}"),
                    1_i64,
                    "proj",
                    format!("integrity-{i}"),
                    format!("hash-{i}"),
                    "active",
                    format!("fake-op-{i}"),
                ],
            )
            .expect("insert fake head");
        }
    }
    let conn = f.db();
    let all_heads = heads(&conn).expect("heads");
    assert!(all_heads.len() > 500, "heads returned {}", all_heads.len());
    assert!(
        all_heads.iter().any(|(m, _)| m == &memory),
        "real head is beyond the first page"
    );
    drop(conn);

    match f
        .index(
            &principal,
            IndexingCommand::Reconcile {
                identity: identity("rev-a"),
            },
        )
        .await
        .expect("reconcile")
    {
        IndexingResponse::Reconciled(report) => {
            assert!(report.scanned > 500, "scanned {}", report.scanned);
            assert_eq!(report.superseded, 0, "wanted job must not be swept");
        }
        other => panic!("expected Reconciled, got {other:?}"),
    }
    let status = f.status(&principal).await;
    assert_eq!(status.counts.pending, 1, "real job survives reconcile");
    assert_eq!(status.counts.superseded, 0);
}

#[tokio::test]
async fn idx03_publish_without_explicit_identity_schedules_under_local_default() {
    let f = Fixture::with_default_identity("c4-default-identity");
    let default_space = EmbeddingIdentity::local_default().space_key();
    assert_eq!(f.space, default_space);
    f.create("default identity body").await;
    let principal = f.principal().await;
    let status = f.status(&principal).await;
    assert_eq!(
        status.counts.pending, 1,
        "no explicit configure call still schedules a durable job"
    );
    let job = f
        .claim_one(&principal, &default_space)
        .await
        .expect("job under the default space");
    assert_eq!(job.space_key, default_space);
}

#[tokio::test]
async fn idx02_expired_lease_at_max_attempts_dead_letters_instead_of_reclaiming() {
    let f = Fixture::new("c6-reclaim-cap");
    f.create("crash loop body").await;
    let principal = f.principal().await;
    let mut job_key = String::new();
    for attempt in 1..=MAX_ATTEMPTS {
        let job = f
            .claim_one(&principal, &f.space)
            .await
            .unwrap_or_else(|| panic!("claim at attempt {attempt}"));
        assert_eq!(job.attempts, attempt);
        job_key = job.job_key.clone();
        f.backdate_job(&job_key);
    }
    assert!(
        f.claim_one(&principal, &f.space).await.is_none(),
        "exhausted job is no longer claimed"
    );
    let status = f.status(&principal).await;
    assert_eq!(status.counts.dead_letter, 1);
    assert_eq!(status.counts.running, 0);
    assert_eq!(status.counts.pending, 0);
    let _ = job_key;
}

#[test]
fn c7_upsert_revive_sets_all_job_defining_fields() {
    let db = Connection::open_in_memory().expect("in-memory db");
    install(&db).expect("install overlay");
    let ident = identity("rev-a");
    let (key, changed) = upsert_job(
        &db,
        IndexJobKind::Embed,
        &ident,
        "m-1",
        1,
        "hash-a",
        "2026-01-01T00:00:00Z",
    )
    .expect("insert embed");
    assert!(changed, "fresh insert changes the row");
    db.execute(
        "UPDATE personal_index_jobs SET state='dead_letter' WHERE job_key=?1",
        params![key],
    )
    .expect("dead-letter");
    let (revived, changed) = upsert_job(
        &db,
        IndexJobKind::Purge,
        &ident,
        "m-1",
        1,
        "hash-a",
        "2026-01-02T00:00:00Z",
    )
    .expect("revive");
    assert_eq!(revived, key);
    assert!(changed, "dead-letter revive changes the row");
    let job = load_job(&db, &key).expect("load").expect("job row");
    assert_eq!(job.kind, IndexJobKind::Purge);
    assert_eq!(job.state, IndexJobState::Pending);
    assert_eq!(job.attempts, 0);
    assert_eq!(job.memory, "m-1");
    assert_eq!(job.revision, 1);
    assert_eq!(job.content_hash, "hash-a");
    assert_eq!(job.space_key, ident.space_key());
}

// -- MA-MVP-A-R1 reproduction (C7 audit-on-blocked-revive, reconcile stress) --------

fn r1_scheduled_audit_count(db: &Connection, job_key: &str) -> i64 {
    db.query_row(
        "SELECT COUNT(*) FROM personal_index_audit WHERE event='scheduled' AND job_key=?1",
        params![job_key],
        |row| row.get(0),
    )
    .expect("count scheduled audit rows")
}

#[test]
fn r1_enqueue_embed_audits_scheduled_exactly_once_on_fresh_job() {
    let db = Connection::open_in_memory().expect("in-memory db");
    install(&db).expect("install overlay");
    let ident = identity("rev-a");
    let job_key = ident.vector_id("m-1", 1, "hash-a");

    enqueue_embed(&db, &ident, "m-1", 1, "hash-a").expect("enqueue fresh job");

    assert_eq!(
        r1_scheduled_audit_count(&db, &job_key),
        1,
        "a reachable enqueue audits scheduled exactly once"
    );
    let job = load_job(&db, &job_key).expect("load").expect("job row");
    assert_eq!(job.state, IndexJobState::Pending);
}

#[test]
fn r1_enqueue_embed_does_not_audit_scheduled_on_blocked_revive_of_succeeded_job() {
    let db = Connection::open_in_memory().expect("in-memory db");
    install(&db).expect("install overlay");
    let ident = identity("rev-a");
    let job_key = ident.vector_id("m-1", 1, "hash-a");

    enqueue_embed(&db, &ident, "m-1", 1, "hash-a").expect("enqueue fresh job");
    db.execute(
        "UPDATE personal_index_jobs SET state='succeeded' WHERE job_key=?1",
        params![job_key],
    )
    .expect("drive job to terminal succeeded");
    let before = r1_scheduled_audit_count(&db, &job_key);
    assert_eq!(
        before, 1,
        "one scheduled audit row before the blocked revive"
    );

    // Same internal enqueue path the publish flow uses, same
    // memory/revision/hash. The upsert conflict update is blocked by its
    // terminal-state WHERE clause, so no revive happens and no new
    // scheduled audit row may be written (C7 deferred half).
    enqueue_embed(&db, &ident, "m-1", 1, "hash-a").expect("enqueue same job again");

    let job = load_job(&db, &job_key).expect("load").expect("job row");
    assert_eq!(
        job.state,
        IndexJobState::Succeeded,
        "terminal row is left as the historical record"
    );
    assert_eq!(
        r1_scheduled_audit_count(&db, &job_key),
        before,
        "blocked revive writes no scheduled audit row"
    );
}

/// MA-MVP-A-R1 readiness: counts follow current heads only. An edit
/// leaves the old revision's succeeded job as history, so global
/// succeeded (2) must never inflate readiness past the one active
/// head, and an archived head drops out of the active count entirely.
#[tokio::test]
async fn r1_semantic_readiness_counts_current_heads_only() {
    let f = Fixture::new("r1-readiness");
    let (memory, _) = f.create("readiness body one").await;
    let principal = f.principal().await;
    assert_eq!(
        f.readiness(&principal, &f.space).await,
        (1, 0),
        "a pending head is active but not ready"
    );
    f.complete_one(&principal, &f.space).await;
    assert_eq!(f.readiness(&principal, &f.space).await, (1, 1));
    assert_eq!(
        f.readiness(&principal, &identity("rev-b").space_key())
            .await,
        (1, 0),
        "the same active head is not ready in another space"
    );

    let document = f.read(&memory).await;
    let integrity = document.integrity().unwrap();
    f.publish(Change::Edit {
        memory: memory.clone(),
        expected: integrity,
        draft: draft("readiness body two"),
    })
    .await;
    assert_eq!(
        f.readiness(&principal, &f.space).await,
        (1, 0),
        "edited head is pending; the rev1 succeeded job is history"
    );
    f.complete_one(&principal, &f.space).await;
    assert_eq!(
        f.status(&principal).await.counts.succeeded,
        2,
        "global succeeded keeps both revision jobs"
    );
    assert_eq!(
        f.readiness(&principal, &f.space).await,
        (1, 1),
        "exactly the current head counts ready after the edit cycle"
    );

    let document = f.read(&memory).await;
    let integrity = document.integrity().unwrap();
    f.publish(Change::Archive {
        memory,
        expected: integrity,
    })
    .await;
    assert_eq!(
        f.readiness(&principal, &f.space).await,
        (0, 0),
        "an archived head is no longer active"
    );
}

/// Reads one `Vm*` field (kB value) from `/proc/self/status` for the
/// reconcile stress harness. `"unknown"` off Linux or when absent.
#[cfg(target_os = "linux")]
fn stress_status_kb(field: &str) -> String {
    let status = std::fs::read_to_string("/proc/self/status").expect("read /proc/self/status");
    status
        .lines()
        .find_map(|line| {
            line.strip_prefix(field)
                .map(|rest| rest.split_whitespace().next().unwrap_or("unknown"))
        })
        .unwrap_or("unknown")
        .to_owned()
}

#[cfg(not(target_os = "linux"))]
fn stress_status_kb(_field: &str) -> String {
    "unknown".to_owned()
}

/// MA-MVP-A-R1 reconcile stress harness. Baseline measurement for the
/// bounded-reconcile rewrite; the parent measures before the rewrite.
/// No timing or memory assertions by design.
#[tokio::test]
#[ignore = "reconcile stress harness: parent measures baseline before the bounded-reconcile rewrite"]
async fn r1_reconcile_stress_1000_memories() {
    let f = Fixture::new("r1-reconcile-stress");
    for i in 0..1000 {
        f.create(&format!("reconcile stress body {i}")).await;
    }
    let principal = f.principal().await;

    let rss_before_kb = stress_status_kb("VmRSS:");
    let started = std::time::Instant::now();
    let report = match f
        .index(
            &principal,
            IndexingCommand::Reconcile {
                identity: identity("rev-a"),
            },
        )
        .await
        .expect("reconcile")
    {
        IndexingResponse::Reconciled(report) => report,
        other => panic!("expected Reconciled, got {other:?}"),
    };
    let elapsed_ms = started.elapsed().as_millis();
    let rss_after_kb = stress_status_kb("VmRSS:");
    let peak_rss_kb = stress_status_kb("VmHWM:");

    eprintln!(
        "BENCH_RECONCILE memories=1000 elapsed_ms={elapsed_ms} rss_before_kb={rss_before_kb} \
         rss_after_kb={rss_after_kb} peak_rss_kb={peak_rss_kb} \
         enqueued={} superseded={} scanned={}",
        report.enqueued, report.superseded, report.scanned
    );
    assert_eq!(report.scanned, 1000, "every published head was scanned");
}
