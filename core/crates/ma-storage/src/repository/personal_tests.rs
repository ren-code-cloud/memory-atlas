use super::super::{
    tests::{database_path, opened_layout, BindingFixture},
    PersonalRepositoryService,
};
use super::*;
use std::sync::Arc;
const BODY: &str = "  café\r\n---\n漢字\n\n ";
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
    s: PersonalRepositoryService,
    k: SessionSecret,
    a: Arc<PasswordAuthority>,
    root: PathBuf,
    f: BindingFixture,
}
impl Fixture {
    fn new(tag: &str) -> Self {
        let mut f = BindingFixture::create(tag);
        let (root, _) = opened_layout(&f, &f.binding());
        let k = SessionSecret::from_presented(f.session_secret()).unwrap();
        let a = Arc::new(f.take_authority());
        let s = PersonalRepositoryService::new(f.deployment().clone(), a.clone()).unwrap();
        Self { s, k, a, root, f }
    }
    async fn run(&self, r: Request) -> Result<Response> {
        self.s.memory(&self.k, r).await
    }
    async fn prepare(&self, c: Change) -> Box<Review> {
        let Response::Prepared(r) = self.run(Request::Prepare(c)).await.unwrap() else {
            panic!()
        };
        r
    }
    async fn create(&self) -> Box<Review> {
        self.prepare(Change::Create {
            project: Some("proj".into()),
            draft: draft(BODY),
        })
        .await
    }
    async fn decide(&self, r: &Review, action: Choice) -> String {
        let mut c = r.candidate();
        c.action = action;
        let Outcome::Presented(prompt) =
            self.s.approval(&self.k, Command::Present(c)).await.unwrap()
        else {
            panic!()
        };
        let Outcome::Committed(result) = self
            .s
            .approval(
                &self.k,
                Command::Decide {
                    prompt,
                    request: new_uuid7(),
                },
            )
            .await
            .unwrap()
        else {
            panic!()
        };
        result.operation
    }
    async fn save(&self, r: Box<Review>) -> String {
        let op = self.decide(&r, Choice::Approve).await;
        let Response::Saved { memory, .. } = self
            .run(Request::Publish {
                review: r,
                operation: op,
            })
            .await
            .unwrap()
        else {
            panic!()
        };
        memory
    }
    async fn read(&self, m: &str) -> Box<Document> {
        let Response::Document(d) = self.run(Request::Read { memory: m.into() }).await.unwrap()
        else {
            panic!()
        };
        d
    }
    async fn create_in(&self, project: Option<&str>, body: &str) -> Box<Review> {
        self.prepare(Change::Create {
            project: project.map(str::to_owned),
            draft: draft(body),
        })
        .await
    }
    fn path(&self, r: &Review) -> PathBuf {
        let b = &r.doc.metadata.base;
        MarkdownRepository::new(&self.root)
            .path_for(&b.workspace_id, b.project_id.as_deref(), &b.memory_id)
            .unwrap()
    }
    fn document_path(&self, d: &Document) -> PathBuf {
        let b = &d.metadata.base;
        MarkdownRepository::new(&self.root)
            .path_for(&b.workspace_id, b.project_id.as_deref(), &b.memory_id)
            .unwrap()
    }
}
fn list(
    project: Option<&str>,
    scope: Option<Scope>,
    after: Option<&str>,
    limit: Option<usize>,
) -> Request {
    Request::List {
        project: project.map(str::to_owned),
        scope,
        after: after.map(str::to_owned),
        limit,
    }
}
fn listed(response: Response) -> (Vec<Document>, Option<String>) {
    let Response::Listed { documents, next } = response else {
        panic!()
    };
    (documents, next)
}
fn memories(documents: &[Document]) -> Vec<String> {
    documents
        .iter()
        .map(|d| d.metadata.base.memory_id.clone())
        .collect()
}
fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}
/// RT1-9a: duplicate publish delivery and resume-after-success converge
/// to exactly one saved revision (MA-RUNTIME-R1).
#[tokio::test]
async fn rt1_duplicate_publish_and_resume_converge_to_one_revision() {
    let f = Fixture::new("rt1-idempotent");
    let r = f.create().await;
    let op = f.decide(&r, Choice::Approve).await;
    let saved = |response: Response| match response {
        Response::Saved { memory, revision } => (memory, revision),
        _ => panic!("expected Saved"),
    };
    let first = saved(
        f.run(Request::Publish {
            review: r.clone(),
            operation: op.clone(),
        })
        .await
        .unwrap(),
    );
    // Duplicate delivery of the same operation and review.
    assert_eq!(
        saved(
            f.run(Request::Publish {
                review: r,
                operation: op.clone()
            })
            .await
            .unwrap(),
        ),
        first
    );
    // Resume after the caller never saw the first success.
    assert_eq!(
        saved(f.run(Request::Resume { operation: op }).await.unwrap()),
        first
    );
    assert_eq!(first.1, 1);
    let (documents, _) = listed(f.run(list(None, None, None, Some(200))).await.unwrap());
    assert_eq!(documents.len(), 1);
}

