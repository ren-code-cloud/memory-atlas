//! Proposal memory validation and differential-equality helpers.
//!
//! The compared shapes mirror the TypeScript registration path exactly:
//! canonicalMemory (server/src/application/services/memoryDecisionService.ts)
//! with a fixed top-level key order on both sides, and source objects whose
//! key order is load-bearing data:
//!   - the fresh side keeps parseMemory/parseSource order  (requestValidation.ts)
//!   - the stored side keeps PostgreSQL jsonb key order    (length-then-bytes)
//!
//! Owner decision (2026-10-21): mirror the incumbent stringify semantics
//! exactly; the latent pending-replay defect stays an explicit compatibility
//! finding, not a silent fix.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryProposal {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub scope: String,
    pub project_id: Option<String>,
    pub feature_ids: Vec<String>,
    pub title: String,
    pub content: String,
    pub summary: String,
    pub tags: Vec<String>,
    pub importance: String,
    pub confidence: serde_json::Number,
    pub status: String,
    pub origin: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corpus: Option<String>,
    pub sources: Vec<MemorySource>,
    #[serde(rename = "createdAt")]
    pub created_at: String,
    #[serde(rename = "updatedAt")]
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub knowledge_effective_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemorySource {
    pub id: String,
    pub kind: String,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Structurally equal proposal content, compared through canonicalMemory
/// semantics like TS equivalentMemory. The stored side is the raw jsonb-read
/// value; the comparison is value-equality, so the jsonb key-order artifact
/// cannot make identical replays conflict (contract: same content + binding
/// returns the existing row).
pub fn equivalent_memory(stored: &serde_json::Value, fresh: &MemoryProposal) -> bool {
    let left = canonical_memory_value_stored(stored);
    let right = canonical_memory_value_fresh(fresh);
    json_equivalent(&left, &right)
}

/// Order-insensitive JSON value equality, mirroring TS jsonEquivalent
/// (server/src/application/services/jsonComparison.ts):
///   - objects: same key sets, equal values (order-insensitive)
///   - arrays: same order, equal items (order-significant)
///   - a null value is distinct from an absent key
///   - numbers compare by value (1 == 1.0, like JSON.parse in JavaScript)
///
/// Replay semantics compare content and binding *values*, not serialization
/// artifacts: JSON objects are unordered (RFC 8259) and PostgreSQL jsonb
/// re-keys stored objects by (length, bytes) with order-insensitive equality.
pub fn json_equivalent(left: &serde_json::Value, right: &serde_json::Value) -> bool {
    use serde_json::Value;
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::String(a), Value::String(b)) => a == b,
        (Value::Number(a), Value::Number(b)) => numbers_equal(a, b),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|(item, other)| json_equivalent(item, other))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter().all(|(key, value)| {
                    b.get(key)
                        .is_some_and(|other| json_equivalent(value, other))
                })
        }
        _ => false,
    }
}

fn numbers_equal(a: &serde_json::Number, b: &serde_json::Number) -> bool {
    if a == b {
        return true;
    }
    if let (Some(a), Some(b)) = (a.as_i64(), b.as_i64()) {
        return a == b;
    }
    if let (Some(a), Some(b)) = (a.as_u64(), b.as_u64()) {
        return a == b;
    }
    if let (Some(a), Some(b)) = (a.as_f64(), b.as_f64()) {
        return a == b;
    }
    false
}

/// SHA-256 candidate identity over the TypeScript projection:
/// JSON.stringify({ sourceIdentity, title, summary, content, scope, projectId }).
/// Not the unresolved canonical memory hash (D6D); TS-compatibility only.
pub fn proposal_identity_candidate_id(memory: &MemoryProposal, external_ref: &str) -> String {
    let mut projection = serde_json::Map::new();
    projection.insert(
        "sourceIdentity".into(),
        serde_json::Value::String(external_ref.into()),
    );
    projection.insert(
        "title".into(),
        serde_json::Value::String(memory.title.clone()),
    );
    projection.insert(
        "summary".into(),
        serde_json::Value::String(memory.summary.clone()),
    );
    projection.insert(
        "content".into(),
        serde_json::Value::String(memory.content.clone()),
    );
    projection.insert(
        "scope".into(),
        serde_json::Value::String(memory.scope.clone()),
    );
    projection.insert(
        "projectId".into(),
        memory
            .project_id
            .clone()
            .map(serde_json::Value::String)
            .unwrap_or(serde_json::Value::Null),
    );
    let digest = Sha256::digest(serde_json::Value::Object(projection).to_string().as_bytes());
    digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>()
}

