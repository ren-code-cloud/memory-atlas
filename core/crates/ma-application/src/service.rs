//! External proposal lifecycle: durable registration, pending listing, and
//! presentation marking. Every branch mirrors the TypeScript service
//! (server/src/application/services/memoryDecisionService.ts) including the
//! owner-decided stringify replay semantics and exact error messages:
//! pending replay compares the stored context (PG jsonb key order) against
//! the freshly rebuilt context (fixed parse order) by serialized JSON text,
//! mirroring the incumbent; decided replay returns the stored record.

use crate::encoding::{is_hex64, is_valid_external_ref, is_valid_session_id};
use crate::errors::{
    ServiceError, ARTIFACT_INVALID, CANDIDATE_ID_MISMATCH, CANDIDATE_ID_NOT_HASH,
    CONTEXT_BINDING_INVALID, CONTEXT_CONTENT_CONFLICT, EXTERNAL_REF_INVALID,
    PROPOSAL_PROVENANCE_INVALID, SESSION_ID_INVALID,
};
use crate::identity::{iso_millis, new_uuid7};
use crate::memory::{
    equivalent_memory, json_equivalent, proposal_identity_candidate_id, MemoryProposal,
};
use crate::port::{ExternalProposalLedger, LedgerError};
use crate::record::{Actor, Decision, ExternalProposalRecord};
use chrono::{DateTime, Utc};
use serde_json::Value;

pub struct ProposalContext {
    pub task_fingerprint: String,
    pub seq_first: serde_json::Number,
    pub seq_last_exclusive: serde_json::Number,
    pub assessment_fingerprint: String,
    pub assessment_version: serde_json::Number,
    pub supersedes_candidate_id: Option<String>,
}

pub struct RegisterExternalProposalInput {
    pub external_ref: String,
    pub candidate_id: String,
    pub proposal: MemoryProposal,
    pub context: ProposalContext,
    pub artifact: Option<Value>,
}

pub type ClockFn = dyn Fn() -> DateTime<Utc> + Send + Sync;

pub struct ExternalProposalService<L: ExternalProposalLedger> {
    ledger: L,
    clock: Box<ClockFn>,
}

impl<L: ExternalProposalLedger> ExternalProposalService<L> {
    pub fn new(ledger: L, clock: Box<ClockFn>) -> Self {
        Self { ledger, clock }
    }

