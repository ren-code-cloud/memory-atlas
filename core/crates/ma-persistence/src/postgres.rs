//! PostgreSQL implementation of the ledger port. Every statement mirrors
//! memoryDecisionRepository.ts; the transaction shape (BEGIN, row-locks,
//! supersede update, version max+1, INSERT, COMMIT) is identical, so offline
//! behavior verified against the reference ledger transfers structurally â€”
//! actual execution requires an owner-authorized disposable target.

use chrono::{DateTime, Utc};
use ma_application::identity::iso_millis;
use ma_application::port::{ExternalProposalLedger, LedgerError};
use ma_application::record::{Actor, Decision, ExternalProposalRecord};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::PgPool;
use sqlx::Row;

pub struct PostgresLedger {
    pool: PgPool,
}

impl PostgresLedger {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn mismatch() -> LedgerError {
    LedgerError::Conflict(
        "proposal identity already exists with different content or context".into(),
    )
}

fn another_pending() -> LedgerError {
    LedgerError::Conflict("another proposal is pending for this OpenCode task".into())
}

fn invalid_record() -> LedgerError {
    LedgerError::Conflict("invalid pending proposal record".into())
}

fn infrastructure(error: impl std::fmt::Display) -> LedgerError {
    LedgerError::Infra(format!("postgres ledger failure: {error}"))
}

fn row_to_record(row: &PgRow) -> Result<ExternalProposalRecord, LedgerError> {
    let decision: String = row.try_get("decision").map_err(infrastructure)?;
    let decision = match decision.as_str() {
        "pending" => Decision::Pending,
        "approved" => Decision::Approved,
        "rejected" => Decision::Rejected,
        "deferred" => Decision::Deferred,
        "superseded" => Decision::Superseded,
        "expired" => Decision::Expired,
        other => {
            return Err(LedgerError::Infra(format!(
                "unknown stored decision: {other}"
            )));
        }
    };
    let actor: String = row.try_get("actor").map_err(infrastructure)?;
    let actor = match actor.as_str() {
        "human" => Actor::Human,
        "agent" => Actor::Agent,
        "system" => Actor::System,
        other => return Err(LedgerError::Infra(format!("unknown stored actor: {other}"))),
    };
    // The id/session/memory columns are uuid; decode as Uuid and stringify
    // (node-postgres serialized uuid into text for TS). Decoding Option<Uuid>
    // directly is required: a text decode of a non-null uuid fails.
    let session_id: Option<sqlx::types::Uuid> =
        row.try_get("session_id").map_err(infrastructure)?;
    let external_ref: Option<String> = row.try_get("external_ref").map_err(infrastructure)?;
    let note: Option<String> = row.try_get("note").map_err(infrastructure)?;
    let memory_id: Option<sqlx::types::Uuid> = row.try_get("memory_id").map_err(infrastructure)?;
    let proposal_json: Option<Value> = row.try_get("proposal_json").map_err(infrastructure)?;
    let proposal_context: Option<Value> =
        row.try_get("proposal_context").map_err(infrastructure)?;
    let proposal_version: Option<i32> = row.try_get("proposal_version").map_err(infrastructure)?;
    let presented_at: Option<DateTime<Utc>> =
        row.try_get("presented_at").map_err(infrastructure)?;
    let decided_at: Option<DateTime<Utc>> = row.try_get("decided_at").map_err(infrastructure)?;
    let created_at: DateTime<Utc> = row.try_get("created_at").map_err(infrastructure)?;
    Ok(ExternalProposalRecord {
        // The id column is uuid; decode as Uuid and stringify (node-postgres
        // serialized uuid into text for TS).
        id: row
            .try_get::<sqlx::types::Uuid, _>("id")
            .map_err(infrastructure)?
            .to_string(),
        candidate_id: row.try_get("candidate_id").map_err(infrastructure)?,
        session_id: session_id.map(|id| id.to_string()),
        external_ref,
        decision,
        actor,
        note,
        memory_id: memory_id.map(|id| id.to_string()),
        proposal: proposal_json,
        proposal_context,
        artifact: None,
        proposal_version: proposal_version.map(i64::from),
        presented_at: presented_at.map(iso_millis),
        decided_at: decided_at.map(iso_millis),
        created_at: iso_millis(created_at),
    })
}

fn parse_created_at(value: &str) -> Result<DateTime<Utc>, LedgerError> {
    DateTime::parse_from_rfc3339(value)
        .map(|parsed| parsed.with_timezone(&Utc))
        .map_err(|error| LedgerError::Infra(format!("invalid created_at timestamp: {error}")))
}

impl ExternalProposalLedger for PostgresLedger {
    async fn register_external_proposal(
        &self,
        record: ExternalProposalRecord,
    ) -> Result<ExternalProposalRecord, LedgerError> {
        if record.decision != Decision::Pending
            || record.external_ref.as_deref().is_none_or(str::is_empty)
            || record.proposal.as_ref().is_none_or(Value::is_null)
            || record.proposal_context.as_ref().is_none_or(Value::is_null)
            || record.actor != Actor::Human
        {
            return Err(invalid_record());
        }
        let external_ref = record.external_ref.clone().expect("validated above");
        let proposal = record.proposal.clone().expect("validated above");
        let context = record.proposal_context.clone().expect("validated above");
        let created_at = parse_created_at(&record.created_at)?;

        let mut transaction = self.pool.begin().await.map_err(infrastructure)?;
        let existing = sqlx::query(
            "SELECT * FROM memory_decisions WHERE external_ref = $1 AND candidate_id = $2 FOR UPDATE",
        )
        .bind(&external_ref)
        .bind(&record.candidate_id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(infrastructure)?;
        if let Some(row) = existing {
            // TS commits before returning the stored row.
            let found = row_to_record(&row)?;
            let proposal_matches =
                found
                    .proposal
                    .as_ref()
                    .zip(Some(&proposal))
                    .is_some_and(|(stored, fresh)| {
                        ma_application::memory::json_equivalent(stored, fresh)
                    });
            let context_matches = found
                .proposal_context
                .as_ref()
                .zip(Some(&context))
                .is_some_and(|(stored, fresh)| {
                    ma_application::memory::json_equivalent(stored, fresh)
                });
            if !proposal_matches || !context_matches {
                return Err(mismatch());
            }
            transaction.commit().await.map_err(infrastructure)?;
            return Ok(found);
        }

        let pending = sqlx::query(
            "SELECT candidate_id FROM memory_decisions \
             WHERE split_part(external_ref, '/task/', 1) = split_part($1, '/task/', 1) \
               AND decision = 'pending' \
             FOR UPDATE",
        )
        .bind(&external_ref)
        .fetch_all(&mut *transaction)
        .await
        .map_err(infrastructure)?;
        if let Some(pending_row) = pending.first() {
            let pending_candidate: String = pending_row
                .try_get("candidate_id")
                .map_err(infrastructure)?;
            let supersedes = context.get("supersedesCandidateId").and_then(Value::as_str);
            if supersedes != Some(pending_candidate.as_str()) {
                return Err(another_pending());
            }
            let superseded = sqlx::query(
                "UPDATE memory_decisions \
                 SET decision = 'superseded', decided_at = now(), \
                     note = 'Replaced by a materially revised proposal' \
                 WHERE split_part(external_ref, '/task/', 1) = split_part($1, '/task/', 1) \
                   AND candidate_id = $2 AND decision = 'pending'",
            )
            .bind(&external_ref)
            .bind(&pending_candidate)
            .execute(&mut *transaction)
            .await
            .map_err(infrastructure)?;
            if superseded.rows_affected() == 0 {
                return Err(LedgerError::Infra(
                    "pending supersede updated no rows".into(),
                ));
            }
        }

        let version_row =
            sqlx::query("SELECT max(proposal_version)::int AS version FROM memory_decisions WHERE external_ref = $1")
                .bind(&external_ref)
                .fetch_one(&mut *transaction)
                .await
                .map_err(infrastructure)?;
        let stored_version: Option<i32> = version_row.try_get("version").map_err(infrastructure)?;
        let next_version: i32 = stored_version.unwrap_or(0) + 1;

        // PG does not assign-cast text to uuid; node-postgres relied on
        // unknown-type parameter inference. The id is always a service-
        // generated uuid v7 string, so strict parsing is parity-safe.
        let record_id: sqlx::types::Uuid = sqlx::types::Uuid::parse_str(&record.id)
            .map_err(|error| LedgerError::Infra(format!("record id is not a uuid: {error}")))?;

        let inserted = sqlx::query(
            "INSERT INTO memory_decisions \
               (id, candidate_id, external_ref, decision, actor, proposal_json, proposal_context, \
                proposal_version, created_at) \
             VALUES ($1, $2, $3, 'pending', 'human', $4::jsonb, $5::jsonb, $6, $7)",
        )
        .bind(record_id)
        .bind(&record.candidate_id)
        .bind(&external_ref)
        .bind(&proposal)
        .bind(&context)
        .bind(next_version)
        .bind(created_at)
        .execute(&mut *transaction)
        .await
        .map_err(infrastructure)?;
        if inserted.rows_affected() != 1 {
            return Err(LedgerError::Infra("proposal insert touched no rows".into()));
        }
        transaction.commit().await.map_err(infrastructure)?;

        // TS returns {...record, proposalVersion} â€” caller-shaped values.
        let mut created = record;
        created.proposal_version = Some(i64::from(next_version));
        Ok(created)
    }

    async fn mark_external_proposal_presented(
        &self,
        external_ref: &str,
        candidate_id: &str,
        proposal_version: i64,
    ) -> Result<bool, LedgerError> {
        let Ok(version) = i32::try_from(proposal_version) else {
            // Beyond the int4 column bound there is nothing matching to mark.
            return Ok(false);
        };
        let result = sqlx::query(
            "UPDATE memory_decisions SET presented_at = now() \
             WHERE external_ref = $1 AND candidate_id = $2 \
               AND proposal_version = $3 AND decision = 'pending'",
        )
        .bind(external_ref)
        .bind(candidate_id)
        .bind(version)
        .execute(&self.pool)
        .await
        .map_err(infrastructure)?;
        Ok(result.rows_affected() == 1)
    }

    async fn list_pending_for_external_session(
        &self,
        session_id: &str,
    ) -> Result<Vec<ExternalProposalRecord>, LedgerError> {
        let prefix = format!(
            "opencode://session/{}/task/",
            ma_application::encoding::encode_uri_component(session_id)
        );
        let rows = sqlx::query(
            "SELECT * FROM memory_decisions \
             WHERE left(external_ref, char_length($1)) = $1 AND decision = 'pending' \
             ORDER BY created_at DESC, id ASC",
        )
        .bind(prefix)
        .fetch_all(&self.pool)
        .await
        .map_err(infrastructure)?;
        rows.iter().map(row_to_record).collect()
    }

    async fn list_for_external_ref(
        &self,
        external_ref: &str,
    ) -> Result<Vec<ExternalProposalRecord>, LedgerError> {
        let rows = sqlx::query(
            "SELECT * FROM memory_decisions WHERE external_ref = $1 \
             ORDER BY created_at DESC, id ASC",
        )
        .bind(external_ref)
        .fetch_all(&self.pool)
        .await
        .map_err(infrastructure)?;
        rows.iter().map(row_to_record).collect()
    }
}

#[cfg(test)]
mod postgres_tests {
    // Real PostgreSQL integration coverage for the three capabilities.
    // Writes are gated: the milestone requires a separate, explicit owner
    // authorization for the exact disposable target before any test run
    // touches data. Set MA_TEST_POSTGRES_URL (a disposable test database
    // only) and run with: cargo test -p ma-persistence -- --ignored

