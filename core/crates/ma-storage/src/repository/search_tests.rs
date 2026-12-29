//! MVP-02 keyword retrieval tests.
//!
//! Every scenario runs through the real `PersonalRepositoryService`, the
//! managed worker and the accepted personal document validator, against
//! isolated temporary repositories. No fixture is shared between tests.

use super::super::personal::{
    Change, Document, Draft, Error, Request, Response, Review, SearchHit, SearchMode, SearchQuery,
    VectorCandidate,
};
use super::super::{
    tests::{database_path, opened_layout, BindingFixture},
    PersonalRepositoryService,
};
use super::*;
use crate::new_uuid7;
use ma_identity::{
    approval_store::{Choice, Command, Outcome},
    SessionSecret, VerifiedRepositoryBinding,
};
use std::path::PathBuf;
use std::sync::Arc;

fn draft_full(
    title: &str,
    summary: &str,
    content: &str,
    knowledge_type: &str,
    importance: &str,
    tags: &[&str],
) -> Draft {
    Draft {
        title: title.into(),
        summary: summary.into(),
        content: content.into(),
        knowledge_type: knowledge_type.into(),
        importance: importance.into(),
        confidence: 0.9,
        tags: tags.iter().map(|tag| (*tag).into()).collect(),
        ..Draft::default()
    }
}

fn draft(title: &str, content: &str) -> Draft {
    draft_full(title, "summary", content, "lesson", "medium", &[])
}

fn query(text: &str) -> SearchQuery {
    SearchQuery {
        text: text.into(),
        ..SearchQuery::default()
    }
}

struct Fixture {
    s: PersonalRepositoryService,
    k: SessionSecret,
    a: Arc<ma_identity::PasswordAuthority>,
    root: PathBuf,
    binding: VerifiedRepositoryBinding,
    /// Owns the temporary deployment directory for the whole test.
    fixture: BindingFixture,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let mut f = BindingFixture::create(tag);
        let binding = f.binding();
        let (root, _) = opened_layout(&f, &binding);
        let deployment = f.deployment().clone();
        let k = SessionSecret::from_presented(f.session_secret()).unwrap();
        let a = Arc::new(f.take_authority());
        let s = PersonalRepositoryService::new(deployment, a.clone()).unwrap();
        Self {
            s,
            k,
            a,
            root,
            binding,
            fixture: f,
        }
    }

    async fn run(&self, request: Request) -> Result<Response> {
        self.s.memory(&self.k, request).await
    }

    async fn prepare(&self, change: Change) -> Box<Review> {
        let Response::Prepared(review) = self.run(Request::Prepare(change)).await.unwrap() else {
            panic!("expected a prepared review")
        };
        review
    }

    async fn decide(&self, review: &Review, action: Choice) -> String {
        let mut candidate = review.candidate();
        candidate.action = action;
        let Outcome::Presented(prompt) = self
            .s
            .approval(&self.k, Command::Present(candidate))
            .await
            .unwrap()
        else {
            panic!("expected a prompt")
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
            panic!("expected a committed decision")
        };
        result.operation
    }

    async fn save(&self, review: Box<Review>) -> String {
        let operation = self.decide(&review, Choice::Approve).await;
        let Response::Saved { memory, .. } = self
            .run(Request::Publish { review, operation })
            .await
            .unwrap()
        else {
            panic!("expected a saved memory")
        };
        memory
    }

    async fn create(&self, project: Option<&str>, d: Draft) -> String {
        self.save(
            self.prepare(Change::Create {
                project: project.map(str::to_owned),
                draft: d,
            })
            .await,
        )
        .await
    }

    async fn read(&self, memory: &str) -> Box<Document> {
        let Response::Document(document) = self
            .run(Request::Read {
                memory: memory.into(),
            })
            .await
            .unwrap()
        else {
            panic!("expected a document")
        };
        document
    }

    async fn search(&self, q: SearchQuery) -> Result<Vec<SearchHit>> {
        match self.run(Request::Search(q)).await? {
            Response::Found(hits) => Ok(hits),
            _ => panic!("expected search results"),
        }
    }

    async fn search_ids(&self, q: SearchQuery) -> Vec<String> {
        ids(&self.search(q).await.unwrap())
    }

    async fn search_candidates(
        &self,
        candidates: Vec<VectorCandidate>,
        text: &str,
    ) -> Result<Vec<SearchHit>> {
        match self
            .run(Request::SearchCandidates {
                candidates,
                text: text.into(),
                workspace: None,
                project: None,
                include_shared: false,
                knowledge_type: None,
                importance: None,
                tags: Vec::new(),
                limit: None,
            })
            .await?
        {
            Response::Found(hits) => Ok(hits),
            _ => panic!("expected candidate results"),
        }
    }

    async fn search_candidates_filtered(
        &self,
        candidates: Vec<VectorCandidate>,
        project: Option<&str>,
        knowledge_type: Option<&str>,
        importance: Option<&str>,
        tags: Vec<String>,
    ) -> Vec<String> {
        match self
            .run(Request::SearchCandidates {
                candidates,
                text: "token".into(),
                workspace: None,
                project: project.map(str::to_owned),
                include_shared: false,
                knowledge_type: knowledge_type.map(str::to_owned),
                importance: importance.map(str::to_owned),
                tags,
                limit: None,
            })
            .await
            .unwrap()
        {
            Response::Found(hits) => ids(&hits),
            _ => panic!("expected candidate results"),
        }
    }

    async fn candidate_for(&self, memory: &str) -> VectorCandidate {
        let doc = self.read(memory).await;
        VectorCandidate {
            memory: memory.into(),
            revision: doc.metadata.base.revision,
            content_hash: doc.metadata.base.content_hash.clone(),
        }
    }

    async fn maintain(&self, operation: IndexMaintenance) -> Result<IndexReport> {
        match self.run(Request::MaintainIndex(operation)).await? {
            Response::Index(report) => Ok(report),
            _ => panic!("expected an index report"),
        }
    }

    fn path(&self, document: &Document) -> PathBuf {
        let base = &document.metadata.base;
        crate::MarkdownRepository::new(&self.root)
            .path_for(
                &base.workspace_id,
                base.project_id.as_deref(),
                &base.memory_id,
            )
            .unwrap()
    }

    fn database(&self) -> Connection {
        Connection::open(database_path(&self.root)).unwrap()
    }
}

fn ids(hits: &[SearchHit]) -> Vec<String> {
    hits.iter().map(|hit| hit.memory.clone()).collect()
}