fn canonical_memory_value_fresh(memory: &MemoryProposal) -> serde_json::Value {
    use serde_json::Value;
    let memory_json = serde_json::to_value(memory).expect("memory serializes without failure");
    let sources = memory_json
        .get("sources")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    build_canonical_object(memory_json, order_sources_by_id(&sources))
}

fn canonical_memory_value_stored(stored: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    // Key order of the stored value itself is irrelevant for the canonical
    // top-level rebuild (TS reconstructs the top-level object), but source
    // objects pass through with their existing key order.
    let sources = stored
        .get("sources")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    build_canonical_object(stored.clone(), order_sources_by_id(&sources))
}

fn build_canonical_object(
    raw: serde_json::Value,
    sorted_sources: Vec<serde_json::Value>,
) -> serde_json::Value {
    use serde_json::Value;
    let get = |key: &str| -> serde_json::Value { raw.get(key).cloned().unwrap_or(Value::Null) };

    let feature_ids: Vec<Value> = get("featureIds")
        .as_array()
        .map(|items| {
            let mut ids: Vec<String> = items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            ids.sort();
            ids.into_iter().map(Value::String).collect()
        })
        .unwrap_or_default();

    let tags: Vec<Value> = get("tags")
        .as_array()
        .map(|items| {
            let mut normalized: Vec<String> = items
                .iter()
                .filter_map(Value::as_str)
                .map(normalize_tag)
                .collect();
            normalized.sort();
            normalized.into_iter().map(Value::String).collect()
        })
        .unwrap_or_default();

    let corpus = match get("corpus") {
        Value::Null => Value::String("canonical".into()),
        other => other,
    };

    let knowledge_effective_at = get("knowledgeEffectiveAt");

    // Fixed canonicalMemory key order.
    let mut canonical = serde_json::Map::new();
    canonical.insert("id".into(), get("id"));
    canonical.insert("type".into(), get("type"));
    canonical.insert("scope".into(), get("scope"));
    canonical.insert("projectId".into(), get("projectId"));
    canonical.insert("featureIds".into(), Value::Array(feature_ids));
    canonical.insert("title".into(), get("title"));
    canonical.insert("content".into(), get("content"));
    canonical.insert("summary".into(), get("summary"));
    canonical.insert("importance".into(), get("importance"));
    canonical.insert("confidence".into(), get("confidence"));
    canonical.insert("status".into(), get("status"));
    canonical.insert("origin".into(), get("origin"));
    canonical.insert("corpus".into(), corpus);
    canonical.insert("sources".into(), Value::Array(sorted_sources));
    canonical.insert("tags".into(), Value::Array(tags));
    canonical.insert("createdAt".into(), get("createdAt"));
    canonical.insert("updatedAt".into(), get("updatedAt"));
    canonical.insert("knowledgeEffectiveAt".into(), knowledge_effective_at);
    Value::Object(canonical)
}

fn order_sources_by_id(sources: &[serde_json::Value]) -> Vec<serde_json::Value> {
    // TS sorts with id.localeCompare; ids are uuid-shaped in practice, where
    // locale collation and byte order agree. Documented micro-boundary.
    let mut sorted: Vec<(String, serde_json::Value)> = sources
        .iter()
        .cloned()
        .map(|element| {
            let id = element
                .get("id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string();
            (id, element)
        })
        .collect();
    sorted.sort_by(|left, right| left.0.cmp(&right.0));
    sorted.into_iter().map(|(_, element)| element).collect()
}

/// tag trim/toLowerCase/multi-space collapse with the exact JavaScript \s set
/// (ECMAScript WhiteSpace plus LineTerminator, including U+00a0 and U+feff,
/// which differ from Rust's White_Space property).
pub fn is_js_whitespace(character: char) -> bool {
    matches!(
        character,
        '\u{0009}'
            | '\u{000a}'
            | '\u{000b}'
            | '\u{000c}'
            | '\u{000d}'
            | '\u{0020}'
            | '\u{00a0}'
            | '\u{1680}'
            | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// tag trim/toLowerCase/multi-space collapse with the exact JavaScript \s set.
/// Public because the read-side query service normalizes `tag` filter values
/// with the same rule (the incumbent normalizes in the domain module).
pub fn normalize_tag(tag: &str) -> String {
    let trimmed = tag.trim_matches(is_js_whitespace);
    let lowered = trimmed.to_lowercase();
    let mut normalized = String::with_capacity(lowered.len());
    let mut previous_was_space = false;
    for character in lowered.chars() {
        if is_js_whitespace(character) {
            if !previous_was_space {
                normalized.push(' ');
            }
            previous_was_space = true;
        } else {
            normalized.push(character);
            previous_was_space = false;
        }
    }
    normalized
}