/// RT1-9b: a publish cancelled while its worker is gated never mutates;
/// retrying the same operation afterwards saves exactly one revision.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rt1_cancelled_publish_never_mutates_and_retry_saves_once() {
    use std::time::{Duration, Instant};
    let mut bf = BindingFixture::create("rt1-cancelled-publish");
    let (root, _) = opened_layout(&bf, &bf.binding());
    let k = SessionSecret::from_presented(bf.session_secret()).unwrap();
    let authority = Arc::new(bf.take_authority());
    let deployment = bf.deployment().clone();
    // Prepare and decide on a plain service, then drop it so its worker
    // releases the repository before the gated service opens it anew.
    let warm = PersonalRepositoryService::new(deployment.clone(), authority.clone()).unwrap();
    let Response::Prepared(review) = warm
        .memory(
            &k,
            Request::Prepare(Change::Create {
                project: Some("proj".into()),
                draft: draft(BODY),
            }),
        )
        .await
        .unwrap()
    else {
        panic!("expected Prepared")
    };
    let mut candidate = review.candidate();
    candidate.action = Choice::Approve;
    let Outcome::Presented(prompt) = warm
        .approval(&k, Command::Present(candidate))
        .await
        .unwrap()
    else {
        panic!("expected Presented")
    };
    let Outcome::Committed(receipt) = warm
        .approval(
            &k,
            Command::Decide {
                prompt,
                request: new_uuid7(),
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected Committed")
    };
    let operation = receipt.operation;
    let path = {
        let b = &review.doc.metadata.base;
        MarkdownRepository::new(&root)
            .path_for(&b.workspace_id, b.project_id.as_deref(), &b.memory_id)
            .unwrap()
    };
    drop(warm);
    let gate = crate::test_support::WorkerGate::before_open();
    let release = gate.release_guard();
    let service = Arc::new(
        PersonalRepositoryService::new(deployment, authority)
            .unwrap()
            .with_worker_gate(gate.clone()),
    );
    let task = tokio::spawn({
        let service = service.clone();
        let k = k.clone();
        let review = review.clone();
        let operation = operation.clone();
        async move {
            service
                .memory(&k, Request::Publish { review, operation })
                .await
        }
    });
    tokio::task::block_in_place(|| gate.wait_entered(1));
    task.abort();
    assert!(matches!(task.await, Err(error) if error.is_cancelled()));
    release.release();
    // Bounded wait until the abandoned turn's permits all return.
    let deadline = Instant::now() + Duration::from_secs(10);
    while service.available_permits() != 64 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(service.available_permits(), 64);
    assert!(!path.exists(), "cancelled publish must not mutate");
    // Retry the same operation: exactly one revision is saved.
    let retried = service
        .memory(
            &k,
            Request::Publish {
                review: review.clone(),
                operation: operation.clone(),
            },
        )
        .await
        .unwrap();
    let Response::Saved { memory, revision } = retried else {
        panic!("expected Saved")
    };
    assert_eq!(revision, 1);
    assert!(path.exists());
    let (documents, _) = listed(
        service
            .memory(&k, list(None, None, None, Some(200)))
            .await
            .unwrap(),
    );
    assert_eq!(documents.len(), 1);
    assert_eq!(documents[0].metadata.base.memory_id, memory);
}

