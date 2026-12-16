//! Read-only memory query use cases, mirroring the TypeScript
//! `MemoryQueryService` (server/src/application/services/memoryQueryService.ts)
//! selection strategy, filtering, and graph composition. Reads only: no
//! method here can mutate canonical data, make a decision, or settle.

use std::collections::HashSet;

use crate::memory::normalize_tag;
use crate::memory_read::{GraphView, MemoryRead, MemoryReadQuery, RelationshipsView};
use crate::port::{MemoryQueryStore, QueryError};

/// Composes the read port exactly like the incumbent: the tag filter wins over
/// the project filter; the unscoped listing is the union of per-project
/// listings (in `projects.list()` order) followed by the global listing;
/// remaining filters apply in memory over full aggregates.
pub struct MemoryQueryService<Q: MemoryQueryStore> {
    store: Q,
}

impl<Q: MemoryQueryStore> MemoryQueryService<Q> {
    pub fn new(store: Q) -> Self {
        Self { store }
    }

    pub fn store(&self) -> &Q {
        &self.store
    }

    /// Mirrors `listMemories(query)`: returns full aggregates.
    pub async fn list(&self, query: &MemoryReadQuery) -> Result<Vec<MemoryRead>, QueryError> {
        let ids: Vec<String> = if let Some(tag) = &query.tag {
            self.store
                .list_memory_ids_by_tag(&normalize_tag(tag))
                .await?
        } else if let Some(project_id) = &query.project_id {
            self.store
                .list_memory_ids_by_project(project_id.as_deref())
                .await?
        } else {
            // Unscoped listing: union of project-scoped and global knowledge.
            let mut ids = Vec::new();
            for project_id in self.store.list_project_ids().await? {
                ids.extend(
                    self.store
                        .list_memory_ids_by_project(Some(&project_id))
                        .await?,
                );
            }
            ids.extend(self.store.list_memory_ids_by_project(None).await?);
            ids
        };

        let mut memories = Vec::new();
        for id in ids {
            if let Some(memory) = self.store.get_memory(&id).await? {
                memories.push(memory);
            }
        }
        Ok(memories
            .into_iter()
            .filter(|memory| matches_query(query, memory))
            .collect())
    }

    /// Mirrors `extraction.get(memoryId)`: the 404 is raised by the transport
    /// from the `None` case with the incumbent's exact message.
    pub async fn get(&self, id: &str) -> Result<Option<MemoryRead>, QueryError> {
        self.store.get_memory(id).await
    }

    /// Mirrors the relationships handler: the memory must exist (404 with the
    /// incumbent's exact message otherwise), then stored-order lists return.
    pub async fn relationships(&self, id: &str) -> Result<RelationshipsView, QueryError> {
        if self.store.get_memory(id).await?.is_none() {
            return Err(QueryError::NotFound {
                resource: "Memory",
                id: id.to_owned(),
            });
        }
        self.store.relationships_for_memory(id).await
    }

    /// Mirrors `getGraph()` with the incumbent's fixed default
    /// `{ corpus: 'canonical', status: 'active' }`: relationships are included
    /// only when both endpoints survived the memory filters.
    pub async fn graph(&self) -> Result<GraphView, QueryError> {
        let query = MemoryReadQuery {
            project_id: None,
            scope: None,
            status: Some("active".to_owned()),
            kind: None,
            tag: None,
            corpus: Some("canonical".to_owned()),
        };
        let memories = self.list(&query).await?;
        let all = self.store.list_all_relationships().await?;
        let memory_ids: HashSet<String> = memories.iter().map(|memory| memory.id.clone()).collect();
        let relationships = all
            .into_iter()
            .filter(|relationship| {
                memory_ids.contains(&relationship.source_memory_id)
                    && memory_ids.contains(&relationship.target_memory_id)
            })
            .collect();
        Ok(GraphView {
            memories,
            relationships,
        })
    }
}

/// Mirrors the incumbent's in-memory filter conjunction.
fn matches_query(query: &MemoryReadQuery, memory: &MemoryRead) -> bool {
    if let Some(project_id) = &query.project_id {
        if memory.project_id.as_deref() != project_id.as_deref() {
            return false;
        }
    }
    if let Some(scope) = &query.scope {
        if memory.scope != *scope {
            return false;
        }
    }
    if let Some(status) = &query.status {
        if memory.status != *status {
            return false;
        }
    }
    if let Some(kind) = &query.kind {
        if memory.kind != *kind {
            return false;
        }
    }
    if let Some(corpus) = &query.corpus {
        if corpus != "all" && memory.corpus.as_deref().unwrap_or("canonical") != corpus.as_str() {
            return false;
        }
    }
    true
}
