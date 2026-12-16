//! In-memory reference ledger implementing the same SQL semantics as
//! server/src/infrastructure/database/repositories/memoryDecisionRepository.ts
//! (register/supersede/version, presentation marking, session listing).
//! Stored proposal/context values are emulated in PG jsonb key order
//! (length-then-bytes) so offline tests reproduce real-PostgreSQL stringify
//! behavior, including the owner-mirrored pending-replay conflict.

use std::sync::RwLock;

use chrono::{DateTime, Utc};
use ma_application::identity::iso_millis;
use ma_application::port::LedgerError;
use ma_application::record::{Actor, Decision, ExternalProposalRecord};
use ma_application::ExternalProposalLedger;

use crate::jsonb::to_jsonb_order;

const SUPERSEDED_NOTE: &str = "Replaced by a materially revised proposal";

struct StoredRow {
    id: String,
    candidate_id: String,
    external_ref: Option<String>,
    decision: Decision,
    actor: Actor,
    note: Option<String>,
    memory_id: Option<String>,
    proposal_json: Option<serde_json::Value>,
    proposal_context: Option<serde_json::Value>,
    proposal_version: Option<i64>,
    presented_at: Option<DateTime<Utc>>,
    decided_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

pub struct InMemoryLedger {
    rows: RwLock<Vec<StoredRow>>,
    now: Box<dyn Fn() -> DateTime<Utc> + Send + Sync>,
}

impl InMemoryLedger {
    pub fn new() -> Self {
        Self {
            rows: RwLock::new(Vec::new()),
            now: Box::new(Utc::now),
        }
    }