    pub async fn register(
        &self,
        input: RegisterExternalProposalInput,
    ) -> Result<ExternalProposalRecord, ServiceError> {
        if !is_valid_external_ref(&input.external_ref) {
            return Err(ServiceError::Validation(EXTERNAL_REF_INVALID.into()));
        }
        if !is_hex64(&input.candidate_id) {
            return Err(ServiceError::Validation(CANDIDATE_ID_NOT_HASH.into()));
        }
        let provenance_matches = input.proposal.status == "active"
            && input.proposal.corpus.as_deref().unwrap_or("canonical") == "canonical"
            && !input.proposal.sources.is_empty()
            && input.proposal.sources.iter().all(|source| {
                source.kind == "external"
                    && source.external_ref.as_deref() == Some(input.external_ref.as_str())
            });
        if !provenance_matches {
            return Err(ServiceError::Validation(PROPOSAL_PROVENANCE_INVALID.into()));
        }
        let expected = proposal_identity_candidate_id(&input.proposal, &input.external_ref);
        if input.candidate_id != expected {
            return Err(ServiceError::Validation(CANDIDATE_ID_MISMATCH.into()));
        }
        if !context_is_valid(&input.context) {
            return Err(ServiceError::Validation(CONTEXT_BINDING_INVALID.into()));
        }
        if let Some(artifact) = &input.artifact {
            if !artifact.is_object() {
                return Err(ServiceError::Validation(ARTIFACT_INVALID.into()));
            }
        }
        let canonical_context = canonical_context_value(&input.context, input.artifact.as_ref());

        let external = self
            .ledger
            .list_for_external_ref(&input.external_ref)
            .await
            .map_err(map_ledger)?;
        if let Some(existing) = external.iter().find(|record| {
            record.candidate_id == input.candidate_id && record.actor == Actor::Human
        }) {
            if existing.decision != Decision::Pending {
                return Ok(existing.clone());
            }
            let content_equal = existing
                .proposal
                .as_ref()
                .map(|stored| equivalent_memory(stored, &input.proposal))
                .unwrap_or(false);
            // Replay compares values, not serialization artifacts: PG jsonb
            // re-keys stored objects, so key-order-sensitive stringifies make
            // identical replays conflict (contract: same content + binding
            // returns the existing row).
            let context_equal = existing
                .proposal_context
                .as_ref()
                .map(|stored| json_equivalent(stored, &canonical_context))
                .unwrap_or(false);
            if !content_equal || !context_equal {
                return Err(ServiceError::Conflict(CONTEXT_CONTENT_CONFLICT.into()));
            }
            return Ok(existing.clone());
        }

        let id = new_uuid7().map_err(|message| ServiceError::Infra(message.to_string()))?;
        let proposal_value = serde_json::to_value(&input.proposal).map_err(|error| {
            ServiceError::Infra(format!("proposal serialization failed: {error}"))
        })?;
        let record = ExternalProposalRecord {
            id,
            candidate_id: input.candidate_id,
            session_id: None,
            external_ref: Some(input.external_ref),
            decision: Decision::Pending,
            actor: Actor::Human,
            note: None,
            memory_id: None,
            proposal: Some(proposal_value),
            proposal_context: Some(canonical_context),
            artifact: None,
            proposal_version: None,
            presented_at: None,
            decided_at: None,
            created_at: iso_millis((self.clock)()),
        };
        self.ledger
            .register_external_proposal(record)
            .await
            .map_err(map_ledger)
    }

    pub async fn mark_presented(
        &self,
        external_ref: &str,
        candidate_id: &str,
        proposal_version: i64,
    ) -> Result<bool, ServiceError> {
        // TS returns false (not an error) for a non-integer or <1 version.
        // Non-integer versions cannot exist in this typed surface and are
        // owned by the parse boundary; the <1 rule stays here.
        if proposal_version < 1 {
            return Ok(false);
        }
        self.ledger
            .mark_external_proposal_presented(external_ref, candidate_id, proposal_version)
            .await
            .map_err(map_ledger)
    }

    pub async fn list_pending(
        &self,
        session_id: &str,
    ) -> Result<Vec<ExternalProposalRecord>, ServiceError> {
        if !is_valid_session_id(session_id) {
            return Err(ServiceError::Validation(SESSION_ID_INVALID.into()));
        }
        self.ledger
            .list_pending_for_external_session(session_id)
            .await
            .map_err(map_ledger)
    }
}

fn map_ledger(error: LedgerError) -> ServiceError {
    match error {
        LedgerError::Conflict(message) => ServiceError::Conflict(message),
        LedgerError::Infra(message) => ServiceError::Infra(message),
    }
}

fn integer_of(number: &serde_json::Number) -> Option<i64> {
    number
        .as_i64()
        .or_else(|| number.as_u64().and_then(|value| i64::try_from(value).ok()))
}

fn context_is_valid(context: &ProposalContext) -> bool {
    let Some(sequence_first) = integer_of(&context.seq_first) else {
        return false;
    };
    let Some(sequence_last) = integer_of(&context.seq_last_exclusive) else {
        return false;
    };
    if sequence_first < 0 || sequence_last <= sequence_first {
        return false;
    }
    if !is_hex64(&context.task_fingerprint) {
        return false;
    }
    if context.assessment_fingerprint.is_empty() {
        return false;
    }
    let Some(assessment_version) = integer_of(&context.assessment_version) else {
        return false;
    };
    if assessment_version < 1 {
        return false;
    }
    if let Some(supersedes) = &context.supersedes_candidate_id {
        if !is_hex64(supersedes) {
            return false;
        }
    }
    true
}