#[test]
fn search_bundled_sqlite_supports_fts5() {
    let db = Connection::open_in_memory().unwrap();
    let used: i64 = db
        .query_row("SELECT sqlite_compileoption_used('ENABLE_FTS5')", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(used, 1, "bundled SQLite must be compiled with FTS5");
    db.execute_batch(
        "CREATE VIRTUAL TABLE probe USING fts5(x);
         INSERT INTO probe VALUES('hello world');",
    )
    .unwrap();
    let matched: i64 = db
        .query_row(
            "SELECT count(*) FROM probe WHERE probe MATCH '\"hello\"'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(matched, 1);
}

#[tokio::test]
async fn search_requires_installed_index() {
    let f = Fixture::new("search-missing");
    f.create(None, draft("Alpha", "alpha body")).await;

    assert!(matches!(
        f.search(query("alpha")).await,
        Err(Error::Unavailable)
    ));
    let report = f.maintain(IndexMaintenance::Validate).await.unwrap();
    assert!(!report.installed);
    assert_eq!(report.format_version, None);
    assert_eq!(report.documents, 1);
    assert_eq!(report.indexed, 0);
    assert_eq!(report.stale, 1);

    // Invalidate on an absent overlay is a no-op.
    let report = f.maintain(IndexMaintenance::Invalidate).await.unwrap();
    assert!(!report.installed);
    assert_eq!(report.removed, 0);

    let report = f.maintain(IndexMaintenance::Rebuild).await.unwrap();
    assert!(report.installed);
    assert_eq!(report.format_version, Some(1));
    assert_eq!(report.documents, 1);
    assert_eq!(report.indexed, 1);
    assert_eq!(report.updated, 1);
    assert!(report.integrity);

    let validated = f.maintain(IndexMaintenance::Validate).await.unwrap();
    assert!(validated.installed);
    assert_eq!(validated.documents, 1);
    assert_eq!(validated.indexed, 1);
    assert_eq!(validated.updated, 0);
    assert_eq!(validated.stale, 0);
    assert!(validated.integrity);

    let hits = f.search(query("alpha")).await.unwrap();
    assert_eq!(hits.len(), 1);
}

#[tokio::test]
async fn search_rebuild_on_fresh_repository_is_empty_not_unavailable() {
    // The personal tables are installed lazily by the first save. Maintenance
    // on a freshly provisioned repository must succeed with an empty index.
    let f = Fixture::new("search-empty-repo");
    let report = f.maintain(IndexMaintenance::Rebuild).await.unwrap();
    assert!(report.installed);
    assert_eq!(report.documents, 0);
    assert_eq!(report.indexed, 0);
    assert!(report.integrity);
    let report = f.maintain(IndexMaintenance::Validate).await.unwrap();
    assert!(report.installed);
    assert!(report.integrity);
    assert!(f.search(query("anything")).await.unwrap().is_empty());
}

#[tokio::test]
async fn search_matches_all_fields_case_and_unicode() {
    let f = Fixture::new("search-fields");
    let a = f
        .create(
            None,
            draft_full(
                "Café Démarrage",
                "Résumé rapide",
                "Le corps contient 漢字 and Ελληνικά",
                "lesson",
                "high",
                &["RustLang", "machine learning"],
            ),
        )
        .await;
    let b = f
        .create(None, draft("Other", "café démarrage lowercase"))
        .await;
    f.maintain(IndexMaintenance::Rebuild).await.unwrap();

    // Case-insensitive Unicode matching across fields.
    let hits = f.search(query("CAFÉ")).await.unwrap();
    assert_eq!(hits.len(), 2, "both documents contain the folded term");
    let hits = f.search(query("démarrage")).await.unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(f.search(query("漢字")).await.unwrap()[0].memory, a);
    assert_eq!(f.search(query("ελληνικά")).await.unwrap()[0].memory, a);
    assert_eq!(f.search(query("rapide")).await.unwrap()[0].memory, a);
    assert_eq!(f.search(query("rustlang")).await.unwrap()[0].memory, a);
    assert!(f
        .search(query("lesson"))
        .await
        .unwrap()
        .iter()
        .any(|hit| hit.memory == a));
    assert!(f.search(query("absenttoken")).await.unwrap().is_empty());

    // The snippet comes from the verified canonical document.
    let hit = &f.search(query("漢字")).await.unwrap()[0];
    assert_eq!(hit.memory, a);
    assert!(hit.snippet.contains("漢字"));
    let _ = b;
}

#[tokio::test]
async fn search_multiword_requires_all_terms() {
    let f = Fixture::new("search-multiword");
    let a = f.create(None, draft("Doc", "alpha beta gamma")).await;
    f.maintain(IndexMaintenance::Rebuild).await.unwrap();
    assert_eq!(f.search(query("alpha gamma")).await.unwrap().len(), 1);
    assert_eq!(f.search(query("alpha, beta!")).await.unwrap().len(), 1);
    assert!(f.search(query("alpha delta")).await.unwrap().is_empty());
    assert!(f.search(query("DELTA ALPHA")).await.unwrap().is_empty());
    let hit = &f.search(query("gamma alpha")).await.unwrap()[0];
    assert_eq!(hit.memory, a);
}

#[tokio::test]
async fn search_weighted_ranking_and_deterministic_ties() {
    let f = Fixture::new("search-rank");
    let filler = "filler";
    // Equal token counts isolate the approved column weights.
    let title = f
        .create(
            None,
            draft_full(
                "zebra",
                filler,
                "filler filler filler",
                "lesson",
                "medium",
                &[filler],
            ),
        )
        .await;
    let tags = f
        .create(
            None,
            draft_full(
                filler,
                filler,
                "filler filler filler",
                "lesson",
                "medium",
                &["zebra"],
            ),
        )
        .await;
    let summary = f
        .create(
            None,
            draft_full(
                filler,
                "zebra",
                "filler filler filler",
                "lesson",
                "medium",
                &[filler],
            ),
        )
        .await;
    let body = f
        .create(
            None,
            draft_full(
                filler,
                filler,
                "zebra filler filler",
                "lesson",
                "medium",
                &[filler],
            ),
        )
        .await;
    let kind = f
        .create(
            None,
            draft_full(
                filler,
                filler,
                "filler filler filler",
                "reference",
                "medium",
                &[filler],
            ),
        )
        .await;
    let kind_body = f
        .create(
            None,
            draft_full(
                filler,
                filler,
                "reference filler filler",
                "lesson",
                "medium",
                &[filler],
            ),
        )
        .await;
    f.maintain(IndexMaintenance::Rebuild).await.unwrap();

    let ranked = ids(&f.search(query("zebra")).await.unwrap());
    assert_eq!(ranked, vec![title, tags, summary, body], "weights 5,4,3,1");
    let kind_ranked = ids(&f.search(query("reference")).await.unwrap());
    assert_eq!(
        kind_ranked,
        vec![kind, kind_body],
        "type weight 2 over body 1"
    );

    // Identical documents tie on BM25 and break by memory id, every run.
    let twin_a = f.create(None, draft("Twin", "identical text")).await;
    let twin_b = f.create(None, draft("Twin", "identical text")).await;
    let mut expected = vec![twin_a, twin_b];
    expected.sort();
    for _ in 0..3 {
        assert_eq!(ids(&f.search(query("twin")).await.unwrap()), expected);
    }
}

#[tokio::test]
async fn search_filters_and_result_limits() {
    let f = Fixture::new("search-filters");
    let one = f
        .create(
            Some("proj-one"),
            draft_full(
                "Shared",
                "shared token",
                "shared token",
                "lesson",
                "high",
                &["red", "blue"],
            ),
        )
        .await;
    let two = f
        .create(
            Some("proj-two"),
            draft_full(
                "Shared",
                "shared token",
                "shared token",
                "decision",
                "low",
                &["red"],
            ),
        )
        .await;
    let three = f
        .create(
            None,
            draft_full(
                "Shared",
                "shared token",
                "shared token",
                "lesson",
                "low",
                &["green"],
            ),
        )
        .await;
    f.maintain(IndexMaintenance::Rebuild).await.unwrap();

    let with = |mut q: SearchQuery| {
        q.text = "shared".into();
        q
    };

    assert_eq!(
        f.search_ids(with(SearchQuery {
            project: Some("proj-one".into()),
            ..SearchQuery::default()
        }))
        .await,
        vec![one.clone()]
    );
    assert_eq!(
        f.search_ids(with(SearchQuery {
            knowledge_type: Some("decision".into()),
            ..SearchQuery::default()
        }))
        .await,
        vec![two.clone()]
    );
    assert_eq!(
        f.search_ids(with(SearchQuery {
            importance: Some("low".into()),
            ..SearchQuery::default()
        }))
        .await,
        {
            let mut expected = vec![two.clone(), three.clone()];
            expected.sort();
            expected
        }
    );
    {
        let mut actual = f
            .search_ids(with(SearchQuery {
                tags: vec!["RED".into()],
                ..SearchQuery::default()
            }))
            .await;
        actual.sort();
        let mut expected = vec![one.clone(), two.clone()];
        expected.sort();
        assert_eq!(actual, expected);
    }
    assert_eq!(
        f.search_ids(with(SearchQuery {
            tags: vec!["red".into(), "blue".into()],
            ..SearchQuery::default()
        }))
        .await,
        vec![one.clone()]
    );
    assert!(
        matches!(
            f.search(with(SearchQuery {
                workspace: Some(f.binding.repository_id().into()),
                ..SearchQuery::default()
            }))
            .await,
            Err(Error::Denied)
        ),
        "a foreign workspace filter is denied"
    );
    // The bound workspace is accepted.
    let workspace = f
        .search(with(SearchQuery {
            workspace: Some(
                Connection::open(database_path(&f.root))
                    .unwrap()
                    .query_row("SELECT workspace_id FROM repository_identity", [], |r| {
                        r.get::<_, String>(0)
                    })
                    .unwrap(),
            ),
            ..SearchQuery::default()
        }))
        .await
        .unwrap();
    assert_eq!(workspace.len(), 3);

    // Bounded results.
    let limited = f
        .search(with(SearchQuery {
            limit: Some(2),
            ..SearchQuery::default()
        }))
        .await
        .unwrap();
    assert_eq!(limited.len(), 2);
    let all = f.search(with(SearchQuery::default())).await.unwrap();
    assert_eq!(all.len(), 3, "default limit is 20");

    // Invalid filters.
    for bad in [
        SearchQuery {
            knowledge_type: Some("custom".into()),
            ..with(SearchQuery::default())
        },
        SearchQuery {
            importance: Some("urgent".into()),
            ..with(SearchQuery::default())
        },
        SearchQuery {
            project: Some("a/b".into()),
            ..with(SearchQuery::default())
        },
        SearchQuery {
            tags: vec!["bad\ttag".into()],
            ..with(SearchQuery::default())
        },
        SearchQuery {
            tags: (0..17).map(|i| format!("tag{i}")).collect(),
            ..with(SearchQuery::default())
        },
        SearchQuery {
            limit: Some(0),
            ..with(SearchQuery::default())
        },
    ] {
        assert!(matches!(f.search(bad).await, Err(Error::Invalid)));
    }
}

#[test]
fn search_limit_normalization_bounds() {
    assert_eq!(normalized_limit(None).unwrap(), 20);
    assert_eq!(normalized_limit(Some(1)).unwrap(), 1);
    assert_eq!(normalized_limit(Some(100)).unwrap(), 100);
    assert_eq!(normalized_limit(Some(150)).unwrap(), 100);
    assert!(matches!(normalized_limit(Some(0)), Err(Error::Invalid)));
}

#[tokio::test]
async fn search_query_bounds_and_literal_escaping() {
    let f = Fixture::new("search-input");
    let a = f
        .create(None, draft("Operator", "OR NEAR* ^title:secret"))
        .await;
    f.maintain(IndexMaintenance::Rebuild).await.unwrap();

    // Bounds.
    assert!(matches!(f.search(query("")).await, Err(Error::Invalid)));
    assert!(matches!(f.search(query("   ")).await, Err(Error::Invalid)));
    assert!(matches!(
        f.search(query(&"a".repeat(MAX_QUERY_BYTES + 1))).await,
        Err(Error::Invalid)
    ));
    assert!(matches!(
        f.search(query("nul\0byte")).await,
        Err(Error::Invalid)
    ));
    let many = (0..=MAX_TERMS)
        .map(|i| format!("t{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    assert!(matches!(f.search(query(&many)).await, Err(Error::Invalid)));

    // Adversarial input stays literal: no error, no panic, no operator.
    for adversarial in [
        "\"",
        "\"\"",
        "NEAR(a b)",
        "a OR b",
        "a AND b",
        "*",
        "^",
        "title:secret",
        "'; DROP TABLE search_fts; --",
        "-)",
        "\"unterminated",
        "foo*bar",
        "AND",
        "memory:operator",
        "{}[]()",
    ] {
        let outcome = f.search(query(adversarial)).await;
        assert!(
            outcome.is_ok(),
            "adversarial input must be literal: {adversarial}"
        );
    }
    // The overlay survived every input.
    let hits = f.search(query("operator")).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].memory, a);

    // A query with no alphanumeric term is an empty result, not an error.
    assert!(f.search(query("*** ---")).await.unwrap().is_empty());
}

#[tokio::test]
async fn search_cross_owner_and_revoked_session_denied() {
    let owner = Fixture::new("search-owner");
    let outsider = Fixture::new("search-outsider");
    owner.create(None, draft("Secret", "secret token")).await;
    owner.maintain(IndexMaintenance::Rebuild).await.unwrap();

    // A different owner's repository never sees the document. Their own
    // overlay is absent, so the honest result is Unavailable, never a hit.
    let denied = outsider.search(query("secret")).await;
    assert!(matches!(denied, Err(Error::Unavailable)));
    assert!(
        !outsider
            .maintain(IndexMaintenance::Validate)
            .await
            .unwrap()
            .installed
    );

    // Revoked session: authentication-required (401), never denial (403)
    // (MA-RUNTIME-R1 taxonomy).
    owner.a.logout(owner.k.expose_secret()).unwrap();
    assert!(matches!(
        owner.search(query("secret")).await,
        Err(Error::Unauthorized)
    ));
    assert!(matches!(
        owner.maintain(IndexMaintenance::Rebuild).await,
        Err(Error::Unauthorized)
    ));
}

#[tokio::test]
async fn search_archive_excluded_and_restore_visible() {
    let f = Fixture::new("search-lifecycle");
    let memory = f.create(None, draft("Lifecycle", "lifecycle token")).await;
    f.maintain(IndexMaintenance::Rebuild).await.unwrap();
    assert_eq!(f.search(query("lifecycle")).await.unwrap().len(), 1);

    let head = f.read(&memory).await;
    let archive = f
        .prepare(Change::Archive {
            memory: memory.clone(),
            expected: head.integrity().unwrap(),
        })
        .await;
    let archived_integrity = archive.document().integrity().unwrap();
    f.save(archive).await;
    assert!(f.search(query("lifecycle")).await.unwrap().is_empty());

    // Historical access stays explicit and authorized.
    let Response::Document(_) = f
        .run(Request::History {
            memory: memory.clone(),
            revision: 2,
        })
        .await
        .unwrap()
    else {
        panic!("expected archived history")
    };

    let restore = f
        .prepare(Change::Restore {
            memory: memory.clone(),
            expected: archived_integrity,
            revision: 1,
        })
        .await;
    f.save(restore).await;
    let hits = f.search(query("lifecycle")).await.unwrap();
    assert_eq!(hits.len(), 1, "restored memory is indexed exactly once");
    assert_eq!(hits[0].memory, memory);
    assert_eq!(hits[0].revision, 3);
}

#[tokio::test]
async fn search_edit_reindexes_and_external_modification_excluded() {
    let f = Fixture::new("search-external");
    let memory = f
        .create(None, draft("Editable", "originaltoken body"))
        .await;
    f.maintain(IndexMaintenance::Rebuild).await.unwrap();
    assert_eq!(f.search(query("originaltoken")).await.unwrap().len(), 1);

    let head = f.read(&memory).await;
    f.save(
        f.prepare(Change::Edit {
            memory: memory.clone(),
            expected: head.integrity().unwrap(),
            draft: draft("Editable", "replacementtoken body"),
        })
        .await,
    )
    .await;
    assert!(f.search(query("originaltoken")).await.unwrap().is_empty());
    assert_eq!(f.search(query("replacementtoken")).await.unwrap().len(), 1);

    // External edit: excluded, never adopted, never overwritten.
    let path = f.path(&*f.read(&memory).await);
    let original = std::fs::read(&path).unwrap();
    std::fs::write(&path, b"external change").unwrap();
    assert!(f
        .search(query("replacementtoken"))
        .await
        .unwrap()
        .is_empty());
    let report = f.maintain(IndexMaintenance::Validate).await.unwrap();
    assert!(report.invalid >= 1);
    assert!(!report.integrity);
    assert_eq!(std::fs::read(&path).unwrap(), b"external change");

    // The unexpected edit is preserved until the owner resolves it.
    std::fs::write(&path, &original).unwrap();
    assert_eq!(f.search(query("replacementtoken")).await.unwrap().len(), 1);
}

#[tokio::test]
async fn search_missing_stale_and_corrupt_index_fail_safe() {
    let f = Fixture::new("search-corrupt");
    let memory = f
        .create(None, draft("Corruption", "corruption token"))
        .await;

    // Missing (after explicit drop/invalidation).
    f.maintain(IndexMaintenance::Invalidate).await.unwrap();
    assert!(matches!(
        f.search(query("corruption")).await,
        Err(Error::Unavailable)
    ));

    // Installed and valid.
    f.maintain(IndexMaintenance::Rebuild).await.unwrap();
    assert_eq!(f.search(query("corruption")).await.unwrap().len(), 1);

    // Stale metadata: excluded, not returned.
    let db = f.database();
    db.execute("UPDATE search_documents SET integrity='stale'", [])
        .unwrap();
    assert!(f.search(query("corruption")).await.unwrap().is_empty());
    let report = f.maintain(IndexMaintenance::Validate).await.unwrap();
    assert!(report.installed);
    assert_eq!(report.documents, 1);
    assert_eq!(report.indexed, 0);
    assert!(report.stale >= 1);
    assert!(!report.integrity);

    // Reconcile repairs the stale row.
    let report = f.maintain(IndexMaintenance::Reconcile).await.unwrap();
    assert_eq!(report.documents, 1);
    assert_eq!(report.indexed, 1);
    assert_eq!(report.updated, 1);
    assert_eq!(report.stale, 1);
    assert!(report.integrity);
    assert_eq!(f.search(query("corruption")).await.unwrap().len(), 1);

    // Unsupported format version: unusable, never silently accepted.
    db.execute("PRAGMA ignore_check_constraints=ON", [])
        .unwrap();
    db.execute("UPDATE search_meta SET format_version=99", [])
        .unwrap();
    assert!(matches!(
        f.search(query("corruption")).await,
        Err(Error::Unavailable)
    ));
    let report = f.maintain(IndexMaintenance::Validate).await.unwrap();
    assert!(report.installed);
    assert!(!report.integrity);
    assert_eq!(report.format_version, Some(99));

    // Rebuild replaces the unusable overlay.
    let report = f.maintain(IndexMaintenance::Rebuild).await.unwrap();
    assert_eq!(report.format_version, Some(1));
    assert_eq!(f.search(query("corruption")).await.unwrap().len(), 1);

    // Missing FTS row: documents says indexed, the index has no content.
    db.execute(
        "DELETE FROM search_fts WHERE memory=?1",
        rusqlite::params![memory],
    )
    .unwrap();
    assert!(f.search(query("corruption")).await.unwrap().is_empty());
    let report = f.maintain(IndexMaintenance::Validate).await.unwrap();
    assert!(!report.integrity);
    f.maintain(IndexMaintenance::Reconcile).await.unwrap();
    assert_eq!(f.search(query("corruption")).await.unwrap().len(), 1);
}

#[tokio::test]
async fn search_rebuild_idempotent_and_no_duplicates() {
    let f = Fixture::new("search-rebuild");
    for i in 0..3 {
        f.create(None, draft(&format!("Doc {i}"), "shared token"))
            .await;
    }
    let first = f.maintain(IndexMaintenance::Rebuild).await.unwrap();
    assert_eq!((first.documents, first.indexed, first.updated), (3, 3, 3));
    let second = f.maintain(IndexMaintenance::Rebuild).await.unwrap();
    assert_eq!(
        (second.documents, second.indexed, second.updated),
        (3, 3, 3)
    );
    let reconciled = f.maintain(IndexMaintenance::Reconcile).await.unwrap();
    assert_eq!(
        (
            reconciled.documents,
            reconciled.indexed,
            reconciled.updated,
            reconciled.removed
        ),
        (3, 3, 0, 0)
    );
    let db = f.database();
    assert_eq!(
        db.query_row("SELECT count(*) FROM search_documents", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        3
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM search_fts", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        3
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM (SELECT memory FROM search_documents GROUP BY memory HAVING count(*)>1)",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );

    // Interrupted publication never leaves a partial index row.
    let memory = f
        .create(None, draft("Interrupted", "interrupt token"))
        .await;
    let head = f.read(&memory).await;
    let mut review = f
        .prepare(Change::Edit {
            memory: memory.clone(),
            expected: head.integrity().unwrap(),
            draft: draft("Interrupted", "afterresume token"),
        })
        .await;
    let operation = f.decide(&review, Choice::Approve).await;
    review.interrupt = true;
    assert!(matches!(
        f.run(Request::Publish {
            review,
            operation: operation.clone()
        })
        .await,
        Err(Error::Unavailable)
    ));
    assert!(f.search(query("afterresume")).await.unwrap().is_empty());
    f.run(Request::Resume { operation }).await.unwrap();
    let hits = f.search(query("afterresume")).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].memory, memory);
    let report = f.maintain(IndexMaintenance::Rebuild).await.unwrap();
    assert_eq!(report.documents, 4);
}

#[tokio::test]
async fn search_concurrent_reads_writes_and_interruption_recovery() {
    let f = Fixture::new("search-concurrent");
    f.create(None, draft("Base", "base token")).await;
    f.maintain(IndexMaintenance::Rebuild).await.unwrap();

    let write = async {
        let memory = f.create(None, draft("Added", "concurrent token")).await;
        memory
    };
    let reads = async {
        let mut seen = Vec::new();
        for _ in 0..4 {
            seen.push(f.search(query("token")).await.unwrap().len());
        }
        seen
    };
    let (memory, seen) = tokio::join!(write, reads);
    // The per-repository FIFO serializes; every read is a coherent snapshot.
    assert!(seen.iter().all(|count| *count >= 1 && *count <= 2));
    let final_hits = f.search(query("concurrent")).await.unwrap();
    assert_eq!(final_hits.len(), 1);
    assert_eq!(final_hits[0].memory, memory);

    // Concurrent maintenance and search also serialize safely.
    let (report, hits) = tokio::join!(
        f.maintain(IndexMaintenance::Reconcile),
        f.search(query("base"))
    );
    assert!(report.unwrap().integrity);
    assert_eq!(hits.unwrap().len(), 1);
}

#[tokio::test]
async fn search_sqlite_integrity_foreign_keys_and_query_plan() {
    let f = Fixture::new("search-sqlite");
    f.create(Some("proj"), draft("Plan", "plan token")).await;
    f.maintain(IndexMaintenance::Rebuild).await.unwrap();
    let db = f.database();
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
    let plan: Vec<String> = {
        let mut statement = db
            .prepare(&format!("EXPLAIN QUERY PLAN {}", candidate_sql()))
            .unwrap();
        let rows = statement
            .query_map(
                rusqlite::params![
                    "\"plan\"",
                    Option::<String>::None,
                    Option::<String>::None,
                    Option::<String>::None,
                    0i64
                ],
                |row| row.get::<_, String>(3),
            )
            .unwrap();
        rows.map(|row| row.unwrap()).collect()
    };
    let joined = plan.join("\n");
    assert!(
        joined.contains("VIRTUAL TABLE INDEX"),
        "plan uses the FTS index: {joined}"
    );
    println!("MVP-02 query plan:\n{joined}");
}

#[tokio::test]
async fn search_never_mutates_canonical_markdown() {
    let f = Fixture::new("search-readonly");
    let one = f.create(Some("proj"), draft("One", "readonly token")).await;
    let two = f.create(None, draft("Two", "readonly token")).await;
    let paths: Vec<PathBuf> = vec![f.path(&*f.read(&one).await), f.path(&*f.read(&two).await)];
    let before: Vec<Vec<u8>> = paths.iter().map(|p| std::fs::read(p).unwrap()).collect();
    f.maintain(IndexMaintenance::Rebuild).await.unwrap();
    f.search(query("readonly")).await.unwrap();
    f.maintain(IndexMaintenance::Validate).await.unwrap();
    f.maintain(IndexMaintenance::Reconcile).await.unwrap();
    let after: Vec<Vec<u8>> = paths.iter().map(|p| std::fs::read(p).unwrap()).collect();
    assert_eq!(before, after, "canonical bytes are preserved exactly");
}

#[tokio::test]
async fn search_overlay_keeps_repository_opening_compatible() {
    let f = Fixture::new("search-compat");
    f.create(None, draft("Compat", "compat token")).await;
    f.maintain(IndexMaintenance::Rebuild).await.unwrap();
    let db = f.database();
    // The operational schema version is unchanged by the overlay.
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert_eq!(
        super::super::compatibility::classify_schema(&db).unwrap(),
        super::super::compatibility::SchemaCompatibility::FoundationV2
    );
    drop(db);
    // Release the managed worker's held writer lock before an independent
    // open. The accepted opener then opens and releases the repository with
    // the overlay present.
    assert!(f.s.shutdown().await);
    let opened =
        super::super::opening::open_existing_repository(&f.binding, f.fixture.deployment())
            .expect("open with the overlay present");
    assert_eq!(opened.repository_id(), f.binding.repository_id());
}

#[test]
fn search_mode_defaults_to_keyword_and_serializes_lowercase() {
    assert_eq!(SearchMode::default(), SearchMode::Keyword);
    assert_eq!(SearchQuery::default().mode, SearchMode::Keyword);
    assert_eq!(
        serde_json::to_string(&SearchMode::Semantic).unwrap(),
        "\"semantic\""
    );
    assert_eq!(
        serde_json::from_str::<SearchMode>("\"hybrid\"").unwrap(),
        SearchMode::Hybrid
    );
    assert!(serde_json::from_str::<SearchMode>("\"Hybrid\"").is_err());
}

#[tokio::test]
async fn emb08_candidates_preserve_input_order_and_canonical_snippet() {
    let f = Fixture::new("candidates-order");
    // No FTS rebuild: candidate revalidation must not depend on the overlay.
    let a = f
        .create(
            Some("proj-a"),
            draft_full(
                "Alpha",
                "alpha summary",
                "alphatoken in the alpha body",
                "lesson",
                "high",
                &["red"],
            ),
        )
        .await;
    let b = f
        .create(
            Some("proj-b"),
            draft_full(
                "Beta",
                "beta summary",
                "betatoken in the beta body",
                "decision",
                "low",
                &["blue"],
            ),
        )
        .await;
    let c = f
        .create(
            None,
            draft_full(
                "Gamma",
                "gamma summary",
                "gammatoken in the gamma body",
                "reference",
                "medium",
                &["red", "green"],
            ),
        )
        .await;
    let hits = f
        .search_candidates(
            vec![
                f.candidate_for(&c).await,
                f.candidate_for(&b).await,
                f.candidate_for(&a).await,
            ],
            "alphatoken betatoken gammatoken",
        )
        .await
        .unwrap();
    assert_eq!(ids(&hits), vec![c.clone(), b.clone(), a.clone()]);
    assert!(hits[0].snippet.contains("gammatoken"));
    assert!(hits[1].snippet.contains("betatoken"));
    assert!(hits[2].snippet.contains("alphatoken"));
    for hit in &hits {
        assert!(hit.snippet.chars().count() <= 162, "bounded snippet");
    }

    // Filters rechecked against the loaded canonical document.
    let ca = f.candidate_for(&a).await;
    let cb = f.candidate_for(&b).await;
    let cc = f.candidate_for(&c).await;
    assert_eq!(
        f.search_candidates_filtered(
            vec![ca.clone(), cb.clone(), cc.clone()],
            Some("proj-a"),
            None,
            None,
            Vec::new()
        )
        .await,
        vec![a.clone()]
    );
    assert_eq!(
        f.search_candidates_filtered(
            vec![ca.clone(), cb.clone(), cc.clone()],
            None,
            Some("decision"),
            None,
            Vec::new()
        )
        .await,
        vec![b.clone()]
    );
    assert_eq!(
        f.search_candidates_filtered(
            vec![ca.clone(), cb.clone(), cc.clone()],
            None,
            None,
            Some("medium"),
            Vec::new()
        )
        .await,
        vec![c.clone()]
    );
    assert_eq!(
        f.search_candidates_filtered(
            vec![ca, cb, cc],
            None,
            None,
            None,
            vec!["RED".into(), "green".into()]
        )
        .await,
        vec![c.clone()]
    );
}

#[tokio::test]
async fn emb08_candidates_exclude_stale_wrong_hash_archived_and_tampered() {
    let f = Fixture::new("candidates-exclude");
    let good = f
        .create(None, draft("Good", "goodtoken canonical body"))
        .await;
    let stale = f
        .create(None, draft("Stale", "staleoriginal canonical body"))
        .await;
    let stale_candidate_v1 = f.candidate_for(&stale).await;
    let archived = f
        .create(None, draft("Archived", "archivedtoken canonical body"))
        .await;
    let archived_candidate = f.candidate_for(&archived).await;
    let tampered = f
        .create(None, draft("Tampered", "tamperedtoken canonical body"))
        .await;
    let tampered_candidate = f.candidate_for(&tampered).await;

    // Edit makes the v1 candidate stale; archive supersedes its head.
    let head = f.read(&stale).await;
    f.save(
        f.prepare(Change::Edit {
            memory: stale.clone(),
            expected: head.integrity().unwrap(),
            draft: draft("Stale", "stalereplacement canonical body"),
        })
        .await,
    )
    .await;
    let head = f.read(&archived).await;
    f.save(
        f.prepare(Change::Archive {
            memory: archived.clone(),
            expected: head.integrity().unwrap(),
        })
        .await,
    )
    .await;

    // External tamper: the canonical bytes no longer match settlement.
    let path = f.path(&*f.read(&tampered).await);
    let original = std::fs::read(&path).unwrap();
    std::fs::write(&path, b"external change with forgedtoken").unwrap();

    let wrong_hash = VectorCandidate {
        memory: good.clone(),
        revision: 1,
        content_hash: "0".repeat(64),
    };
    let wrong_revision = VectorCandidate {
        revision: 99,
        ..f.candidate_for(&good).await
    };
    let hits = f
        .search_candidates(
            vec![
                wrong_hash,
                wrong_revision,
                stale_candidate_v1,
                archived_candidate,
                tampered_candidate.clone(),
                f.candidate_for(&good).await,
                f.candidate_for(&stale).await,
            ],
            "token",
        )
        .await
        .unwrap();
    assert_eq!(
        ids(&hits),
        vec![good.clone(), stale.clone()],
        "only canonical-valid active heads disclose"
    );
    assert!(
        hits.iter().all(|hit| !hit.snippet.contains("forgedtoken")),
        "snippet never comes from tampered bytes"
    );

    // Restoring the canonical bytes makes the same candidate valid again.
    std::fs::write(&path, &original).unwrap();
    let hits = f
        .search_candidates(vec![tampered_candidate], "tamperedtoken")
        .await
        .unwrap();
    assert_eq!(ids(&hits), vec![tampered.clone()]);
    assert!(hits[0].snippet.contains("tamperedtoken"));
}

#[tokio::test]
#[ignore = "manual representative performance measurement"]
async fn search_performance_measurement() {
    use std::time::Instant;
    let f = Fixture::new("search-perf");
    let count = 100;
    let started = Instant::now();
    for i in 0..count {
        f.create(
            Some(if i % 2 == 0 { "proj-a" } else { "proj-b" }),
            draft_full(
                &format!("Performance document {i}"),
                "representative summary text",
                "representative body text with retrieval keywords and unicode café Ελληνικά",
                "technical_knowledge",
                ["critical", "high", "medium", "low"][i % 4],
                &["performance", "fts5"],
            ),
        )
        .await;
    }
    let write_time = started.elapsed();
    let rebuild_started = Instant::now();
    let report = f.maintain(IndexMaintenance::Rebuild).await.unwrap();
    let rebuild_time = rebuild_started.elapsed();
    let search_started = Instant::now();
    for _ in 0..20 {
        let hits = f.search(query("retrieval keywords")).await.unwrap();
        assert!(!hits.is_empty());
    }
    let search_time = search_started.elapsed() / 20;
    eprintln!(
        "MVP-02 performance: documents={count} write_total={write_time:?} rebuild={rebuild_time:?} mean_search={search_time:?} indexed={}",
        report.indexed
    );
}

/// MA-MVP-A-R1 (C8): the FTS-invalidate status path must report the
/// indexing ledger jobs, not None, whenever jobs exist. Pins the
/// MVP-03B remediation that populated `vector_jobs` through the same
/// `job_counts` helper the Validate path uses.
#[tokio::test]
async fn r1_invalidate_reports_vector_jobs_matching_job_counts_when_jobs_exist() {
    let f = Fixture::new("r1-invalidate-vector-jobs");
    // Publish schedules a durable embed job under the default identity.
    f.create(None, draft("Counted", "countedtoken body")).await;
    f.maintain(IndexMaintenance::Rebuild).await.unwrap();

    let validated = f.maintain(IndexMaintenance::Validate).await.unwrap();
    let expected = validated
        .vector_jobs
        .expect("validate reports vector jobs when the ledger exists");
    assert_eq!(expected.pending, 1, "the published job is pending");

    let report = f.maintain(IndexMaintenance::Invalidate).await.unwrap();
    assert!(!report.installed, "invalidate drops the FTS overlay");
    assert_eq!(
        report.vector_jobs,
        Some(expected),
        "invalidate reports the same vector_jobs counts as validate (job_counts)"
    );
}

// -- MA-INDEX-R1 recovery and reconciliation tests ----------------------------

#[tokio::test]
async fn ma_index_r1_provisioning_auto_initializes_fts5() {
    let mut fixture = BindingFixture::create("r1-auto-provision");
    fixture.with_connection(|db| {
        assert_eq!(db.execute("DELETE FROM repositories", []).unwrap(), 1);
    });
    let session = SessionSecret::from_presented(fixture.session_secret()).unwrap();
    let deployment = fixture.deployment().clone();
    let authority = Arc::new(fixture.take_authority());
    let service = PersonalRepositoryService::new(deployment, authority).unwrap();
    let status = service
        .provision_personal_repository(&session)
        .await
        .expect("provision");
    assert_eq!(status, super::super::PersonalRepositoryStatus::Ready);

    // Provisioned repository immediately has a healthy empty FTS5 index.
    let report = match service
        .memory(&session, Request::MaintainIndex(IndexMaintenance::Validate))
        .await
        .unwrap()
    {
        Response::Index(r) => r,
        _ => panic!("expected Index"),
    };
    assert!(report.installed);
    assert_eq!(report.format_version, Some(1));
    assert_eq!(report.documents, 0);
    assert_eq!(report.indexed, 0);
    assert_eq!(report.stale, 0);
    assert!(report.integrity);

    // Keyword search works immediately without manual rebuild.
    let hits = match service
        .memory(&session, Request::Search(query("nothing")))
        .await
        .unwrap()
    {
        Response::Found(hits) => hits,
        _ => panic!("expected Found"),
    };
    assert!(hits.is_empty());

    // First published memory is automatically indexed and searchable.
    let review = match service
        .memory(
            &session,
            Request::Prepare(Change::Create {
                project: None,
                draft: draft("Provisioned Memory", "autoprovisioned keyword token"),
            }),
        )
        .await
        .unwrap()
    {
        Response::Prepared(r) => r,
        _ => panic!("expected Prepared"),
    };
    let mut candidate = review.candidate();
    candidate.action = Choice::Approve;
    let Outcome::Presented(prompt) = service
        .approval(&session, Command::Present(candidate))
        .await
        .unwrap()
    else {
        panic!("expected prompt");
    };
    let Outcome::Committed(decided) = service
        .approval(
            &session,
            Command::Decide {
                prompt,
                request: new_uuid7(),
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected committed");
    };
    service
        .memory(
            &session,
            Request::Publish {
                review,
                operation: decided.operation,
            },
        )
        .await
        .unwrap();

    let after = match service
        .memory(&session, Request::MaintainIndex(IndexMaintenance::Validate))
        .await
        .unwrap()
    {
        Response::Index(r) => r,
        _ => panic!("expected Index"),
    };
    assert!(after.installed);
    assert!(after.integrity);
    assert_eq!(after.documents, 1);
    assert_eq!(after.indexed, 1);
    assert_eq!(after.updated, 0);
    assert_eq!(after.stale, 0);

    let hits = match service
        .memory(&session, Request::Search(query("autoprovisioned")))
        .await
        .unwrap()
    {
        Response::Found(hits) => hits,
        _ => panic!("expected Found"),
    };
    assert_eq!(hits.len(), 1);
    assert!(service.shutdown().await);
}

#[tokio::test]
async fn ma_index_r1_empty_provisioned_and_recovered() {
    use crate::{IndexingCommand, IndexingResponse};

    let f = Fixture::new("r1-empty-recovery");
    // Legacy empty fixture starts without FTS5; RecoverFts heals it cleanly.
    assert!(matches!(
        f.search(query("anything")).await,
        Err(Error::Unavailable)
    ));
    let principal = f.s.indexing_principal(&f.k).await.unwrap();
    let recovered = match f
        .s
        .indexing(&principal, IndexingCommand::RecoverFts { max_documents: 4 })
        .await
        .unwrap()
    {
        IndexingResponse::FtsRecovered(r) => r,
        other => panic!("unexpected response: {other:?}"),
    };
    assert!(recovered.installed);
    assert_eq!(recovered.recovered, 0);
    assert_eq!(recovered.removed, 0);
    assert_eq!(recovered.remaining, 0);
    assert!(recovered.integrity);
    assert!(f.search(query("anything")).await.unwrap().is_empty());

    // Dropping the overlay on an empty repo fails closed, then RecoverFts heals it again.
    f.maintain(IndexMaintenance::Invalidate).await.unwrap();
    assert!(matches!(
        f.search(query("anything")).await,
        Err(Error::Unavailable)
    ));
    let recovered2 = match f
        .s
        .indexing(&principal, IndexingCommand::RecoverFts { max_documents: 4 })
        .await
        .unwrap()
    {
        IndexingResponse::FtsRecovered(r) => r,
        other => panic!("unexpected response: {other:?}"),
    };
    assert!(recovered2.installed);
    assert!(recovered2.integrity);
    assert!(f.search(query("anything")).await.unwrap().is_empty());
}

#[tokio::test]
async fn ma_index_r1_populated_interrupted_and_revoked_recovery() {
    use crate::{IndexingCommand, IndexingError, IndexingResponse};

    let f = Fixture::new("r1-populated-interrupted");
    let mut paths_and_bytes = Vec::new();
    for i in 0..5 {
        let id = f
            .create(
                None,
                draft(&format!("Recoverable {i}"), &format!("recovtoken item{i}")),
            )
            .await;
        let doc = f.read(&id).await;
        let p = f.path(&doc);
        paths_and_bytes.push((p.clone(), std::fs::read(&p).unwrap()));
    }

    // Legacy fixture has 5 canonical documents and no FTS5 overlay yet.
    let before = f.maintain(IndexMaintenance::Validate).await.unwrap();
    assert!(!before.installed);
    assert_eq!(before.documents, 5);
    assert_eq!(before.indexed, 0);
    assert_eq!(before.stale, 5);

    let principal = f.s.indexing_principal(&f.k).await.unwrap();

    // Bounded step 1 (simulating interruption after 2 of 5 documents).
    let step1 = match f
        .s
        .indexing(&principal, IndexingCommand::RecoverFts { max_documents: 2 })
        .await
        .unwrap()
    {
        IndexingResponse::FtsRecovered(r) => r,
        other => panic!("unexpected: {other:?}"),
    };
    assert!(step1.installed);
    assert_eq!(step1.recovered, 2);
    assert_eq!(step1.remaining, 3);
    assert!(!step1.integrity);

    // Mid-recovery Validate accurately reports 2 of 5 indexed and 3 stale.
    let mid = f.maintain(IndexMaintenance::Validate).await.unwrap();
    assert_eq!(mid.documents, 5);
    assert_eq!(mid.indexed, 2);
    assert_eq!(mid.stale, 3);
    assert!(!mid.integrity);

    // Revoking indexing authority blocks RecoverFts fail-closed.
    f.run(Request::RevokeIndexing).await.unwrap();
    let revoked_err =
        f.s.indexing(&principal, IndexingCommand::RecoverFts { max_documents: 2 })
            .await
            .unwrap_err();
    assert!(matches!(
        revoked_err,
        IndexingError::Revoked | IndexingError::StaleGeneration
    ));

    // Re-enabling and refreshing principal resumes recovery cleanly.
    f.run(Request::ReenableIndexing).await.unwrap();
    let principal = f.s.refresh_indexing_principal(&principal).await.unwrap();

    let step2 = match f
        .s
        .indexing(&principal, IndexingCommand::RecoverFts { max_documents: 2 })
        .await
        .unwrap()
    {
        IndexingResponse::FtsRecovered(r) => r,
        other => panic!("unexpected: {other:?}"),
    };
    assert_eq!(step2.recovered, 2);
    assert_eq!(step2.remaining, 1);

    let step3 = match f
        .s
        .indexing(&principal, IndexingCommand::RecoverFts { max_documents: 2 })
        .await
        .unwrap()
    {
        IndexingResponse::FtsRecovered(r) => r,
        other => panic!("unexpected: {other:?}"),
    };
    assert_eq!(step3.recovered, 1);
    assert_eq!(step3.remaining, 0);
    assert!(step3.integrity);

    // Idempotent no-op when already healthy.
    let noop = match f
        .s
        .indexing(&principal, IndexingCommand::RecoverFts { max_documents: 2 })
        .await
        .unwrap()
    {
        IndexingResponse::FtsRecovered(r) => r,
        other => panic!("unexpected: {other:?}"),
    };
    assert_eq!((noop.recovered, noop.removed, noop.remaining), (0, 0, 0));
    assert!(noop.integrity);

    let after = f.maintain(IndexMaintenance::Validate).await.unwrap();
    assert_eq!((after.documents, after.indexed, after.stale), (5, 5, 0));
    assert!(after.integrity);
    assert_eq!(f.search(query("recovtoken")).await.unwrap().len(), 5);

    // Canonical Markdown files remained byte-for-byte unchanged.
    for (p, expected_bytes) in paths_and_bytes {
        assert_eq!(std::fs::read(&p).unwrap(), expected_bytes);
    }
}

#[tokio::test]
async fn ma_index_r1_restart_and_concurrent_recovery() {
    use crate::{IndexingCommand, IndexingResponse};

    let f = Fixture::new("r1-restart-concurrent");
    for i in 0..4 {
        f.create(
            None,
            draft(&format!("Restart {i}"), &format!("restarttoken doc{i}")),
        )
        .await;
    }
    f.maintain(IndexMaintenance::Rebuild).await.unwrap();

    // Damage the overlay: stale metadata on one row, missing FTS on another.
    let db = f.database();
    db.execute(
        "UPDATE search_documents SET integrity='damaged' WHERE rowid=(SELECT MIN(rowid) FROM search_documents)",
        [],
    )
    .unwrap();
    db.execute(
        "DELETE FROM search_fts WHERE rowid=(SELECT MAX(rowid) FROM search_fts)",
        [],
    )
    .unwrap();
    drop(db);

    // Simulate process restart by shutting down service and creating a fresh one on the same deployment.
    assert!(f.s.shutdown().await);
    let restarted = PersonalRepositoryService::new(f.fixture.deployment().clone(), f.a.clone())
        .expect("restarted service");
    let principal = restarted.indexing_principal(&f.k).await.unwrap();

    // Run concurrent validation and bounded recovery on the restarted service.
    let r1 = restarted.indexing(&principal, IndexingCommand::RecoverFts { max_documents: 2 });
    let r2 = restarted.indexing(&principal, IndexingCommand::RecoverFts { max_documents: 4 });
    let v1 = restarted.memory(&f.k, Request::MaintainIndex(IndexMaintenance::Validate));
    let (res1, res2, val1) = tokio::join!(r1, r2, v1);
    res1.unwrap();
    let final_rec = match res2.unwrap() {
        IndexingResponse::FtsRecovered(r) => r,
        other => panic!("unexpected: {other:?}"),
    };
    val1.unwrap();
    if final_rec.remaining > 0 {
        let done = match restarted
            .indexing(
                &principal,
                IndexingCommand::RecoverFts { max_documents: 16 },
            )
            .await
            .unwrap()
        {
            IndexingResponse::FtsRecovered(r) => r,
            other => panic!("unexpected: {other:?}"),
        };
        assert_eq!(done.remaining, 0);
        assert!(done.integrity);
    }

    let final_val = match restarted
        .memory(&f.k, Request::MaintainIndex(IndexMaintenance::Validate))
        .await
        .unwrap()
    {
        Response::Index(r) => r,
        _ => panic!("expected Index"),
    };
    assert!(final_val.installed);
    assert!(final_val.integrity);
    assert_eq!(final_val.documents, 4);
    assert_eq!(final_val.indexed, 4);
    assert_eq!(final_val.stale, 0);

    let hits = match restarted
        .memory(&f.k, Request::Search(query("restarttoken")))
        .await
        .unwrap()
    {
        Response::Found(hits) => hits,
        _ => panic!("expected Found"),
    };
    assert_eq!(hits.len(), 4);
    assert!(restarted.shutdown().await);
}