    pub fn with_clock(now: Box<dyn Fn() -> DateTime<Utc> + Send + Sync>) -> Self {
        Self {
            rows: RwLock::new(Vec::new()),
            now,
        }
    }
}

impl Default for InMemoryLedger {
    fn default() -> Self {
        Self::new()
    }
}

fn readback(row: &StoredRow) -> ExternalProposalRecord {
    ExternalProposalRecord {
        id: row.id.clone(),
        candidate_id: row.candidate_id.clone(),
        session_id: None,
        external_ref: row.external_ref.clone(),
        decision: row.decision,
        actor: row.actor,
        note: row.note.clone(),
        memory_id: row.memory_id.clone(),
        proposal: row.proposal_json.clone(),
        proposal_context: row.proposal_context.clone(),
        artifact: None,
        proposal_version: row.proposal_version,
        presented_at: row.presented_at.map(iso_millis),
        decided_at: row.decided_at.map(iso_millis),
        created_at: iso_millis(row.created_at),
    }
}

fn task_root(external_ref: &str) -> &str {
    // split_part(external_ref, '/task/', 1)
    match external_ref.find("/task/") {
        Some(index) => &external_ref[..index],
        None => external_ref,
    }
}

fn parse_created_at(value: &str) -> Result<DateTime<Utc>, LedgerError> {
    DateTime::parse_from_rfc3339(value)
        .map(|parsed| parsed.with_timezone(&Utc))
        .map_err(|error| LedgerError::Infra(format!("invalid created_at timestamp: {error}")))
}

impl ExternalProposalLedger for InMemoryLedger {
    async fn register_external_proposal(
        &self,
        record: ExternalProposalRecord,
    ) -> Result<ExternalProposalRecord, LedgerError> {
        // Repository guard with the TS conflict message, ordered like the TS
        // boolean chain.
        if record.decision != Decision::Pending
            || record.external_ref.as_deref().is_none_or(str::is_empty)
            || record
                .proposal
                .as_ref()
                .is_none_or(serde_json::Value::is_null)
            || record
                .proposal_context
                .as_ref()
                .is_none_or(serde_json::Value::is_null)
            || record.actor != Actor::Human
        {
            return Err(LedgerError::Conflict(
                "invalid pending proposal record".into(),
            ));
        }
        let external_ref = record.external_ref.clone().expect("validated above");
        // The real flow parses the caller-supplied created_at at bind time
        // inside the transaction, so a bad value fails BEFORE the supersede
        // update runs and nothing partial lands. Mirror that here.
        let created_at = parse_created_at(&record.created_at)?;
        let mut rows = self.rows.write().expect("ledger lock");

        if let Some(existing_index) = rows.iter().position(|row| {
            row.external_ref.as_deref() == Some(external_ref.as_str())
                && row.candidate_id == record.candidate_id
        }) {
            // Replay compares values, not serialization artifacts: the row
            // read back from jsonb carries re-sorted keys.
            let stored = &rows[existing_index];
            let proposal_matches = stored
                .proposal_json
                .as_ref()
                .zip(record.proposal.as_ref())
                .is_some_and(|(stored_value, fresh_value)| {
                    ma_application::memory::json_equivalent(stored_value, fresh_value)
                });
            let context_matches = stored
                .proposal_context
                .as_ref()
                .zip(record.proposal_context.as_ref())
                .is_some_and(|(stored_value, fresh_value)| {
                    ma_application::memory::json_equivalent(stored_value, fresh_value)
                });
            if !proposal_matches || !context_matches {
                return Err(LedgerError::Conflict(
                    "proposal identity already exists with different content or context".into(),
                ));
            }
            return Ok(readback(stored));
        }

        let now = (self.now)();
        let root = task_root(&external_ref).to_string();
        let pending_candidate = rows
            .iter()
            .filter(|row| row.decision == Decision::Pending)
            .filter(|row| {
                row.external_ref
                    .as_deref()
                    .map(|value| task_root(value) == root)
                    .unwrap_or(false)
            })
            .map(|row| row.candidate_id.clone())
            .next();
        if let Some(pending) = pending_candidate {
            let supersedes = record
                .proposal_context
                .as_ref()
                .and_then(|value| value.get("supersedesCandidateId"))
                .and_then(serde_json::Value::as_str);
            if supersedes != Some(pending.as_str()) {
                return Err(LedgerError::Conflict(
                    "another proposal is pending for this OpenCode task".into(),
                ));
            }
            for row in rows.iter_mut() {
                if row.decision == Decision::Pending
                    && row.candidate_id == pending
                    && row
                        .external_ref
                        .as_deref()
                        .map(|value| task_root(value) == root)
                        .unwrap_or(false)
                {
                    row.decision = Decision::Superseded;
                    row.decided_at = Some(now);
                    row.note = Some(SUPERSEDED_NOTE.into());
                }
            }
        }

        let version = rows
            .iter()
            .filter(|row| row.external_ref.as_deref() == Some(external_ref.as_str()))
            .filter_map(|row| row.proposal_version)
            .max()
            .unwrap_or(0)
            + 1;

        let stored_row = StoredRow {
            id: record.id.clone(),
            candidate_id: record.candidate_id.clone(),
            external_ref: Some(external_ref.clone()),
            decision: Decision::Pending,
            actor: Actor::Human,
            note: None,
            memory_id: None,
            proposal_json: record.proposal.as_ref().map(to_jsonb_order),
            proposal_context: record.proposal_context.as_ref().map(to_jsonb_order),
            proposal_version: Some(version),
            presented_at: None,
            decided_at: None,
            created_at,
        };
        rows.push(stored_row);

        // TS returns {...record, proposalVersion} Ã¢â‚¬â€ fresh caller-shaped values.
        let mut created = record;
        created.proposal_version = Some(version);
        Ok(created)
    }

