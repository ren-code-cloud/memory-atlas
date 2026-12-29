//! Agent dispatch and proposal overlay tests (MA-MVP-C).
//!
//! Every test uses a real temporary deployment (BindingFixture) with a
//! synthetic session and repository. Agent principals are produced only
//! through the trusted `ma_identity` verifier, exactly as production.

use std::sync::Arc;

use ma_accounts::AccountsStore;
use ma_identity::approval_store::{Choice, Command, Outcome};
use ma_identity::{AgentPrincipal, PasswordAuthority, SessionSecret};

use super::personal::{
    Change, Draft, Error as PersonalError, IndexMaintenance, Request as PersonalRequest,
    Response as PersonalResponse,
};
use super::tests::{opened_layout, BindingFixture};
use super::PersonalRepositoryService;

/// Mints two distinct agent principals through the sanctioned production
/// path only: close the fixture authority, issue real integration tokens
/// in the live accounts store, reopen the authority, and verify each
/// token with `PasswordAuthority::verify_integration_token`. The fixture
/// authority is replaced by the reopened one, ready for service use.
async fn mint_agents(
    fixture: &mut BindingFixture,
) -> (Arc<PasswordAuthority>, AgentPrincipal, AgentPrincipal) {
    let owner_user_id = fixture.user_id().to_owned();
    drop(fixture.take_authority());
    let tokens: Vec<String> = {
        let mut store = AccountsStore::open(fixture.deployment_root()).expect("accounts store");
        let scopes = vec!["read".to_owned(), "propose".to_owned()];
        let mut tokens = Vec::new();
        for _ in 0..2 {
            let (_integration_id, token) = store
                .issue_integration(&owner_user_id, "agent-tests", &scopes)
                .expect("issue integration");
            tokens.push(token);
        }
        tokens
    };
    let authority =
        Arc::new(PasswordAuthority::open(fixture.deployment()).expect("reopen authority"));
    let mut agents = Vec::new();
    for token in &tokens {
        let (agent, scopes) = authority
            .verify_integration_token(token)
            .await
            .expect("verified agent fixture");
        assert_eq!(scopes, vec!["read".to_owned(), "propose".to_owned()]);
        agents.push(agent);
    }
    let mut agents = agents.into_iter();
    let first = agents.next().expect("first agent");
    let second = agents.next().expect("second agent");
    assert_ne!(first.integration_id(), second.integration_id());
    (authority, first, second)
}

fn draft(title: &str, content: &str) -> Draft {
    Draft {
        title: title.to_owned(),
        summary: "summary".to_owned(),
        content: content.to_owned(),
        knowledge_type: "lesson".to_owned(),
        importance: "medium".to_owned(),
        confidence: 0.5,
        ..Draft::default()
    }
}

struct Fixture {
    service: PersonalRepositoryService,
    session: SessionSecret,
    agent: AgentPrincipal,
    other_agent: AgentPrincipal,
    _fixture: BindingFixture,
}

impl Fixture {
    async fn new(tag: &str) -> Self {
        let mut fixture = BindingFixture::create(tag);
        let (root, _) = opened_layout(&fixture, &fixture.binding());
        let _ = root;
        let session = SessionSecret::from_presented(fixture.session_secret()).expect("session");
        let (authority, agent, other_agent) = mint_agents(&mut fixture).await;
        let service = PersonalRepositoryService::new(fixture.deployment().clone(), authority)
            .expect("service");
        Self {
            service,
            session,
            agent,
            other_agent,
            _fixture: fixture,
        }
    }

    async fn publish(&self, title: &str, content: &str) -> String {
        let prepared = self
            .service
            .memory(
                &self.session,
                PersonalRequest::Prepare(Change::Create {
                    project: None,
                    draft: draft(title, content),
                }),
            )
            .await
            .expect("prepare");
        let PersonalResponse::Prepared(review) = prepared else {
            panic!("expected prepared review");
        };
        let mut candidate = review.candidate();
        candidate.action = Choice::Approve;
        let Outcome::Presented(prompt) = self
            .service
            .approval(&self.session, Command::Present(candidate))
            .await
            .expect("present")
        else {
            panic!("expected presented prompt");
        };
        let Outcome::Committed(receipt) = self
            .service
            .approval(
                &self.session,
                Command::Decide {
                    prompt,
                    request: crate::new_uuid7(),
                },
            )
            .await
            .expect("decide")
        else {
            panic!("expected committed receipt");
        };
        let saved = self
            .service
            .memory(
                &self.session,
                PersonalRequest::Publish {
                    review,
                    operation: receipt.operation,
                },
            )
            .await
            .expect("publish");
        let PersonalResponse::Saved { memory, .. } = saved else {
            panic!("expected saved response");
        };
        memory
    }
}

