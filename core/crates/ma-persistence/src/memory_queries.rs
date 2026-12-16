//! Read-only memory query adapters. `PostgresMemoryQueries` mirrors the
//! TypeScript repositories' exact SQL semantics (ordering, filters, N+1
//! aggregate hydration) with parameterized statements only; the SQL never
//! runs in this slice's tests. `InMemoryMemoryQueries` emulates those SQL
//! semantics over seeded rows so the differential battery runs fully offline.

use std::collections::HashMap;

use chrono::Timelike;
use ma_application::memory_read::{
    MemoryRead, MemorySourceRead, RelationshipRead, RelationshipsView,
};
use ma_application::port::{MemoryQueryStore, QueryError};

/// Deterministic ISO rendering equivalent to JavaScript `Date.toISOString`:
/// millisecond precision (sub-millisecond detail truncated), always three
/// fractional digits, `Z` suffix.
fn iso_millis(value: chrono::DateTime<chrono::Utc>) -> String {
    let truncated = value
        .with_nanosecond(value.nanosecond() / 1_000_000 * 1_000_000)
        .unwrap_or(value);
    truncated.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

// --- in-memory reference ----------------------------------------------------

/// Seeded in-memory store. Ordering mirrors the SQL: `ORDER BY created_at`
/// (stable sort; battery seeds use distinct timestamps so the order is
/// total). `relationships_for_memory` intentionally does NOT sort — the
/// incumbent's SQL has no ORDER BY there and returns stored order.
#[derive(Clone)]
pub struct InMemoryMemoryQueries {
    projects: Vec<ProjectSeedRow>,
    memories: Vec<MemoryRead>,
    relationships: Vec<RelationshipRead>,
}

#[derive(Clone)]
struct ProjectSeedRow {
    id: String,
    created_at: String,
}

impl InMemoryMemoryQueries {
    /// `projects` rows carry `{ id, createdAt }`; memories and relationships
    /// are the exact response-shaped aggregates from the shared battery seed.
    pub fn new(
        projects: Vec<(String, String)>,
        memories: Vec<MemoryRead>,
        relationships: Vec<RelationshipRead>,
    ) -> Self {
        Self {
            projects: projects
                .into_iter()
                .map(|(id, created_at)| ProjectSeedRow { id, created_at })
                .collect(),
            memories,
            relationships,
        }
    }
}

/// Mirrors the TS fake-store sort: plain string comparison over ISO stamps.
fn by_created_at(left: &str, right: &str) -> std::cmp::Ordering {
    left.cmp(right)
}

impl MemoryQueryStore for InMemoryMemoryQueries {
    async fn list_project_ids(&self) -> Result<Vec<String>, QueryError> {
        let mut rows = self.projects.clone();
        rows.sort_by(|left, right| by_created_at(&left.created_at, &right.created_at));
        Ok(rows.into_iter().map(|row| row.id).collect())
    }

    async fn list_memory_ids_by_project(
        &self,
        project_id: Option<&str>,
    ) -> Result<Vec<String>, QueryError> {
        let mut ids: Vec<String> = self
            .memories
            .iter()
            .filter(|memory| match project_id {
                None => memory.scope == "global",
                Some(id) => memory.project_id.as_deref() == Some(id),
            })
            .map(|memory| memory.id.clone())
            .collect();
        let order: HashMap<&str, &str> = self
            .memories
            .iter()
            .map(|memory| (memory.id.as_str(), memory.created_at.as_str()))
            .collect();
        ids.sort_by(|left, right| by_created_at(order[left.as_str()], order[right.as_str()]));
        Ok(ids)
    }

    async fn list_memory_ids_by_tag(
        &self,
        normalized_tag: &str,
    ) -> Result<Vec<String>, QueryError> {
        let mut ids: Vec<String> = self
            .memories
            .iter()
            .filter(|memory| memory.tags.iter().any(|tag| tag == normalized_tag))
            .map(|memory| memory.id.clone())
            .collect();
        let order: HashMap<&str, &str> = self
            .memories
            .iter()
            .map(|memory| (memory.id.as_str(), memory.created_at.as_str()))
            .collect();
        ids.sort_by(|left, right| by_created_at(order[left.as_str()], order[right.as_str()]));
        Ok(ids)
    }

    async fn get_memory(&self, id: &str) -> Result<Option<MemoryRead>, QueryError> {
        Ok(self.memories.iter().find(|memory| memory.id == id).cloned())
    }

    async fn relationships_for_memory(&self, id: &str) -> Result<RelationshipsView, QueryError> {
        let mut outgoing = Vec::new();
        let mut incoming = Vec::new();
        for relationship in &self.relationships {
            if relationship.source_memory_id == id {
                outgoing.push(relationship.clone());
            }
            if relationship.target_memory_id == id {
                incoming.push(relationship.clone());
            }
        }
        Ok(RelationshipsView { outgoing, incoming })
    }

    async fn list_all_relationships(&self) -> Result<Vec<RelationshipRead>, QueryError> {
        let mut rows = self.relationships.clone();
        rows.sort_by(|left, right| by_created_at(&left.created_at, &right.created_at));
        Ok(rows)
    }

    async fn project_exists(&self, id: &str) -> Result<bool, QueryError> {
        Ok(self.projects.iter().any(|project| project.id == id))
    }

    async fn get_memories_by_ids(&self, ids: &[String]) -> Result<Vec<MemoryRead>, QueryError> {
        // Mirrors getByIds: unique ids in, found rows in input order.
        let mut unique: Vec<String> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for id in ids {
            if seen.insert(id.clone()) {
                unique.push(id.clone());
            }
        }
        let index: HashMap<&str, &MemoryRead> = self
            .memories
            .iter()
            .map(|memory| (memory.id.as_str(), memory))
            .collect();
        let mut found = Vec::with_capacity(unique.len());
        for id in unique {
            if let Some(memory) = index.get(id.as_str()) {
                found.push((*memory).clone());
            }
        }
        Ok(found)
    }
}

// --- postgres adapter -------------------------------------------------------

/// Parameterized SQL over the legacy-owned canonical tables. Read-only. Every
/// value is bound; SQL text is static.
#[derive(Clone)]
pub struct PostgresMemoryQueries {
    pool: sqlx::PgPool,
}

type SourceTuple = (
    String,         // id
    String,         // kind
    String,         // role
    Option<String>, // session_id
    Option<String>, // record_id
    Option<String>, // external_ref
    Option<String>, // excerpt
    Option<String>, // note
);

impl PostgresMemoryQueries {
    pub fn new(pool: sqlx::PgPool) -> Self {
        Self { pool }
    }
}

type MemoryTuple = (
    String,                                // id
    String,                                // type
    String,                                // scope
    Option<String>,                        // project_id
    String,                                // title
    String,                                // content
    String,                                // summary
    String,                                // importance
    String,                                // confidence (numeric as text)
    String,                                // status
    String,                                // origin
    Option<String>,                        // corpus
    chrono::DateTime<chrono::Utc>,         // created_at
    chrono::DateTime<chrono::Utc>,         // updated_at
    Option<chrono::DateTime<chrono::Utc>>, // knowledge_effective_at
);

/// Mirrors the incumbent's `Number(pgNumericText)`: an integral value
/// serializes as a JSON integer ("1.000" -> 1, not 1.0), and non-integral
/// decimals keep their shortest round-trip form (0.900 -> 0.9).
fn confidence_number(text: &str) -> Result<serde_json::Number, QueryError> {
    let parsed: f64 = text
        .parse()
        .map_err(|_| QueryError::Infra("confidence column is not numeric".to_owned()))?;
    if !parsed.is_finite() {
        return Err(QueryError::Infra(
            "confidence column is not finite".to_owned(),
        ));
    }
    if parsed.fract() == 0.0 && parsed.abs() <= 9_007_199_254_740_991.0 {
        return Ok(serde_json::Number::from(parsed as i64));
    }
    serde_json::Number::from_f64(parsed)
        .ok_or_else(|| QueryError::Infra("confidence column is not finite".to_owned()))
}

fn memory_from_parts(
    row: MemoryTuple,
    sources: Vec<MemorySourceRead>,
    tags: Vec<String>,
    feature_ids: Vec<String>,
) -> Result<MemoryRead, QueryError> {
    Ok(MemoryRead {
        id: row.0,
        kind: row.1,
        scope: row.2,
        project_id: row.3,
        feature_ids,
        title: row.4,
        content: row.5,
        summary: row.6,
        tags,
        importance: row.7,
        confidence: confidence_number(&row.8)?,
        status: row.9,
        origin: row.10,
        corpus: row.11,
        sources,
        created_at: iso_millis(row.12),
        updated_at: iso_millis(row.13),
        knowledge_effective_at: row.14.map(iso_millis),
    })
}

type RelationshipTuple = (
    String,                        // id
    String,                        // type
    String,                        // source_memory_id
    String,                        // target_memory_id
    String,                        // origin
    String,                        // confidence (numeric as text)
    Option<String>,                // note
    chrono::DateTime<chrono::Utc>, // created_at
);

fn relationship_from_parts(row: RelationshipTuple) -> Result<RelationshipRead, QueryError> {
    let confidence = confidence_number(&row.5)?;
    Ok(RelationshipRead {
        id: row.0,
        kind: row.1,
        source_memory_id: row.2,
        target_memory_id: row.3,
        origin: row.4,
        confidence,
        created_at: iso_millis(row.7),
        note: row.6,
    })
}

impl MemoryQueryStore for PostgresMemoryQueries {
    async fn list_project_ids(&self) -> Result<Vec<String>, QueryError> {
        let rows: Vec<(String,)> =
            sqlx::query_as("SELECT id::text FROM projects ORDER BY created_at")
                .fetch_all(&self.pool)
                .await
                .map_err(|error| QueryError::Infra(error.to_string()))?;
        Ok(rows.into_iter().map(|(id,)| id).collect())
    }

    async fn list_memory_ids_by_project(
        &self,
        project_id: Option<&str>,
    ) -> Result<Vec<String>, QueryError> {
        let rows: Vec<(String,)> =
            match project_id {
                None => {
                    sqlx::query_as(
                        "SELECT id::text FROM memories WHERE scope = 'global' ORDER BY created_at",
                    )
                    .fetch_all(&self.pool)
                    .await
                }
                Some(id) => sqlx::query_as(
                    "SELECT id::text FROM memories WHERE project_id = $1::uuid ORDER BY created_at",
                )
                .bind(id)
                .fetch_all(&self.pool)
                .await,
            }
            .map_err(|error| QueryError::Infra(error.to_string()))?;
        Ok(rows.into_iter().map(|(id,)| id).collect())
    }

    async fn list_memory_ids_by_tag(
        &self,
        normalized_tag: &str,
    ) -> Result<Vec<String>, QueryError> {
        let rows: Vec<(String,)> = sqlx::query_as(
            "SELECT m.id::text FROM memories m \
             JOIN memory_tags mt ON mt.memory_id = m.id \
             JOIN tags t ON t.id = mt.tag_id \
             WHERE t.name = $1 \
             ORDER BY m.created_at",
        )
        .bind(normalized_tag)
        .fetch_all(&self.pool)
        .await
        .map_err(|error| QueryError::Infra(error.to_string()))?;
        Ok(rows.into_iter().map(|(id,)| id).collect())
    }

    async fn get_memory(&self, id: &str) -> Result<Option<MemoryRead>, QueryError> {
        let memory = sqlx::query_as::<_, MemoryTuple>(
            "SELECT id::text AS id, type, scope, project_id::text AS project_id, \
             title, content, summary, importance, confidence::text AS confidence, \
             status, origin, corpus, created_at, updated_at, knowledge_effective_at \
             FROM memories WHERE id = $1::uuid",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| QueryError::Infra(error.to_string()))?;
        let Some(memory) = memory else {
            return Ok(None);
        };
        let sources: Vec<SourceTuple> = sqlx::query_as(
            "SELECT id::text AS id, kind, role, session_id::text AS session_id, \
             record_id::text AS record_id, external_ref, excerpt, note \
             FROM memory_sources WHERE memory_id = $1::uuid ORDER BY created_at",
        )
        .bind(&memory.0)
        .fetch_all(&self.pool)
        .await
        .map_err(|error| QueryError::Infra(error.to_string()))?;
        let tags: Vec<(String,)> = sqlx::query_as(
            "SELECT t.name FROM tags t \
             JOIN memory_tags mt ON mt.tag_id = t.id \
             WHERE mt.memory_id = $1::uuid ORDER BY t.name",
        )
        .bind(&memory.0)
        .fetch_all(&self.pool)
        .await
        .map_err(|error| QueryError::Infra(error.to_string()))?;
        let features: Vec<(String,)> = sqlx::query_as(
            "SELECT feature_id::text AS feature_id FROM memory_features WHERE memory_id = $1::uuid",
        )
        .bind(&memory.0)
        .fetch_all(&self.pool)
        .await
        .map_err(|error| QueryError::Infra(error.to_string()))?;
        Ok(Some(memory_from_parts(
            memory,
            sources
                .into_iter()
                .map(
                    |(id, kind, role, session_id, record_id, external_ref, excerpt, note)| {
                        MemorySourceRead {
                            id,
                            kind,
                            role,
                            session_id,
                            record_id,
                            external_ref,
                            excerpt,
                            note,
                        }
                    },
                )
                .collect(),
            tags.into_iter().map(|(name,)| name).collect(),
            features.into_iter().map(|(id,)| id).collect(),
        )?))
    }

    async fn relationships_for_memory(&self, id: &str) -> Result<RelationshipsView, QueryError> {
        let outgoing = sqlx::query_as::<_, RelationshipTuple>(
            "SELECT id::text AS id, type, source_memory_id::text AS source_memory_id, \
             target_memory_id::text AS target_memory_id, origin, \
             confidence::text AS confidence, note, created_at \
             FROM memory_relationships WHERE source_memory_id = $1::uuid",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await
        .map_err(|error| QueryError::Infra(error.to_string()))?;
        let incoming = sqlx::query_as::<_, RelationshipTuple>(
            "SELECT id::text AS id, type, source_memory_id::text AS source_memory_id, \
             target_memory_id::text AS target_memory_id, origin, \
             confidence::text AS confidence, note, created_at \
             FROM memory_relationships WHERE target_memory_id = $1::uuid",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await
        .map_err(|error| QueryError::Infra(error.to_string()))?;
        Ok(RelationshipsView {
            outgoing: rows_from_tuples(outgoing)?,
            incoming: rows_from_tuples(incoming)?,
        })
    }

    async fn list_all_relationships(&self) -> Result<Vec<RelationshipRead>, QueryError> {
        let rows = sqlx::query_as::<_, RelationshipTuple>(
            "SELECT id::text AS id, type, source_memory_id::text AS source_memory_id, \
             target_memory_id::text AS target_memory_id, origin, \
             confidence::text AS confidence, note, created_at \
             FROM memory_relationships ORDER BY created_at",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|error| QueryError::Infra(error.to_string()))?;
        rows_from_tuples(rows)
    }

    async fn project_exists(&self, id: &str) -> Result<bool, QueryError> {
        let row: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM projects WHERE id = $1::uuid")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|error| QueryError::Infra(error.to_string()))?;
        Ok(row.is_some())
    }

    async fn get_memories_by_ids(&self, ids: &[String]) -> Result<Vec<MemoryRead>, QueryError> {
        // Mirrors getByIds: unique ids in, found rows in input order.
        let mut unique: Vec<String> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for id in ids {
            if seen.insert(id.clone()) {
                unique.push(id.clone());
            }
        }
        if unique.is_empty() {
            return Ok(vec![]);
        }
        let mut found = Vec::with_capacity(unique.len());
        for id in &unique {
            if let Some(memory) = self.get_memory(id).await? {
                found.push(memory);
            }
        }
        Ok(found)
    }
}

fn rows_from_tuples(rows: Vec<RelationshipTuple>) -> Result<Vec<RelationshipRead>, QueryError> {
    rows.into_iter().map(relationship_from_parts).collect()
}