    async fn mark_external_proposal_presented(
        &self,
        external_ref: &str,
        candidate_id: &str,
        proposal_version: i64,
    ) -> Result<bool, LedgerError> {
        let mut rows = self.rows.write().expect("ledger lock");
        for row in rows.iter_mut() {
            if row.external_ref.as_deref() == Some(external_ref)
                && row.candidate_id == candidate_id
                && row.proposal_version == Some(proposal_version)
                && row.decision == Decision::Pending
            {
                row.presented_at = Some((self.now)());
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn list_pending_for_external_session(
        &self,
        session_id: &str,
    ) -> Result<Vec<ExternalProposalRecord>, LedgerError> {
        let prefix = format!(
            "opencode://session/{}/task/",
            ma_application::encoding::encode_uri_component(session_id)
        );
        let rows = self.rows.read().expect("ledger lock");
        let mut pending: Vec<&StoredRow> = rows
            .iter()
            .filter(|row| row.decision == Decision::Pending)
            .filter(|row| {
                row.external_ref
                    .as_deref()
                    .is_some_and(|value| value.get(..prefix.len()) == Some(prefix.as_str()))
            })
            .collect();
        pending.sort_by(|left, right| {
            right
                .created_at
                .cmp(&left.created_at)
                .then_with(|| left.id.cmp(&right.id))
        });
        Ok(pending.into_iter().map(readback).collect())
    }

    async fn list_for_external_ref(
        &self,
        external_ref: &str,
    ) -> Result<Vec<ExternalProposalRecord>, LedgerError> {
        let rows = self.rows.read().expect("ledger lock");
        let mut matching: Vec<&StoredRow> = rows
            .iter()
            .filter(|row| row.external_ref.as_deref() == Some(external_ref))
            .collect();
        matching.sort_by(|left, right| {
            right
                .created_at
                .cmp(&left.created_at)
                .then_with(|| left.id.cmp(&right.id))
        });
        Ok(matching.into_iter().map(readback).collect())
    }
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Utc};
    use ma_application::encoding::{is_hex64, is_valid_external_ref};
    use ma_application::identity::generate_uuid7;
    use ma_application::port::LedgerError;
    use ma_application::record::{Actor, Decision, ExternalProposalRecord};
    use ma_application::ExternalProposalLedger;
    use serde_json::json;

    use super::*;

    const REFERENCE: &str = "opencode://session/ses_slice_test/task/0-9";

    fn hex_seed(seed: u8) -> String {
        format!("{seed:02x}").repeat(64)
    }

    fn minimal_context(supersedes: Option<&str>) -> serde_json::Value {
        let mut map = serde_json::Map::new();
        map.insert("taskFingerprint".into(), json!("a".repeat(64)));
        map.insert("seqFirst".into(), json!(0));
        map.insert("seqLastExclusive".into(), json!(2));
        map.insert("assessmentFingerprint".into(), json!("assessment"));
        map.insert("assessmentVersion".into(), json!(1));
        if let Some(supersedes) = supersedes {
            map.insert("supersedesCandidateId".into(), json!(supersedes));
        }
        serde_json::Value::Object(map)
    }

    fn pending_record(
        candidate_id: &str,
        external_ref: &str,
        context: serde_json::Value,
        uuid_seed: u8,
    ) -> ExternalProposalRecord {
        ExternalProposalRecord {
            id: generate_uuid7(1_792_880_000_000, [uuid_seed; 16]),
            candidate_id: candidate_id.into(),
            session_id: None,
            external_ref: Some(external_ref.into()),
            decision: Decision::Pending,
            actor: Actor::Human,
            note: None,
            memory_id: None,
            proposal: Some(json!({
                "id": "0190c0e0-0000-7000-8000-000000000c01",
                "type": "lesson",
                "scope": "project",
                "projectId": "0190c0e0-0000-7000-8000-000000000c0a",
                "featureIds": [],
                "title": "reference ledger seed",
                "content": "seed content",
                "summary": "seed",
                "importance": "medium",
                "confidence": 0.9,
                "status": "active",
                "origin": "ai_extraction",
                "sources": [
                    { "id": "0190c0e0-0000-7000-8000-000000000c0b",
                      "kind": "external", "role": "primary", "externalRef": external_ref },
                ],
                "tags": ["seed"],
                "createdAt": "2026-10-20T10:00:00.000Z",
                "updatedAt": "2026-10-20T10:00:00.000Z",
            })),
            proposal_context: Some(context),
            artifact: None,
            proposal_version: None,
            presented_at: None,
            decided_at: None,
            created_at: "2026-10-20T10:00:00.000Z".into(),
        }
    }

    // One pending per task-root is the incumbent SQL contract: the root is
    // session-scoped (split before '/task/'), so a second task for the same
    // session cannot become pending without explicitly superseding.
    #[tokio::test]
    async fn registers_pending_with_version_one_and_jsonb_order_readback() {
        let ledger = InMemoryLedger::new();
        let created = ledger
            .register_external_proposal(pending_record(
                &hex_seed(1),
                REFERENCE,
                minimal_context(None),
                1,
            ))
            .await
            .unwrap();
        assert_eq!(created.proposal_version, Some(1));
        assert_eq!(created.decision, Decision::Pending);
        assert_eq!(created.actor, Actor::Human);
        // Caller-shaped return (TS {...record, proposalVersion}).
        assert_eq!(created.created_at, "2026-10-20T10:00:00.000Z");
        assert!(created.proposal_context.is_some());

        let listing = ledger
            .list_pending_for_external_session("ses_slice_test")
            .await
            .unwrap();
        assert_eq!(listing.len(), 1);
        let context = listing[0].proposal_context.as_ref().unwrap();
        let keys: Vec<&str> = context
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            vec![
                "seqFirst",
                "taskFingerprint",
                "seqLastExclusive",
                "assessmentVersion",
                "assessmentFingerprint",
            ],
            "the stored side carries PG jsonb key order",
        );
    }

    #[tokio::test]
    async fn identical_replay_is_idempotent_under_jsonb_reordering() {
        // Replay compares values, not serialization artifacts (contract:
        // "Re-registration of an identical pending proposal (same content +
        // binding) returns the existing row"). PG stores jsonb with keys
        // re-sorted by (length, bytes) while the API rebuilds the context in
        // fixed parse order, so an equal-content replay of a still-pending
        // proposal must return the existing row instead of conflicting.
        let ledger = InMemoryLedger::new();
        let candidate = hex_seed(2);
        let created = ledger
            .register_external_proposal(pending_record(
                &candidate,
                REFERENCE,
                minimal_context(None),
                2,
            ))
            .await
            .unwrap();
        assert_eq!(created.proposal_version, Some(1));
        // Same content, replayed with API-rebuild order keys (equal values,
        // different order from the stored jsonb order).
        let fresh_order_context = json!({
            "taskFingerprint": "a".repeat(64),
            "seqFirst": 0,
            "seqLastExclusive": 2,
            "assessmentFingerprint": "assessment",
            "assessmentVersion": 1,
        });
        let replay = ledger
            .register_external_proposal(pending_record(
                &candidate,
                REFERENCE,
                fresh_order_context,
                2,
            ))
            .await
            .expect("identical replay returns the stored row");
        assert_eq!(replay.id, created.id);
        assert_eq!(replay.decision, Decision::Pending);
        assert_eq!(replay.proposal_version, Some(1));
        let rows = ledger.list_for_external_ref(REFERENCE).await.unwrap();
        assert_eq!(rows.len(), 1, "replay must not insert a new row");
    }

    #[tokio::test]
    async fn null_valued_context_keys_still_differ_from_absent_keys() {
        // The serialize semantics behind values equality: an explicitly null
        // JSON member is written by JSON.stringify while an absent one is not,
        // so missing-versus-explicit-null is a genuine difference.
        let ledger = InMemoryLedger::new();
        let candidate = hex_seed(15);
        ledger
            .register_external_proposal(pending_record(
                &candidate,
                REFERENCE,
                minimal_context(None),
                15,
            ))
            .await
            .unwrap();
        let mut second = pending_record(&candidate, REFERENCE, minimal_context(None), 15);
        second.proposal_context = second.proposal_context.take().map(|value| {
            let mut extended = value;
            extended
                .as_object_mut()
                .unwrap()
                .insert("supersedesCandidateId".into(), serde_json::Value::Null);
            extended
        });
        let replay = ledger.register_external_proposal(second).await;
        assert!(matches!(
            replay,
            Err(LedgerError::Conflict(message))
                if message == "proposal identity already exists with different content or context",
        ));
    }

    #[tokio::test]
    async fn identical_pg_ordered_replay_round_trips() {
        // When the replay value carries the exact jsonb order (this is what a
        // raw PG round-trip produces on both sides), the stringify compare
        // matches and returns the stored record.
        let ledger = InMemoryLedger::new();
        let candidate = hex_seed(3);
        let created = ledger
            .register_external_proposal(pending_record(
                &candidate,
                REFERENCE,
                minimal_context(None),
                3,
            ))
            .await
            .unwrap();
        let stored = ledger
            .list_pending_for_external_session("ses_slice_test")
            .await
            .unwrap();
        let replay = ledger
            .register_external_proposal(stored[0].clone())
            .await
            .unwrap();
        assert_eq!(replay.id, created.id);
        assert_eq!(replay.proposal_version, Some(1));
    }

    #[tokio::test]
    async fn supersedes_requires_the_matching_candidate() {
        let ledger = InMemoryLedger::new();
        let first_candidate = hex_seed(4);
        ledger
            .register_external_proposal(pending_record(
                &first_candidate,
                REFERENCE,
                minimal_context(None),
                4,
            ))
            .await
            .unwrap();

        let second_candidate = hex_seed(5);
        let without_supersedes = ledger
            .register_external_proposal(pending_record(
                &second_candidate,
                REFERENCE,
                minimal_context(None),
                5,
            ))
            .await;
        assert!(matches!(
            without_supersedes,
            Err(LedgerError::Conflict(message))
                if message == "another proposal is pending for this OpenCode task",
        ));

        let second = ledger
            .register_external_proposal(pending_record(
                &second_candidate,
                REFERENCE,
                minimal_context(Some(&first_candidate)),
                6,
            ))
            .await
            .unwrap();
        assert_eq!(second.proposal_version, Some(2));

        let achievements = ledger.list_for_external_ref(REFERENCE).await.unwrap();
        assert_eq!(achievements.len(), 2);
        // Newest first; tied created_at falls back to id ascending.
        assert_eq!(achievements[0].decision, Decision::Superseded);
        assert_eq!(
            achievements[0].note.as_deref(),
            Some("Replaced by a materially revised proposal")
        );
        assert!(achievements[0].decided_at.is_some());
        let pending_only = ledger
            .list_pending_for_external_session("ses_slice_test")
            .await
            .unwrap();
        assert_eq!(pending_only.len(), 1);
        assert_eq!(pending_only[0].candidate_id, second_candidate);
    }

    #[tokio::test]
    async fn presentation_marks_the_exact_pending_version() {
        let ledger = InMemoryLedger::new();
        let candidate = hex_seed(6);
        let created = ledger
            .register_external_proposal(pending_record(
                &candidate,
                REFERENCE,
                minimal_context(None),
                7,
            ))
            .await
            .unwrap();
        assert!(ledger
            .mark_external_proposal_presented(REFERENCE, &candidate, 1)
            .await
            .unwrap());
        assert!(
            !ledger
                .mark_external_proposal_presented(REFERENCE, &candidate, 2)
                .await
                .unwrap(),
            "stale version does not change rows",
        );
        assert!(
            !ledger
                .mark_external_proposal_presented(REFERENCE, &hex_seed(7), 1)
                .await
                .unwrap(),
            "unknown candidate does not change rows",
        );
        let stored = ledger
            .list_pending_for_external_session("ses_slice_test")
            .await
            .unwrap();
        assert_eq!(stored.len(), 1);
        assert!(stored[0].presented_at.is_some());
        assert_eq!(stored[0].id, created.id);
    }

    #[tokio::test]
    async fn session_scoping_and_ordering() {
        // Same session, different targets; the second pending attempt for the
        // first session root is rejected like the TS repository.
        let ledger = InMemoryLedger::new();
        ledger
            .register_external_proposal(pending_record(
                &hex_seed(8),
                REFERENCE,
                minimal_context(None),
                8,
            ))
            .await
            .unwrap();
        let other_session = "opencode://session/ses_other/task/0-1";
        ledger
            .register_external_proposal(pending_record(
                &hex_seed(9),
                other_session,
                minimal_context(None),
                9,
            ))
            .await
            .unwrap();

        let listing = ledger
            .list_pending_for_external_session("ses_slice_test")
            .await
            .unwrap();
        assert_eq!(listing.len(), 1);
        assert_eq!(listing[0].candidate_id, hex_seed(8));
        let other = ledger
            .list_pending_for_external_session("ses_other")
            .await
            .unwrap();
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].candidate_id, hex_seed(9));
        assert!(ledger
            .list_pending_for_external_session("ses_unrelated")
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn created_desc_ordering_across_versions() {
        // Same externalRef, two versions; newest first.
        let ledger = InMemoryLedger::new();
        ledger
            .register_external_proposal(pending_record(
                &hex_seed(10),
                REFERENCE,
                minimal_context(None),
                10,
            ))
            .await
            .unwrap();
        // Alter created_at through a manually crafted record.
        let mut revised = pending_record(
            &hex_seed(11),
            REFERENCE,
            minimal_context(Some(&hex_seed(10))),
            11,
        );
        revised.created_at = "2026-10-20T12:00:00.000Z".into();
        ledger.register_external_proposal(revised).await.unwrap();
        let listing = ledger.list_for_external_ref(REFERENCE).await.unwrap();
        assert_eq!(listing.len(), 2);
        assert_eq!(listing[0].created_at, "2026-10-20T12:00:00.000Z");
        assert_eq!(listing[0].candidate_id, hex_seed(11));
        assert_eq!(listing[1].created_at, "2026-10-20T10:00:00.000Z");
    }

    #[tokio::test]
    async fn invalid_pending_records_reject_with_the_ts_message() {
        let ledger = InMemoryLedger::new();
        let mut record = pending_record(&hex_seed(12), REFERENCE, minimal_context(None), 12);
        record.actor = Actor::System;
        let error = ledger.register_external_proposal(record).await;
        assert!(matches!(
            error,
            Err(LedgerError::Conflict(message)) if message == "invalid pending proposal record",
        ));
    }

    #[tokio::test]
    async fn unparseable_created_at_fails_without_partial_writes() {
        let ledger = InMemoryLedger::new();
        // First registration establishes state.
        ledger
            .register_external_proposal(pending_record(
                &hex_seed(13),
                REFERENCE,
                minimal_context(None),
                13,
            ))
            .await
            .unwrap();
        let mut broken = pending_record(
            &hex_seed(14),
            REFERENCE,
            minimal_context(Some(&hex_seed(13))),
            14,
        );
        broken.created_at = "not-a-timestamp".into();
        let error = ledger.register_external_proposal(broken).await;
        assert!(matches!(error, Err(LedgerError::Infra(_))));
        // Nothing superseded, nothing inserted.
        let rows = ledger.list_for_external_ref(REFERENCE).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].decision, Decision::Pending);
    }

