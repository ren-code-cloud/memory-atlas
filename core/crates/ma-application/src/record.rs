//! External proposal ledger record. Serialization mirrors the frozen 201
//! fixtures of contracts/core.openapi.yaml (POST /api/external-session-proposals):
//! the field declaration order matches the fixture key order; only values
//! actually defined in a record are emitted.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Pending,
    Approved,
    Rejected,
    Deferred,
    Superseded,
    Expired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Actor {
    Human,
    Agent,
    System,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalProposalRecord {
    pub id: String,
    pub candidate_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_ref: Option<String>,
    pub decision: Decision,
    pub actor: Actor,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_id: Option<String>,
    // Untrusted AI-proposed content; carried through the ledger verbatim.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposal: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposal_context: Option<serde_json::Value>,
    // Present on the TS port type; the durable registration flow embeds it in
    // proposal_context instead and the repository never reads a separate
    // column, matching server/src/application/ports.ts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposal_version: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presented_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<String>,
    pub created_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_like_the_register_fixture() {
        let record = ExternalProposalRecord {
            id: "0190c0e0-0000-7000-8000-000000000301".into(),
            candidate_id: "6e236461697f7d7bd26c6d0b0c4a8f86695d7e2dc12f6f5f4d1d9d2617cc38a2".into(),
            session_id: None,
            external_ref: Some("opencode://session/ses_demo123/task/3-7".into()),
            decision: Decision::Pending,
            actor: Actor::Human,
            note: None,
            memory_id: None,
            proposal: Some(serde_json::json!({ "title": "x" })),
            proposal_context: Some(serde_json::json!({ "seqFirst": 3 })),
            artifact: None,
            proposal_version: Some(1),
            presented_at: None,
            decided_at: None,
            created_at: "2026-10-20T10:05:00.000Z".into(),
        };
        let json = serde_json::to_value(&record).unwrap();
        let object = json.as_object().unwrap();
        let keys: Vec<&str> = object.keys().map(|k| k.as_str()).collect();
        assert_eq!(
            keys,
            vec![
                "id",
                "candidateId",
                "externalRef",
                "decision",
                "actor",
                "proposal",
                "proposalContext",
                "proposalVersion",
                "createdAt",
            ]
        );
    }
}