    use chrono::{DateTime, Utc};
    use ma_application::memory::{proposal_identity_candidate_id, MemoryProposal, MemorySource};
    use ma_application::service::{
        ExternalProposalService, ProposalContext, RegisterExternalProposalInput,
    };
    use ma_application::Decision;

    fn clock() -> Box<dyn Fn() -> DateTime<Utc> + Send + Sync> {
        Box::new(Utc::now)
    }

    fn service(pool: sqlx::PgPool) -> ExternalProposalService<crate::PostgresLedger> {
        ExternalProposalService::new(crate::PostgresLedger::new(pool), clock())
    }

    async fn pool() -> sqlx::PgPool {
        sqlx::postgres::PgPool::connect(
            &std::env::var("MA_TEST_POSTGRES_URL")
                .expect("MA_TEST_POSTGRES_URL must name a disposable test database"),
        )
        .await
        .expect("test database connects")
    }

    // Session-scoped task roots: one pending per session. The session id is
    // unique per test run so reruns never meet a previous run's rows.
    fn run_session(canary: &str) -> String {
        format!("ses_slice_pg_{canary}_{}", Utc::now().timestamp_millis())
    }

    fn fixture_parts(session: &str) -> (String, MemoryProposal, ProposalContext) {
        let external_ref = format!("opencode://session/{session}/task/3-7");
        let proposal = MemoryProposal {
            id: "0190c0e0-0000-7000-8000-000000000c01".into(),
            kind: "lesson".into(),
            scope: "project".into(),
            project_id: Some("0190c0e0-0000-7000-8000-000000000c0a".into()),
            feature_ids: vec![],
            title: "rust slice integration seed".into(),
            content: "integration seed content for the rust proposal slice".into(),
            summary: "integration seed summary".into(),
            tags: vec!["rust-integration".into()],
            importance: "medium".into(),
            confidence: serde_json::Number::from_f64(0.9).unwrap(),
            status: "active".into(),
            origin: "ai_extraction".into(),
            corpus: None,
            sources: vec![MemorySource {
                id: "0190c0e0-0000-7000-8000-000000000c0b".into(),
                kind: "external".into(),
                role: "primary".into(),
                session_id: None,
                record_id: None,
                external_ref: Some(external_ref.clone()),
                excerpt: None,
                note: None,
            }],
            created_at: "2026-10-20T10:00:00.000Z".into(),
            updated_at: "2026-10-20T10:00:00.000Z".into(),
            knowledge_effective_at: None,
        };
        let context = ProposalContext {
            task_fingerprint: "014a2dd47d5ca1559cf6495d3b9c63fe25db2418b36a0299f309a5e0ad05e1d1"
                .into(),
            seq_first: serde_json::Number::from(3),
            seq_last_exclusive: serde_json::Number::from(7),
            assessment_fingerprint:
                "fd00900d8e13db6c742729bfd3ad2abb316d58754d04dcc9e0b7af1825824caa".into(),
            assessment_version: serde_json::Number::from(1),
            supersedes_candidate_id: None,
        };
        (external_ref, proposal, context)
    }