    /// Differential contract anchor against the frozen fixtures: the full
    /// service path reproduces contracts/fixtures/external-proposal.register.201.json.
    #[tokio::test]
    async fn registration_output_matches_the_frozen_register_fixture() {
        use ma_application::memory::MemoryProposal;
        use ma_application::service::{
            ExternalProposalService, ProposalContext, RegisterExternalProposalInput,
        };

        let manifest = env!("CARGO_MANIFEST_DIR");
        let fixture_path =
            format!("{manifest}/../../../contracts/fixtures/external-proposal.register.201.json");
        let request_path = format!(
            "{manifest}/../../../contracts/fixtures/external-proposal.register.request.json"
        );
        let fixture: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(&fixture_path).expect("frozen fixture is readable"),
        )
        .unwrap();
        let request: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(&request_path).expect("frozen fixture is readable"),
        )
        .unwrap();

        let fixed_at = DateTime::parse_from_rfc3339("2026-10-20T10:05:00.000Z")
            .unwrap()
            .with_timezone(&Utc);
        let clock: Box<dyn Fn() -> DateTime<Utc> + Send + Sync> = Box::new(move || fixed_at);
        let ledger = InMemoryLedger::new();
        let service = ExternalProposalService::new(ledger, clock);

        let request_context = request["proposalContext"].clone();
        let request_proposal: MemoryProposal =
            serde_json::from_value(request["proposal"].clone()).unwrap();
        let input = RegisterExternalProposalInput {
            external_ref: request["externalRef"].as_str().unwrap().to_string(),
            candidate_id: request["candidateId"].as_str().unwrap().to_string(),
            proposal: request_proposal,
            context: ProposalContext {
                task_fingerprint: request_context["taskFingerprint"]
                    .as_str()
                    .unwrap()
                    .to_string(),
                seq_first: serde_json::Number::from(request_context["seqFirst"].as_i64().unwrap()),
                seq_last_exclusive: serde_json::Number::from(
                    request_context["seqLastExclusive"].as_i64().unwrap(),
                ),
                assessment_fingerprint: request_context["assessmentFingerprint"]
                    .as_str()
                    .unwrap()
                    .to_string(),
                assessment_version: serde_json::Number::from(
                    request_context["assessmentVersion"].as_i64().unwrap(),
                ),
                supersedes_candidate_id: None,
            },
            artifact: None,
        };
        let output = service.register(input).await.expect("fixture registers");
        let serialized = serde_json::to_value(&output).unwrap();

        assert_eq!(serialized["candidateId"], fixture["candidateId"]);
        assert_eq!(serialized["externalRef"], fixture["externalRef"]);
        assert_eq!(serialized["decision"], fixture["decision"]);
        assert_eq!(serialized["actor"], fixture["actor"]);
        assert_eq!(serialized["proposalVersion"], fixture["proposalVersion"]);
        assert_eq!(serialized["createdAt"], fixture["createdAt"]);
        // Byte-identical ordering of the rebuilt context against the fixture.
        assert_eq!(
            serialized["proposalContext"].to_string(),
            fixture["proposalContext"].to_string(),
        );
        assert_eq!(serialized["proposal"], fixture["proposal"]);
        let output_id = serialized["id"].as_str().unwrap().replace('-', "");
        assert_eq!(output_id.len(), 32);
        assert!(is_valid_external_ref(
            serialized["externalRef"].as_str().unwrap()
        ));
        assert!(is_hex64(serialized["candidateId"].as_str().unwrap()));
    }
}