#[tokio::test]
async fn mvp_round_trip_archive_restore() {
    let f = Fixture::new("mvp-cycle");
    let r = f.create().await;
    let path = f.path(&r);
    assert!(!path.exists());
    let original = r.doc.markdown().unwrap();
    assert!(original.starts_with("---\n{\n  \"schemaVersion\": 2,"));
    assert!(original.ends_with(BODY));
    let m = f.save(r).await;
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    let d = f.read(&m).await;
    assert_eq!(d.content, BODY);
    let update = f
        .prepare(Change::Edit {
            memory: m.clone(),
            expected: d.integrity().unwrap(),
            draft: draft("next"),
        })
        .await;
    assert_eq!(
        update.doc.metadata.base.previous_hash.as_ref(),
        Some(&d.metadata.base.content_hash)
    );
    f.save(update).await;
    let next = f.read(&m).await;
    let archive = f
        .prepare(Change::Archive {
            memory: m.clone(),
            expected: next.integrity().unwrap(),
        })
        .await;
    assert_eq!(archive.doc.hash(), next.hash());
    assert_ne!(archive.doc.integrity().unwrap(), next.integrity().unwrap());
    let expected = archive.doc.integrity().unwrap();
    f.save(archive).await;
    assert!(matches!(
        f.run(Request::Read { memory: m.clone() }).await,
        Err(Missing)
    ));
    let Response::Document(old) = f
        .run(Request::History {
            memory: m.clone(),
            revision: 1,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(old.markdown().unwrap(), original);
    f.save(
        f.prepare(Change::Restore {
            memory: m.clone(),
            expected,
            revision: 1,
        })
        .await,
    )
    .await;
    let restored = f.read(&m).await;
    assert_eq!(restored.content, BODY);
    assert_eq!(restored.metadata.base.revision, 4);
    let db = Connection::open(database_path(&f.root)).unwrap();
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r
            .get::<_, i64>(
            0
        ))
        .unwrap(),
        0
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM audit_events WHERE event_type='memory.saved'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        4
    );
}
#[tokio::test]
async fn mvp_rejection_substitution_and_owner() {
    let f = Fixture::new("mvp-owner");
    let r = f.create().await;
    let path = f.path(&r);
    let rejected = f.decide(&r, Choice::Reject).await;
    assert!(matches!(
        f.run(Request::Publish {
            review: r,
            operation: rejected
        })
        .await,
        Err(Denied)
    ));
    assert!(!path.exists());
    let good = f.create().await;
    let op = f.decide(&good, Choice::Approve).await;
    let other = Fixture::new("mvp-outsider");
    assert!(other
        .run(Request::Publish {
            review: good.clone(),
            operation: op.clone()
        })
        .await
        .is_err());
    let mut changed = good.clone();
    changed.doc.metadata.base.tags.push("injected".into());
    assert!(matches!(
        f.run(Request::Publish {
            review: changed,
            operation: op.clone()
        })
        .await,
        Err(Denied)
    ));
    let id = good.doc.metadata.base.memory_id.clone();
    f.run(Request::Publish {
        review: good,
        operation: op,
    })
    .await
    .unwrap();
    assert!(matches!(
        other.run(Request::Read { memory: id.clone() }).await,
        Err(Missing)
    ));
    f.a.logout(f.k.expose_secret()).unwrap();
    // A revoked session is authentication-required (401), not an
    // authorization denial (403) (MA-RUNTIME-R1 taxonomy).
    assert!(matches!(
        f.run(Request::Read { memory: id }).await,
        Err(Unauthorized)
    ));
}
#[tokio::test]
async fn mvp_interrupt_and_reopen() {
    let mut f = Fixture::new("mvp-crash");
    let mut review = f.create().await;
    let operation = f.decide(&review, Choice::Approve).await;
    review.interrupt = true;
    assert!(matches!(
        f.run(Request::Publish {
            review,
            operation: operation.clone()
        })
        .await,
        Err(Unavailable)
    ));
    let db = Connection::open(database_path(&f.root)).unwrap();
    assert_eq!(db.query_row("SELECT (SELECT count(*) FROM personal_pending)=1 AND (SELECT count(*) FROM personal_revisions)=0 AND (SELECT count(*) FROM audit_events WHERE event_type='memory.saved')=0",[],|r|r.get::<_,i64>(0)).unwrap(),1);
    assert!(f.s.shutdown().await);
    f.s = PersonalRepositoryService::new(f.f.deployment().clone(), f.a.clone()).unwrap();
    for _ in 0..2 {
        let Response::Saved { memory, revision } = f
            .run(Request::Resume {
                operation: operation.clone(),
            })
            .await
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(revision, 1);
        assert_eq!(f.read(&memory).await.content, BODY);
    }
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM audit_events WHERE event_type='memory.saved'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}
#[tokio::test]
async fn mvp_pending_without_or_with_partial_staging_fails_closed() {
    let f = Fixture::new("mvp-pending");
    let memory = f.save(f.create().await).await;
    let head = f.read(&memory).await;
    let review = f
        .prepare(Change::Edit {
            memory: memory.clone(),
            expected: head.integrity().unwrap(),
            draft: draft("changed"),
        })
        .await;
    let operation = f.decide(&review, Choice::Approve).await;
    let path = f.path(&review);
    let before = fs::read(&path).unwrap();
    let db = Connection::open(database_path(&f.root)).unwrap();
    let b = &review.doc.metadata.base;
    // Simulate a crash after the pending row committed but before the staged
    // bytes were written: the destination still holds the prior revision.
    db.execute(
        "INSERT INTO personal_pending VALUES(?,?,?,?,?,?,?)",
        rusqlite::params![
            operation,
            memory,
            "edit",
            Some(head.integrity().unwrap()),
            b.project_id.as_deref(),
            review.doc.integrity().unwrap(),
            b.revision
        ],
    )
    .unwrap();
    assert!(matches!(
        f.run(Request::Resume {
            operation: operation.clone()
        })
        .await,
        Err(Conflict)
    ));
    assert_eq!(fs::read(&path).unwrap(), before, "destination preserved");
    let stage = f
        .root
        .join(".state/pending")
        .join(format!("{operation}.md"));
    // An incomplete staging file is preserved and never adopted either.
    fs::create_dir_all(stage.parent().unwrap()).unwrap();
    fs::write(&stage, b"partial").unwrap();
    assert!(matches!(
        f.run(Request::Resume {
            operation: operation.clone()
        })
        .await,
        Err(Conflict)
    ));
    assert_eq!(fs::read(&stage).unwrap(), b"partial", "staging preserved");
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(
        db.query_row(
            "SELECT (SELECT count(*) FROM personal_pending WHERE operation=?1) + (SELECT count(*) FROM personal_revisions WHERE memory=?2 AND revision=2) + (SELECT count(*) FROM audit_events WHERE event_type='memory.saved' AND target_id=?2 AND json_extract(details,'$.revision')=2)",
            rusqlite::params![operation, memory],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1,
        "only the pending row remains"
    );
}
#[tokio::test]
async fn mvp_concurrent_edits_and_external_conflict() {
    let f = Fixture::new("mvp-race");
    let r = f.create().await;
    let path = f.path(&r);
    let memory = f.save(r).await;
    let expected = f.read(&memory).await.integrity().unwrap();
    let edit = |body: &str| Change::Edit {
        memory: memory.clone(),
        expected: expected.clone(),
        draft: draft(body),
    };
    let x = f.prepare(edit("left")).await;
    let y = f.prepare(edit("right")).await;
    let a = f.decide(&x, Choice::Approve).await;
    let b = f.decide(&y, Choice::Approve).await;
    let (one, two) = tokio::join!(
        f.run(Request::Publish {
            review: x,
            operation: a
        }),
        f.run(Request::Publish {
            review: y,
            operation: b
        })
    );
    assert!(matches!(
        (one, two),
        (Ok(_), Err(Conflict)) | (Err(Conflict), Ok(_))
    ));
    let d = f.read(&memory).await;
    assert_eq!(d.metadata.base.revision, 2);
    let v = f
        .prepare(Change::Archive {
            memory: memory.clone(),
            expected: d.integrity().unwrap(),
        })
        .await;
    let op = f.decide(&v, Choice::Approve).await;
    fs::write(&path, b"unexpected external change").unwrap();
    assert!(matches!(
        f.run(Request::Publish {
            review: v,
            operation: op
        })
        .await,
        Err(Conflict)
    ));
    assert!(matches!(
        f.run(Request::Read { memory }).await,
        Err(Conflict)
    ));
    assert_eq!(fs::read(&path).unwrap(), b"unexpected external change");
}
#[test]
fn mvp_digest_and_paths() {
    assert_eq!(
        canonical_content_hash("Title", "summary", "body", "workspace", None, "ws"),
        "1480b9b38f37a5ff8d415b8111f03eae7a3b412173fb9008ac5be8170bb65e03"
    );
    for bad in ["..", "CON", "a/b", "LPT1", "x\\y", ""] {
        assert_eq!(safe(bad), Err(Invalid));
    }
}
#[tokio::test]
async fn mvp_links_validation_and_cycle() {
    let f = Fixture::new("mvp-graph");
    let a = f.save(f.create().await).await;
    let linked = |t: &str| {
        let mut d = draft("linked");
        d.relationships.push(Relationship {
            target_memory_id: t.into(),
            kind: "supersedes".into(),
            note: None,
        });
        d
    };
    let r = f
        .prepare(Change::Create {
            project: None,
            draft: linked(&a),
        })
        .await;
    let b = f.save(r).await;
    let expected = f.read(&a).await.integrity().unwrap();
    let update = |d| {
        Request::Prepare(Change::Edit {
            memory: a.clone(),
            expected: expected.clone(),
            draft: d,
        })
    };
    assert!(matches!(f.run(update(linked(&b))).await, Err(Invalid)));
    assert!(matches!(
        f.run(update(linked("absent"))).await,
        Err(Missing)
    ));
    let mut unknown = draft("test");
    unknown.knowledge_type = "custom".into();
    assert!(matches!(f.run(update(unknown)).await, Err(Invalid)));
    let mut bad = draft("test");
    bad.confidence = f64::NAN;
    assert!(matches!(f.run(update(bad)).await, Err(Invalid)));
}
#[tokio::test]
async fn mvp_do_not_adopt_foreign_file() {
    let f = Fixture::new("mvp-existing");
    let r = f.create().await;
    let path = f.path(&r);
    let operation = f.decide(&r, Choice::Approve).await;
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, b"unregistered").unwrap();
    assert!(matches!(
        f.run(Request::Publish {
            review: r,
            operation
        })
        .await,
        Err(Conflict)
    ));
    assert_eq!(fs::read(&path).unwrap(), b"unregistered");
}
#[cfg(unix)]
#[tokio::test]
async fn mvp_symlink_refused() {
    let f = Fixture::new("mvp-link");
    let r = f.create().await;
    let op = f.decide(&r, Choice::Approve).await;
    let outside = f.root.join("redirect");
    fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, f.root.join("workspaces")).unwrap();
    assert!(f
        .run(Request::Publish {
            review: r,
            operation: op
        })
        .await
        .is_err());
    assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
}