    #[tokio::test]
    #[ignore = "database write test: requires owner-authorized disposable target (see slice report D)"]
    async fn registers_and_marks_and_lists_against_postgres() {
        let pool = pool().await;
        let service = service(pool.clone());
        let session = run_session("a");
        let (external_ref, proposal, context) = fixture_parts(&session);
        let candidate_id = proposal_identity_candidate_id(&proposal, &external_ref);
        let created = service
            .register(RegisterExternalProposalInput {
                external_ref: external_ref.clone(),
                candidate_id: candidate_id.clone(),
                proposal,
                context,
                artifact: None,
            })
            .await
            .expect("registers");
        assert_eq!(created.proposal_version, Some(1));
        assert_eq!(created.decision, Decision::Pending);
        assert_eq!(created.candidate_id, candidate_id);

        let pending = service.list_pending(&session).await.expect("lists");
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].candidate_id, candidate_id);

        assert!(service
            .mark_presented(&external_ref, &candidate_id, 1)
            .await
            .expect("marks"));
        assert!(!service
            .mark_presented(&external_ref, &candidate_id, 2)
            .await
            .expect("stale version"),);
        // The row remains pending, so the exact-version marking can repeat.
        assert!(service
            .mark_presented(&external_ref, &candidate_id, 1)
            .await
            .expect("repeat marking"));
    }

