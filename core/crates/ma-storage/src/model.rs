use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Hash algorithm label for the canonical content hash rule.
pub const HASH_ALGORITHM: &str = "p6-canonical-v1";
/// Only supported frontmatter schema version.
pub const SCHEMA_VERSION: i64 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Project,
    Workspace,
}

impl Scope {
    pub fn as_str(&self) -> &'static str {
        match self {
            Scope::Project => "project",
            Scope::Workspace => "workspace",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lifecycle {
    Active,
    Superseded,
    Invalidated,
    Archived,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Provenance {
    pub proposal_id: String,
    pub decided_by: String,
    pub decided_at: String,
    pub source_session_ref: Option<String>,
    pub source_refs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Relationship {
    pub target_memory_id: String,
    pub kind: String,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingRef {
    pub provider: String,
    pub model: String,
    pub dimensions: i64,
    pub content_hash: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Frontmatter {
    pub schema_version: i64,
    pub memory_id: String,
    pub workspace_id: String,
    pub project_id: Option<String>,
    pub scope: Scope,
    pub lifecycle: Lifecycle,
    pub title: String,
    pub summary: String,
    pub tags: Vec<String>,
    pub feature_ids: Vec<String>,
    pub importance: String,
    pub confidence: f64,
    pub origin: String,
    pub created_at: String,
    pub updated_at: String,
    pub revision: i64,
    pub previous_hash: Option<String>,
    pub content_hash: String,
    pub hash_algorithm: String,
    pub provenance: Provenance,
    pub relationships: Vec<Relationship>,
    pub embedding_ref: Option<EmbeddingRef>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MemoryRecord {
    pub frontmatter: Frontmatter,
    pub content: String,
}

/// Current UTC time as an RFC 3339 string with second precision.
pub fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// Canonical content hash (`p6-canonical-v1`).
///
/// Lowercase hex SHA-256 over the canonical JSON encoding of exactly the
/// keys `content`, `projectId`, `scope`, `summary`, `title`, `workspaceId`
/// inserted in that alphabetical order, with no insignificant whitespace.
/// An absent project encodes as JSON `null`.
pub fn canonical_content_hash(
    title: &str,
    summary: &str,
    content: &str,
    scope_str: &str,
    project_id: Option<&str>,
    workspace_id: &str,
) -> String {
    let mut map = serde_json::Map::new();
    map.insert(
        "content".to_owned(),
        serde_json::Value::String(content.to_owned()),
    );
    map.insert(
        "projectId".to_owned(),
        match project_id {
            Some(p) => serde_json::Value::String(p.to_owned()),
            None => serde_json::Value::Null,
        },
    );
    map.insert(
        "scope".to_owned(),
        serde_json::Value::String(scope_str.to_owned()),
    );
    map.insert(
        "summary".to_owned(),
        serde_json::Value::String(summary.to_owned()),
    );
    map.insert(
        "title".to_owned(),
        serde_json::Value::String(title.to_owned()),
    );
    map.insert(
        "workspaceId".to_owned(),
        serde_json::Value::String(workspace_id.to_owned()),
    );
    let encoded = serde_json::to_string(&serde_json::Value::Object(map))
        .unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(encoded.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Recompute the content hash for `record` from its fields and store it.
pub fn compute_and_set_hash(record: &mut MemoryRecord) {
    let hash = computed_hash(record);
    record.frontmatter.content_hash = hash;
}

/// Hash computed from a record's current fields, without mutating it.
pub fn computed_hash(record: &MemoryRecord) -> String {
    let fm = &record.frontmatter;
    canonical_content_hash(
        &fm.title,
        &fm.summary,
        &record.content,
        fm.scope.as_str(),
        fm.project_id.as_deref(),
        &fm.workspace_id,
    )
}
