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
    fn path(&self, r: &Review) -> PathBuf {
        let b = &r.doc.metadata.base;
        MarkdownRepository::new(&self.root)
            .path_for(&b.workspace_id, b.project_id.as_deref(), &b.memory_id)
            .unwrap()
    }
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
    assert!(matches!(
        f.run(Request::Read { memory: id }).await,
        Err(Denied)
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