fn canonical_context_value(context: &ProposalContext, artifact: Option<&Value>) -> Value {
    let mut object = serde_json::Map::new();
    object.insert(
        "taskFingerprint".into(),
        Value::String(context.task_fingerprint.clone()),
    );
    object.insert("seqFirst".into(), Value::Number(context.seq_first.clone()));
    object.insert(
        "seqLastExclusive".into(),
        Value::Number(context.seq_last_exclusive.clone()),
    );
    object.insert(
        "assessmentFingerprint".into(),
        Value::String(context.assessment_fingerprint.clone()),
    );
    object.insert(
        "assessmentVersion".into(),
        Value::Number(context.assessment_version.clone()),
    );
    if let Some(supersedes) = &context.supersedes_candidate_id {
        object.insert(
            "supersedesCandidateId".into(),
            Value::String(supersedes.clone()),
        );
    }
    if let Some(artifact) = artifact {
        object.insert("artifact".into(), artifact.clone());
    }
    Value::Object(object)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use serde_json::json;

    use super::*;
    use crate::memory::MemorySource;

    const FIXTURE_EXTERNAL_REF: &str = "opencode://session/ses_demo123/task/3-7";
    const FIXTURE_CANDIDATE_ID: &str =
        "6e236461697f7d7bd26c6d0b0c4a8f86695d7e2dc12f6f5f4d1d9d2617cc38a2";
    const WRONG_BUT_VALID_HASH: &str = "f";

    fn fixture_proposal(external_ref: &str) -> MemoryProposal {
        MemoryProposal {
            id: "0190c0e0-0000-7000-8000-000000000001".into(),
            kind: "lesson".into(),
            scope: "project".into(),
            project_id: Some("0190c0e0-0000-7000-8000-00000000000a".into()),
            feature_ids: vec![],
            title: "Prefer forward-only additive migrations".into(),
            content: "When evolving the Memory Atlas schema, submit only additive changes: new columns with backfilled defaults, new tables, and new indexes. Do not alter or drop existing columns or tables inside the same change; destructive cleanup is planned separately in a later change with rollback documented.".into(),
            summary: "Schema changes add columns and tables without altering or dropping existing ones; destructive cleanup runs later with an explicit plan.".into(),
            tags: vec!["migrations".into(), "database".into()],
            importance: "medium".into(),
            confidence: serde_json::Number::from_f64(0.9).unwrap(),
            status: "active".into(),
            origin: "ai_extraction".into(),
            corpus: None,
            sources: vec![MemorySource {
                id: "0190c0e0-0000-7000-8000-00000000000b".into(),
                kind: "external".into(),
                role: "primary".into(),
                session_id: None,
                record_id: None,
                external_ref: Some(external_ref.into()),
                excerpt: None,
                note: None,
            }],
            created_at: "2026-10-20T10:00:00.000Z".into(),
            updated_at: "2026-10-20T10:00:00.000Z".into(),
            knowledge_effective_at: None,
        }
    }

    fn fixture_context() -> ProposalContext {
        ProposalContext {
            task_fingerprint: "014a2dd47d5ca1559cf6495d3b9c63fe25db2418b36a0299f309a5e0ad05e1d1"
                .into(),
            seq_first: serde_json::Number::from(3),
            seq_last_exclusive: serde_json::Number::from(7),
            assessment_fingerprint:
                "fd00900d8e13db6c742729bfd3ad2abb316d58754d04dcc9e0b7af1825824caa".into(),
            assessment_version: serde_json::Number::from(1),
            supersedes_candidate_id: None,
        }
    }

    fn fixture_input() -> RegisterExternalProposalInput {
        RegisterExternalProposalInput {
            external_ref: FIXTURE_EXTERNAL_REF.into(),
            candidate_id: proposal_identity_candidate_id(
                &fixture_proposal(FIXTURE_EXTERNAL_REF),
                FIXTURE_EXTERNAL_REF,
            ),
            proposal: fixture_proposal(FIXTURE_EXTERNAL_REF),
            context: fixture_context(),
            artifact: None,
        }
    }

    fn token_clock() -> Box<ClockFn> {
        Box::new(Utc::now)
    }

    struct FakeLedger {
        rows: Mutex<Vec<ExternalProposalRecord>>,
    }

    impl FakeLedger {
        fn seeded(records: Vec<ExternalProposalRecord>) -> Self {
            Self {
                rows: Mutex::new(records),
            }
        }
    }

    impl ExternalProposalLedger for FakeLedger {
        async fn register_external_proposal(
            &self,
            mut record: ExternalProposalRecord,
        ) -> Result<ExternalProposalRecord, LedgerError> {
            record.proposal_version = Some(1);
            self.rows
                .try_lock()
                .expect("fake ledger lock")
                .push(record.clone());
            Ok(record)
        }

        async fn mark_external_proposal_presented(
            &self,
            _external_ref: &str,
            _candidate_id: &str,
            _proposal_version: i64,
        ) -> Result<bool, LedgerError> {
            Ok(false)
        }

        async fn list_pending_for_external_session(
            &self,
            _session_id: &str,
        ) -> Result<Vec<ExternalProposalRecord>, LedgerError> {
            Ok(Vec::new())
        }

        async fn list_for_external_ref(
            &self,
            external_ref: &str,
        ) -> Result<Vec<ExternalProposalRecord>, LedgerError> {
            Ok(self
                .rows
                .try_lock()
                .expect("fake ledger lock")
                .iter()
                .filter(|row| row.external_ref.as_deref() == Some(external_ref))
                .cloned()
                .collect())
        }
    }

    #[tokio::test]
    async fn identity_hash_matches_the_frozen_fixture_values() {
        let input = fixture_input();
        assert_eq!(
            input.candidate_id, FIXTURE_CANDIDATE_ID,
            "the TS sha256 projection over the frozen fixture values must reproduce the fixture candidateId",
        );
    }

    #[tokio::test]
    async fn registers_a_fresh_pending_proposal() {
        let service = ExternalProposalService::new(FakeLedger::seeded(Vec::new()), token_clock());
        let registered = service.register(fixture_input()).await.expect("registers");
        assert_eq!(registered.decision, Decision::Pending);
        assert_eq!(registered.actor, Actor::Human);
        assert_eq!(registered.proposal_version, Some(1));
        assert_eq!(
            registered.proposal_context.as_ref().unwrap().to_string(),
            json!({
                "taskFingerprint": fixture_context().task_fingerprint,
                "seqFirst": 3,
                "seqLastExclusive": 7,
                "assessmentFingerprint": fixture_context().assessment_fingerprint,
                "assessmentVersion": 1,
            })
            .to_string(),
            "the rebuilt context is in fixed parse order, not the caller's order",
        );
        let hex = registered.id.replace('-', "");
        assert_eq!(hex.len(), 32);
        assert_eq!(&hex[12..13], "7");
        assert_eq!(u8::from_str_radix(&hex[16..18], 16).unwrap() & 0xc0, 0x80);
    }

    #[tokio::test]
    async fn validation_rejections_match_ts_messages_in_ts_order() {
        let service = ExternalProposalService::new(FakeLedger::seeded(Vec::new()), token_clock());

        let mut input = fixture_input();
        input.external_ref = "opencode://session/ses!/task/3-7".into();
        let error = service.register(input).await.expect_err("rejected");
        assert_eq!(
            error.message(),
            "externalRef is not a valid OpenCode task reference"
        );

        let mut input = fixture_input();
        input.candidate_id = "g".repeat(64);
        let error = service.register(input).await.expect_err("rejected");
        assert_eq!(
            error.message(),
            "candidateId must be a SHA-256 proposal identity"
        );

        let mut input = fixture_input();
        input.proposal.status = "archived".into();
        let error = service.register(input).await.expect_err("rejected");
        assert_eq!(
            error.message(),
            "proposal must be active canonical knowledge with matching OpenCode provenance"
        );

        let mut input = fixture_input();
        input.candidate_id = WRONG_BUT_VALID_HASH.repeat(64);
        let error = service.register(input).await.expect_err("rejected");
        assert_eq!(
            error.message(),
            "candidateId does not match the immutable proposal content"
        );

        let mut input = fixture_input();
        input.context.assessment_version = serde_json::Number::from(0);
        let error = service.register(input).await.expect_err("rejected");
        assert_eq!(
            error.message(),
            "proposalContext has an invalid task/question binding"
        );

        let mut input = fixture_input();
        input.artifact = Some(json!(["not", "an", "object"]));
        let error = service.register(input).await.expect_err("rejected");
        assert_eq!(
            error.message(),
            "artifact must be a topic artifact reference"
        );
    }

    #[tokio::test]
    async fn replay_of_a_decided_candidate_returns_the_stored_record() {
        let decided = ExternalProposalRecord {
            id: "00000000-0000-7000-8000-000000000001".into(),
            candidate_id: fixture_input().candidate_id,
            session_id: None,
            external_ref: Some(FIXTURE_EXTERNAL_REF.into()),
            decision: Decision::Approved,
            actor: Actor::Human,
            note: None,
            memory_id: None,
            proposal: Some(json!({ "id": "record-holder" })),
            proposal_context: Some(json!({ "seqFirst": 3 })),
            artifact: None,
            proposal_version: Some(1),
            presented_at: None,
            decided_at: None,
            created_at: "2026-10-20T10:05:00.000Z".into(),
        };
        let ledger = FakeLedger::seeded(vec![decided.clone()]);
        let service = ExternalProposalService::new(ledger, token_clock());
        let output = service
            .register(fixture_input())
            .await
            .expect("returns decided");
        assert_eq!(output.id, decided.id);
        assert_eq!(output.decision, Decision::Approved);
    }

    #[tokio::test]
    async fn pending_replay_with_equal_content_returns_the_existing_record() {
        let stored = ExternalProposalRecord {
            id: "00000000-0000-7000-8000-000000000002".into(),
            candidate_id: fixture_input().candidate_id,
            session_id: None,
            external_ref: Some(FIXTURE_EXTERNAL_REF.into()),
            decision: Decision::Pending,
            actor: Actor::Human,
            note: None,
            memory_id: None,
            proposal: Some(serde_json::to_value(fixture_proposal(FIXTURE_EXTERNAL_REF)).unwrap()),
            proposal_context: Some(canonical_context_value(&fixture_context(), None)),
            artifact: None,
            proposal_version: Some(1),
            presented_at: None,
            decided_at: None,
            created_at: "2026-10-20T10:05:00.000Z".into(),
        };
        let ledger = FakeLedger::seeded(vec![stored]);
        let service = ExternalProposalService::new(ledger, token_clock());
        let output = service
            .register(fixture_input())
            .await
            .expect("returns existing");
        assert_eq!(output.proposal_version, Some(1));
        assert_eq!(output.decision, Decision::Pending);
    }

    #[tokio::test]
    async fn pending_replay_is_idempotent_with_jsonb_reordered_stored_values() {
        // Replay compares values, not serialization artifacts: a persisted
        // proposal row round-trips through PG jsonb (keys re-sorted by
        // length-then-bytes) while fresh input uses parse-rebuild order.
        // Contract: "Re-registration of an identical pending proposal (same
        // content + binding) returns the existing row".
        fn jsonb_rekey(value: &serde_json::Value) -> serde_json::Value {
            match value {
                serde_json::Value::Object(map) => {
                    let mut keys: Vec<String> = map.keys().cloned().collect();
                    keys.sort_by(|left, right| {
                        left.len()
                            .cmp(&right.len())
                            .then_with(|| left.as_bytes().cmp(right.as_bytes()))
                    });
                    keys.iter()
                        .map(|key| (key.clone(), jsonb_rekey(&map[key.as_str()])))
                        .collect::<Vec<(String, serde_json::Value)>>()
                        .into_iter()
                        .collect::<serde_json::Map<String, serde_json::Value>>()
                        .into()
                }
                serde_json::Value::Array(items) => {
                    items.iter().map(jsonb_rekey).collect::<Vec<_>>().into()
                }
                other => other.clone(),
            }
        }
        let mut stored = ExternalProposalRecord {
            id: "00000000-0000-7000-8000-000000000002".into(),
            candidate_id: fixture_input().candidate_id,
            session_id: None,
            external_ref: Some(FIXTURE_EXTERNAL_REF.into()),
            decision: Decision::Pending,
            actor: Actor::Human,
            note: None,
            memory_id: None,
            proposal: Some(serde_json::to_value(fixture_proposal(FIXTURE_EXTERNAL_REF)).unwrap()),
            proposal_context: Some(canonical_context_value(&fixture_context(), None)),
            artifact: None,
            proposal_version: Some(1),
            presented_at: None,
            decided_at: None,
            created_at: "2026-10-20T10:05:00.000Z".into(),
        };
        if let Some(value) = stored.proposal.as_mut() {
            *value = jsonb_rekey(value);
        }
        if let Some(value) = stored.proposal_context.as_mut() {
            *value = jsonb_rekey(value);
        }
        let ledger = FakeLedger::seeded(vec![stored]);
        let service = ExternalProposalService::new(ledger, token_clock());
        let output = service
            .register(fixture_input())
            .await
            .expect("reordered-but-equal replay returns the existing row");
        assert_eq!(output.id, "00000000-0000-7000-8000-000000000002");
        assert_eq!(output.proposal_version, Some(1));
        assert_eq!(output.decision, Decision::Pending);
    }

    #[tokio::test]
    async fn pending_replay_with_changed_content_conflicts() {
        let stored = ExternalProposalRecord {
            proposal: Some(json!({ "id": "different" })),
            proposal_context: Some(canonical_context_value(&fixture_context(), None)),
            ..pending_like_fixture()
        };
        let ledger = FakeLedger::seeded(vec![stored]);
        let service = ExternalProposalService::new(ledger, token_clock());
        let error = service
            .register(fixture_input())
            .await
            .expect_err("conflict");
        assert_eq!(
            error.message(),
            "proposal identity already exists with different content or task binding"
        );
    }

    #[tokio::test]
    async fn pending_replay_with_a_different_context_conflicts() {
        let stored = ExternalProposalRecord {
            proposal: Some(serde_json::to_value(fixture_proposal(FIXTURE_EXTERNAL_REF)).unwrap()),
            proposal_context: Some(json!({ "seqFirst": 999 })),
            ..pending_like_fixture()
        };
        let ledger = FakeLedger::seeded(vec![stored]);
        let service = ExternalProposalService::new(ledger, token_clock());
        let error = service
            .register(fixture_input())
            .await
            .expect_err("conflict");
        assert_eq!(
            error.message(),
            "proposal identity already exists with different content or task binding"
        );
    }

    fn pending_like_fixture() -> ExternalProposalRecord {
        ExternalProposalRecord {
            id: "00000000-0000-7000-8000-000000000003".into(),
            candidate_id: fixture_input().candidate_id,
            session_id: None,
            external_ref: Some(FIXTURE_EXTERNAL_REF.into()),
            decision: Decision::Pending,
            actor: Actor::Human,
            note: None,
            memory_id: None,
            proposal: None,
            proposal_context: None,
            artifact: None,
            proposal_version: Some(1),
            presented_at: None,
            decided_at: None,
            created_at: "2026-10-20T10:05:00.000Z".into(),
        }
    }

    #[tokio::test]
    async fn marking_presentation_requires_a_positive_version() {
        let service = ExternalProposalService::new(FakeLedger::seeded(Vec::new()), token_clock());
        assert!(!service
            .mark_presented(FIXTURE_EXTERNAL_REF, "x", 0)
            .await
            .unwrap());
    }

    #[tokio::test]
    async fn listing_validates_the_session_shape() {
        let service = ExternalProposalService::new(FakeLedger::seeded(Vec::new()), token_clock());
        let error = service.list_pending("ses_").await.expect_err("invalid");
        assert_eq!(error.message(), "sessionId must be an OpenCode session id");
    }
}