#[tokio::test]
async fn mvp_evidence_requires_distinct_owner_choice() {
    let f = Fixture::new("mvp-confirm");
    let mut d = draft("claim");
    d.evidence = Evidence::UserConfirmed;
    assert!(matches!(
        f.run(Request::Prepare(Change::Create {
            project: None,
            draft: d
        }))
        .await,
        Err(Denied)
    ));
    let id = f.save(f.create().await).await;
    let doc = f.read(&id).await;
    assert!(doc.metadata.evidence == Evidence::Unknown);
    let review = f
        .prepare(Change::ConfirmEvidence {
            memory: id.clone(),
            expected: doc.integrity().unwrap(),
        })
        .await;
    f.save(review).await;
    assert!(f.read(&id).await.metadata.evidence == Evidence::UserConfirmed);
}

#[tokio::test]
async fn mvp_list_paginates_across_projects() {
    let f = Fixture::new("mvp-list-page");
    let a = f.save(f.create_in(Some("alpha"), "a").await).await;
    let b = f.save(f.create_in(Some("beta"), "b").await).await;
    let c = f.save(f.create_in(Some("alpha"), "c").await).await;
    let all = sorted(vec![a, b, c]);
    let (first, next) = listed(f.run(list(None, None, None, Some(2))).await.unwrap());
    assert_eq!(memories(&first), all[..2].to_vec());
    assert_eq!(next.as_ref(), Some(&all[1]));
    let (second, next) = listed(
        f.run(list(None, None, next.as_deref(), Some(2)))
            .await
            .unwrap(),
    );
    assert_eq!(memories(&second), all[2..].to_vec());
    assert!(next.is_none());
}