    #[tokio::test]
    #[ignore = "database write test: requires owner-authorized disposable target (see slice report D)"]
    async fn identical_replay_is_idempotent_under_jsonb_reordering() {
        let pool = pool().await;
        let service = service(pool.clone());
        let session = run_session("b");
        let (external_ref, proposal, context) = fixture_parts(&session);
        let candidate_id = proposal_identity_candidate_id(&proposal, &external_ref);
        service
            .register(RegisterExternalProposalInput {
                external_ref: external_ref.clone(),
                candidate_id: candidate_id.clone(),
                proposal: proposal.clone(),
                context,
                artifact: None,
            })
            .await
            .expect("first registers");
        // Replay compares values (jsonEquivalent parity): an identical
        // registration after the PG jsonb key-order round-trip returns the
        // stored row instead of conflicting.
        let (replayed_ref, replayed_proposal, replayed_context) = fixture_parts(&session);
        let replay = service
            .register(RegisterExternalProposalInput {
                external_ref: replayed_ref,
                candidate_id,
                proposal: replayed_proposal,
                context: replayed_context,
                artifact: None,
            })
            .await
            .expect("identical replay returns the stored row");
        assert_eq!(replay.proposal_version, Some(1));
        let rows = service.list_pending(&session).await.expect("lists");
        assert_eq!(rows.len(), 1, "replay must not insert a new row");
    }

    #[tokio::test]
    #[ignore = "database write test: requires owner-authorized disposable target (see slice report D)"]
    async fn supersedes_and_versions_progress_against_postgres() {
        let pool = pool().await;
        let service = service(pool.clone());
        let session = run_session("c");
        let (external_ref, proposal, context) = fixture_parts(&session);
        let first_candidate = proposal_identity_candidate_id(&proposal, &external_ref);
        service
            .register(RegisterExternalProposalInput {
                external_ref: external_ref.clone(),
                candidate_id: first_candidate.clone(),
                proposal, // moved; rebuild for the revised version below
                context,
                artifact: None,
            })
            .await
            .expect("first registers");
        let (revised_ref, mut revised_proposal, _) = fixture_parts(&session);
        revised_proposal.title = "revised integration seed".into();
        let revised_candidate = proposal_identity_candidate_id(&revised_proposal, &external_ref);
        // Rebuild context with the supersedes binding.
        let (_, _, mut revised_context) = fixture_parts(&session);
        revised_context.supersedes_candidate_id = Some(first_candidate);
        let second = service
            .register(RegisterExternalProposalInput {
                external_ref,
                candidate_id: revised_candidate.clone(),
                proposal: revised_proposal,
                context: revised_context,
                artifact: None,
            })
            .await
            .expect("supersedes accepted");
        assert_eq!(second.proposal_version, Some(2));
        let pending = service.list_pending(&session).await.expect("lists");
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].candidate_id, revised_candidate);
        let _ = revised_ref;
    }
}