#[tokio::test]
async fn agent_search_read_and_list_match_human_results() {
    let fixture = Fixture::new("agent-read").await;
    let memory = fixture
        .publish("Routing notes", "the needleterm routing decision body")
        .await;

    let read = fixture
        .service
        .memory_for_agent(
            &fixture.agent,
            PersonalRequest::Read {
                memory: memory.clone(),
            },
        )
        .await
        .expect("agent read");
    let PersonalResponse::Document(document) = read else {
        panic!("expected document");
    };
    assert_eq!(document.metadata.base.memory_id, memory);
    assert!(document.content.contains("needleterm"));

    let listed = fixture
        .service
        .memory_for_agent(
            &fixture.agent,
            PersonalRequest::List {
                project: None,
                scope: None,
                after: None,
                limit: None,
            },
        )
        .await
        .expect("agent list");
    let PersonalResponse::Listed { documents, .. } = listed else {
        panic!("expected listed");
    };
    assert_eq!(documents.len(), 1);

    let missing = fixture
        .service
        .memory_for_agent(
            &fixture.agent,
            PersonalRequest::Read {
                memory: "missing-memory".to_owned(),
            },
        )
        .await;
    assert!(matches!(missing, Err(PersonalError::Missing)));
}

#[tokio::test]
async fn agent_approval_variants_are_rejected_before_dispatch() {
    let fixture = Fixture::new("agent-deny").await;
    for request in [
        PersonalRequest::Prepare(Change::Create {
            project: None,
            draft: draft("T", "body"),
        }),
        PersonalRequest::RevokeIndexing,
        PersonalRequest::ReenableIndexing,
        PersonalRequest::MaintainIndex(IndexMaintenance::Rebuild),
        PersonalRequest::MaintainIndex(IndexMaintenance::Invalidate),
    ] {
        assert!(matches!(
            fixture
                .service
                .memory_for_agent(&fixture.agent, request)
                .await,
            Err(PersonalError::Denied)
        ));
    }
}

#[tokio::test]
async fn agent_proposal_lifecycle_prepare_list_adopt_discard() {
    let fixture = Fixture::new("agent-proposal").await;
    let token = fixture
        .service
        .prepare_agent_proposal(
            &fixture.agent,
            Some("proj-1".to_owned()),
            draft("Agent draft", "agent body text"),
        )
        .await
        .expect("prepare agent proposal");

    let agent_list = fixture
        .service
        .list_agent_proposals_for_agent(&fixture.agent)
        .await
        .expect("agent list");
    assert_eq!(agent_list.len(), 1);
    assert_eq!(agent_list[0].token, token);
    assert_eq!(agent_list[0].draft.title, "Agent draft");

    let owner_list = fixture
        .service
        .list_agent_proposals(&fixture.session)
        .await
        .expect("owner list");
    assert_eq!(owner_list.len(), 1);

    // A different integration of the same owner cannot discard it.
    let other_agent = &fixture.other_agent;
    assert_eq!(
        fixture
            .service
            .discard_agent_proposal_for_agent(other_agent, &token)
            .await,
        Err(PersonalError::Denied)
    );
    assert!(fixture
        .service
        .list_agent_proposals_for_agent(other_agent)
        .await
        .expect("other agent list")
        .is_empty());

    let adopted = fixture
        .service
        .adopt_agent_proposal(&fixture.session, &token)
        .await
        .expect("owner adopt");
    assert_eq!(adopted.token, token);
    assert_eq!(adopted.project.as_deref(), Some("proj-1"));
    assert_eq!(adopted.draft.content, "agent body text");
    assert_eq!(adopted.status, "adopted");

    // Re-adopt conflicts; adopted drafts leave the pending list.
    assert_eq!(
        fixture
            .service
            .adopt_agent_proposal(&fixture.session, &token)
            .await
            .map(|_| ()),
        Err(PersonalError::Conflict)
    );
    assert!(fixture
        .service
        .list_agent_proposals(&fixture.session)
        .await
        .expect("owner list after adopt")
        .is_empty());

    // Discard lifecycle for a fresh draft, by its own agent.
    let token2 = fixture
        .service
        .prepare_agent_proposal(&fixture.agent, None, draft("Second", "second body"))
        .await
        .expect("prepare second");
    fixture
        .service
        .discard_agent_proposal_for_agent(&fixture.agent, &token2)
        .await
        .expect("agent discard");
    assert!(fixture
        .service
        .list_agent_proposals_for_agent(&fixture.agent)
        .await
        .expect("agent list after discard")
        .is_empty());
}

#[tokio::test]
async fn cross_owner_agent_proposal_is_not_visible() {
    let owner_a = Fixture::new("agent-xowner-a").await;
    let owner_b = Fixture::new("agent-xowner-b").await;
    let token = owner_b
        .service
        .prepare_agent_proposal(&owner_b.agent, None, draft("B draft", "b body"))
        .await
        .expect("prepare on B");
    // A's owner session cannot adopt a token that lives in B's repository.
    assert_eq!(
        owner_a
            .service
            .adopt_agent_proposal(&owner_a.session, &token)
            .await
            .map(|_| ()),
        Err(PersonalError::Missing)
    );
    // A's agent cannot discard it either (different repository entirely).
    assert!(owner_a
        .service
        .discard_agent_proposal_for_agent(&owner_a.agent, &token)
        .await
        .is_err());
}