#[tokio::test]
async fn mvp_list_on_fresh_repository_is_empty() {
    // No personal save has happened, so the personal tables are absent. The
    // repository exists, so the honest page is empty rather than missing.
    let f = Fixture::new("mvp-list-fresh");
    let (documents, next) = listed(f.run(list(None, None, None, None)).await.unwrap());
    assert!(documents.is_empty());
    assert!(next.is_none());
}

#[tokio::test]
async fn mvp_list_filters_by_project() {
    let f = Fixture::new("mvp-list-project");
    let alpha = f.save(f.create_in(Some("alpha"), "a").await).await;
    let beta = f.save(f.create_in(Some("beta"), "b").await).await;
    let workspace = f.save(f.create_in(None, "w").await).await;
    let (documents, next) = listed(f.run(list(Some("alpha"), None, None, None)).await.unwrap());
    assert_eq!(memories(&documents), vec![alpha.clone()]);
    assert!(next.is_none());
    let (documents, _) = listed(f.run(list(Some("beta"), None, None, None)).await.unwrap());
    assert_eq!(memories(&documents), vec![beta.clone()]);
    let (documents, _) = listed(f.run(list(None, None, None, None)).await.unwrap());
    assert_eq!(memories(&documents), sorted(vec![alpha, beta, workspace]));
}

#[tokio::test]
async fn mvp_list_filters_by_scope() {
    let f = Fixture::new("mvp-list-scope");
    let project = f.save(f.create_in(Some("proj"), "p").await).await;
    let workspace = f.save(f.create_in(None, "w").await).await;
    let (documents, _) = listed(
        f.run(list(None, Some(Scope::Project), None, None))
            .await
            .unwrap(),
    );
    assert_eq!(memories(&documents), vec![project.clone()]);
    let (documents, _) = listed(
        f.run(list(None, Some(Scope::Workspace), None, None))
            .await
            .unwrap(),
    );
    assert_eq!(memories(&documents), vec![workspace.clone()]);
    let (documents, _) = listed(f.run(list(None, None, None, None)).await.unwrap());
    assert_eq!(memories(&documents), sorted(vec![project, workspace]));
}

#[tokio::test]
async fn mvp_list_excludes_archived_head() {
    let f = Fixture::new("mvp-list-archive");
    let keep = f.save(f.create().await).await;
    let archived = f.save(f.create().await).await;
    let head = f.read(&archived).await;
    let review = f
        .prepare(Change::Archive {
            memory: archived.clone(),
            expected: head.integrity().unwrap(),
        })
        .await;
    f.save(review).await;
    let (documents, next) = listed(f.run(list(None, None, None, None)).await.unwrap());
    assert_eq!(memories(&documents), vec![keep]);
    assert!(next.is_none());
}

#[tokio::test]
async fn mvp_list_rejects_invalid_input_and_caps_limit() {
    let f = Fixture::new("mvp-list-limits");
    // A provisioned repository with no personal save yet is an empty page.
    let (documents, next) = listed(f.run(list(None, None, None, None)).await.unwrap());
    assert!(documents.is_empty());
    assert!(next.is_none());
    let one = f.save(f.create().await).await;
    assert!(matches!(
        f.run(list(None, None, None, Some(0))).await,
        Err(Invalid)
    ));
    assert!(matches!(
        f.run(list(Some(".."), None, None, None)).await,
        Err(Invalid)
    ));
    assert!(matches!(
        f.run(list(None, None, Some(".."), None)).await,
        Err(Invalid)
    ));
    // An oversized limit is capped before the page query: usize::MAX would
    // overflow limit + 1 if the cap were not applied first.
    let (documents, next) = listed(
        f.run(list(None, None, None, Some(usize::MAX)))
            .await
            .unwrap(),
    );
    assert_eq!(memories(&documents), vec![one]);
    assert!(next.is_none());
}

#[tokio::test]
async fn mvp_list_excludes_externally_modified_document() {
    let f = Fixture::new("mvp-list-tamper");
    let a = f.save(f.create().await).await;
    let b = f.save(f.create().await).await;
    let c = f.save(f.create().await).await;
    let all = sorted(vec![a, b, c]);
    let victim = all[1].clone();
    let document = f.read(&victim).await;
    fs::write(f.document_path(&document), b"unexpected external change").unwrap();
    let (documents, next) = listed(f.run(list(None, None, None, Some(2))).await.unwrap());
    assert_eq!(memories(&documents), vec![all[0].clone()]);
    // The unverified head still consumed its cursor position.
    assert_eq!(next.as_deref(), Some(victim.as_str()));
    let (documents, next) = listed(
        f.run(list(None, None, next.as_deref(), Some(2)))
            .await
            .unwrap(),
    );
    assert_eq!(memories(&documents), vec![all[2].clone()]);
    assert!(next.is_none());
}
