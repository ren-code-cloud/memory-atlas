//! Derived, explainable, bounded relationship discovery (MA-DAILY-06).
//!
//! Combines three authorized read-only inputs:
//! 1. Confirmed explicit links from canonical Markdown frontmatter
//! 2. Existing local embeddings from LanceDB (when `vector-index` is active and
//!    verified against current active `(memory, revision, content_hash)`)
//! 3. Approved metadata (shared non-provenance tags, shared feature IDs, and
//!    topic/knowledge-type affinity)
//!
//! Inferred relationships are strictly derived, rebuildable, bounded, project-
//! isolated, and distinguishable from confirmed links. Canonical Markdown is
//! never modified.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use ma_storage::personal::Document;

pub const MAX_DISCOVERY_NODES: usize = 200;
pub const MAX_INFERRED_PER_NODE: usize = 4;
pub const MAX_TOTAL_INFERRED_EDGES: usize = 120;
pub const EMBEDDING_MIN_SIMILARITY: f64 = 0.72;
pub const METADATA_MIN_CONFIDENCE: f64 = 0.45;

#[derive(Debug, Clone, PartialEq)]
pub struct DiscoveredEdge {
    pub source_memory_id: String,
    pub target_memory_id: String,
    pub kind: String,
    pub origin: &'static str,
    pub confidence: f64,
    pub explanation: String,
    pub signals: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct DiscoverySummary {
    pub edges: Vec<DiscoveredEdge>,
    pub confirmed_count: usize,
    pub inferred_count: usize,
    pub semantic_embeddings_used: bool,
    pub bounded: bool,
}

fn canonical_pair<'a>(a: &'a str, b: &'a str) -> (&'a str, &'a str) {
    if a <= b {
        (a, b)
    } else {
        (b, a)
    }
}

fn round3(value: f64) -> f64 {
    (value.clamp(0.0, 1.0) * 1000.0).round() / 1000.0
}

fn cosine_similarity(a: &[f32], b: &[f32]) -> Option<f64> {
    if a.is_empty() || a.len() != b.len() {
        return None;
    }
    let mut dot = 0.0f64;
    let mut norm_a = 0.0f64;
    let mut norm_b = 0.0f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        let xf = f64::from(x);
        let yf = f64::from(y);
        dot += xf * yf;
        norm_a += xf * xf;
        norm_b += yf * yf;
    }
    if norm_a <= f64::EPSILON || norm_b <= f64::EPSILON {
        return None;
    }
    Some((dot / (norm_a.sqrt() * norm_b.sqrt())).clamp(-1.0, 1.0))
}

fn clean_tags(tags: &[String]) -> BTreeSet<String> {
    tags.iter()
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| !t.is_empty() && !t.starts_with("source:"))
        .collect()
}

fn topic_terms(title: &str, summary: &str) -> BTreeSet<String> {
    const STOP: &[&str] = &[
        "about", "after", "against", "before", "being", "between", "could", "during", "every",
        "first", "found", "from", "have", "into", "keep", "memory", "memories", "never", "notes",
        "only", "other", "over", "project", "should", "since", "some", "still", "summary", "that",
        "their", "there", "these", "this", "through", "under", "using", "when", "where", "which",
        "while", "with", "without", "would",
    ];
    let mut terms = BTreeSet::new();
    for raw in title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .chain(summary.split(|c: char| !c.is_ascii_alphanumeric()))
    {
        let lower = raw.to_ascii_lowercase();
        if lower.len() >= 4 && !STOP.contains(&lower.as_str()) {
            terms.insert(lower);
        }
    }
    terms
}

fn complementary_types(a: &str, b: &str) -> Option<&'static str> {
    let pair = if a <= b { (a, b) } else { (b, a) };
    match pair {
        ("problem", "solution")
        | ("root_cause", "solution")
        | ("problem", "root_cause")
        | ("decision", "root_cause") => Some("causal_affinity"),
        ("constraint", "decision") | ("decision", "requirement") => Some("governance_affinity"),
        ("convention", "lesson") | ("lesson", "pattern") | ("convention", "pattern") => {
            Some("practice_affinity")
        }
        _ => None,
    }
}

/// Discovers confirmed + derived inferred relationships among the authorized
/// active documents returned by `/api/v1/graph`.
pub fn discover_relationships(
    documents: &[Document],
    embeddings: &HashMap<String, Vec<f32>>,
    include_inferred: bool,
) -> DiscoverySummary {
    let active_ids: HashSet<&str> = documents
        .iter()
        .map(|doc| doc.metadata.base.memory_id.as_str())
        .collect();

    // 1. Confirmed canonical links (filtering out stale/dangling targets & duplicates).
    let mut confirmed_edges: Vec<DiscoveredEdge> = Vec::new();
    let mut confirmed_directed: HashSet<(String, String, String)> = HashSet::new();
    let mut confirmed_pairs: HashSet<(String, String)> = HashSet::new();

    for doc in documents {
        let source_id = doc.metadata.base.memory_id.as_str();
        for rel in &doc.metadata.base.relationships {
            let target_id = rel.target_memory_id.as_str();
            if source_id == target_id || !active_ids.contains(target_id) {
                continue;
            }
            let dir_key = (source_id.to_owned(), target_id.to_owned(), rel.kind.clone());
            if !confirmed_directed.insert(dir_key) {
                continue;
            }
            let (p0, p1) = canonical_pair(source_id, target_id);
            confirmed_pairs.insert((p0.to_owned(), p1.to_owned()));
            let explanation = match rel.note.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
                Some(note) => format!("Confirmed canonical link ({}): {}", rel.kind, note),
                None => format!("Confirmed canonical link ({}) in Markdown", rel.kind),
            };
            confirmed_edges.push(DiscoveredEdge {
                source_memory_id: source_id.to_owned(),
                target_memory_id: target_id.to_owned(),
                kind: rel.kind.clone(),
                origin: "confirmed",
                confidence: 1.0,
                explanation,
                signals: vec!["explicit_link".to_owned()],
            });
        }
    }

    let confirmed_count = confirmed_edges.len();
    if !include_inferred || documents.len() < 2 {
        return DiscoverySummary {
            edges: confirmed_edges,
            confirmed_count,
            inferred_count: 0,
            semantic_embeddings_used: false,
            bounded: false,
        };
    }

    // 2. Precompute per-node metadata once so discovery stays fast and bounded.
    let node_cap = documents.len().min(MAX_DISCOVERY_NODES);
    let mut bounded = documents.len() > MAX_DISCOVERY_NODES;
    let slice = &documents[..node_cap];

    struct NodeFeatures<'a> {
        id: &'a str,
        project: Option<&'a str>,
        knowledge_type: &'a str,
        tags: BTreeSet<String>,
        features: BTreeSet<String>,
        terms: BTreeSet<String>,
        vector: Option<&'a [f32]>,
    }

    let mut semantic_embeddings_used = false;
    let nodes: Vec<NodeFeatures<'_>> = slice
        .iter()
        .map(|doc| {
            let base = &doc.metadata.base;
            let vector = embeddings.get(&base.memory_id).map(Vec::as_slice);
            if vector.is_some() {
                semantic_embeddings_used = true;
            }
            NodeFeatures {
                id: base.memory_id.as_str(),
                project: base.project_id.as_deref(),
                knowledge_type: doc.metadata.knowledge_type.as_str(),
                tags: clean_tags(&base.tags),
                features: base
                    .feature_ids
                    .iter()
                    .map(|f| f.trim().to_ascii_lowercase())
                    .filter(|f| !f.is_empty())
                    .collect(),
                terms: topic_terms(&base.title, &base.summary),
                vector,
            }
        })
        .collect();

    // 3. Score candidate pairs with strict project isolation and explainability.
    let mut candidates: Vec<DiscoveredEdge> = Vec::new();
    for i in 0..nodes.len() {
        for j in (i + 1)..nodes.len() {
            let a = &nodes[i];
            let b = &nodes[j];
            if a.id == b.id {
                continue;
            }
            // Strict project isolation: never infer links across two distinct projects.
            if let (Some(pa), Some(pb)) = (a.project, b.project) {
                if pa != pb {
                    continue;
                }
            }
            let (p0, p1) = canonical_pair(a.id, b.id);
            if confirmed_pairs.contains(&(p0.to_owned(), p1.to_owned())) {
                continue;
            }

            let mut signals: Vec<String> = Vec::new();
            let mut reasons: Vec<String> = Vec::new();
            let mut score = 0.0f64;
            let mut embedding_hit = false;

            if let (Some(va), Some(vb)) = (a.vector, b.vector) {
                if let Some(sim) = cosine_similarity(va, vb) {
                    if sim >= EMBEDDING_MIN_SIMILARITY {
                        embedding_hit = true;
                        score = score.max(sim);
                        signals.push(format!("embedding:{:.2}", sim));
                        reasons.push(format!("Local embedding similarity {:.2}", sim));
                    }
                }
            }

            let shared_tags: Vec<&String> = a.tags.intersection(&b.tags).collect();
            if !shared_tags.is_empty() {
                let tag_boost = (0.30 + 0.14 * shared_tags.len().min(3) as f64).min(0.72);
                score = if embedding_hit {
                    (score + 0.08).min(0.99)
                } else {
                    score.max(tag_boost)
                };
                let joined: Vec<&str> = shared_tags.iter().take(4).map(|s| s.as_str()).collect();
                signals.push(format!("shared_tags:{}", joined.join(",")));
                reasons.push(format!("shared tags: {}", joined.join(", ")));
            }

            let shared_features: Vec<&String> = a.features.intersection(&b.features).collect();
            if !shared_features.is_empty() {
                let feat_boost = (0.45 + 0.12 * shared_features.len().min(3) as f64).min(0.80);
                score = score.max(feat_boost);
                let joined: Vec<&str> =
                    shared_features.iter().take(3).map(|s| s.as_str()).collect();
                signals.push(format!("shared_features:{}", joined.join(",")));
                reasons.push(format!("shared features: {}", joined.join(", ")));
            }

            let shared_terms: Vec<&String> = a.terms.intersection(&b.terms).collect();
            if shared_terms.len() >= 2 {
                let term_boost = (0.34 + 0.08 * shared_terms.len().min(4) as f64).min(0.68);
                score = score.max(term_boost);
                let joined: Vec<&str> = shared_terms.iter().take(4).map(|s| s.as_str()).collect();
                signals.push(format!("shared_terms:{}", joined.join(",")));
                reasons.push(format!("shared topic terms: {}", joined.join(", ")));
            }

            if score >= 0.34 {
                if let Some(affinity) = complementary_types(a.knowledge_type, b.knowledge_type) {
                    score = (score + 0.12).min(0.95);
                    signals.push(format!("type_affinity:{affinity}"));
                    reasons.push(format!(
                        "complementary types ({} / {})",
                        a.knowledge_type, b.knowledge_type
                    ));
                }
            }

            if score < METADATA_MIN_CONFIDENCE || signals.is_empty() {
                continue;
            }

            let kind = if embedding_hit {
                "semantic_similarity"
            } else if !shared_tags.is_empty() || !shared_features.is_empty() {
                "shared_metadata"
            } else {
                "topic_related"
            };

            candidates.push(DiscoveredEdge {
                source_memory_id: p0.to_owned(),
                target_memory_id: p1.to_owned(),
                kind: kind.to_owned(),
                origin: "inferred",
                confidence: round3(score),
                explanation: reasons.join("; "),
                signals,
            });
        }
    }

    // 4. Deterministic ranking + per-node and global edge bounds.
    candidates.sort_by(|a, b| {
        b.confidence
            .total_cmp(&a.confidence)
            .then_with(|| a.source_memory_id.cmp(&b.source_memory_id))
            .then_with(|| a.target_memory_id.cmp(&b.target_memory_id))
    });

    let mut per_node: BTreeMap<String, usize> = BTreeMap::new();
    let mut inferred_edges: Vec<DiscoveredEdge> = Vec::new();
    for edge in candidates {
        if inferred_edges.len() >= MAX_TOTAL_INFERRED_EDGES {
            bounded = true;
            break;
        }
        let src_deg = *per_node.get(&edge.source_memory_id).unwrap_or(&0);
        let dst_deg = *per_node.get(&edge.target_memory_id).unwrap_or(&0);
        if src_deg >= MAX_INFERRED_PER_NODE || dst_deg >= MAX_INFERRED_PER_NODE {
            bounded = true;
            continue;
        }
        *per_node.entry(edge.source_memory_id.clone()).or_insert(0) += 1;
        *per_node.entry(edge.target_memory_id.clone()).or_insert(0) += 1;
        inferred_edges.push(edge);
    }

    let inferred_count = inferred_edges.len();
    let mut edges = confirmed_edges;
    edges.extend(inferred_edges);

    DiscoverySummary {
        edges,
        confirmed_count,
        inferred_count,
        semantic_embeddings_used,
        bounded,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    use ma_storage::personal::{Evidence, Metadata};
    use ma_storage::{Frontmatter, Lifecycle, Provenance, Relationship, Scope};

    fn make_doc(
        id: &str,
        project: Option<&str>,
        title: &str,
        summary: &str,
        knowledge_type: &str,
        tags: &[&str],
        relationships: Vec<Relationship>,
    ) -> Document {
        let base = Frontmatter {
            schema_version: 2,
            memory_id: id.to_owned(),
            workspace_id: "ws-1".to_owned(),
            project_id: project.map(str::to_owned),
            scope: if project.is_some() {
                Scope::Project
            } else {
                Scope::Workspace
            },
            lifecycle: Lifecycle::Active,
            title: title.to_owned(),
            summary: summary.to_owned(),
            tags: tags.iter().map(|s| (*s).to_owned()).collect(),
            feature_ids: Vec::new(),
            importance: "medium".to_owned(),
            confidence: 0.8,
            origin: "human".to_owned(),
            created_at: "2026-12-28T00:00:00Z".to_owned(),
            updated_at: "2026-12-28T00:00:00Z".to_owned(),
            revision: 1,
            previous_hash: None,
            content_hash: "a".repeat(64),
            hash_algorithm: "sha256".to_owned(),
            provenance: Provenance {
                proposal_id: "prop-1".to_owned(),
                decided_by: "user-1".to_owned(),
                decided_at: "2026-12-28T00:00:00Z".to_owned(),
                source_session_ref: None,
                source_refs: Vec::new(),
            },
            relationships,
            embedding_ref: None,
        };
        Document {
            metadata: Metadata {
                base,
                knowledge_type: knowledge_type.to_owned(),
                evidence: Evidence::UserConfirmed,
                owner_kind: "user".to_owned(),
                owner_id: "user-1".to_owned(),
                visibility: "private".to_owned(),
                team_id: None,
                origin_team_id: None,
            },
            content: summary.to_owned(),
        }
    }

    #[test]
    fn ma_daily_06_deduplication_stale_edges_isolation_and_explainability() {
        let m1 = make_doc(
            "m-1",
            Some("proj-a"),
            "FTS5 recovery design",
            "Auto initialize FTS5 overlay on repository provisioning.",
            "decision",
            &["fts5", "storage", "source:opencode"],
            vec![
                // Valid confirmed link to m-2.
                Relationship {
                    target_memory_id: "m-2".to_owned(),
                    kind: "related_to".to_owned(),
                    note: Some("Directly governed".to_owned()),
                },
                // Stale link pointing to archived/missing memory -> must be dropped.
                Relationship {
                    target_memory_id: "m-archived-gone".to_owned(),
                    kind: "depends_on".to_owned(),
                    note: None,
                },
            ],
        );
        let m2 = make_doc(
            "m-2",
            Some("proj-a"),
            "FTS5 storage schema",
            "Derived FTS5 index stays rebuildable from Markdown.",
            "constraint",
            &["fts5", "storage"],
            vec![],
        );
        let m3 = make_doc(
            "m-3",
            Some("proj-a"),
            "Background FTS5 worker",
            "Bounded background recovery heals stale search overlays.",
            "solution",
            &["fts5", "storage"],
            vec![],
        );
        // Distinct project with identical tags and identical embeddings -> MUST stay isolated.
        let m_other_proj = make_doc(
            "m-other",
            Some("proj-b"),
            "FTS5 recovery design",
            "Auto initialize FTS5 overlay on repository provisioning.",
            "decision",
            &["fts5", "storage"],
            vec![],
        );

        let mut embeddings = HashMap::new();
        embeddings.insert("m-1".to_owned(), vec![1.0, 0.0, 0.0]);
        embeddings.insert("m-2".to_owned(), vec![0.99, 0.1, 0.0]);
        embeddings.insert("m-3".to_owned(), vec![0.96, 0.25, 0.0]);
        embeddings.insert("m-other".to_owned(), vec![1.0, 0.0, 0.0]);

        let summary = discover_relationships(&[m1, m2, m3, m_other_proj], &embeddings, true);
        assert_eq!(summary.confirmed_count, 1);
        assert!(summary.semantic_embeddings_used);

        // Stale link to m-archived-gone is dropped.
        assert!(summary
            .edges
            .iter()
            .all(|e| e.target_memory_id != "m-archived-gone"));

        // Confirmed link (m-1 -> m-2) is NOT duplicated by an inferred edge.
        let m1_m2_edges: Vec<&DiscoveredEdge> = summary
            .edges
            .iter()
            .filter(|e| {
                (e.source_memory_id == "m-1" && e.target_memory_id == "m-2")
                    || (e.source_memory_id == "m-2" && e.target_memory_id == "m-1")
            })
            .collect();
        assert_eq!(m1_m2_edges.len(), 1);
        assert_eq!(m1_m2_edges[0].origin, "confirmed");

        // Project isolation: zero edges touch m-other.
        assert!(summary
            .edges
            .iter()
            .all(|e| e.source_memory_id != "m-other" && e.target_memory_id != "m-other"));

        // Inferred edges exist between m-1/m-3 and m-2/m-3 with clear explanations and signals.
        let inferred: Vec<&DiscoveredEdge> = summary
            .edges
            .iter()
            .filter(|e| e.origin == "inferred")
            .collect();
        assert_eq!(inferred.len(), 2);
        for edge in inferred {
            assert_eq!(edge.kind, "semantic_similarity");
            assert!(edge.confidence >= EMBEDDING_MIN_SIMILARITY);
            assert!(edge.explanation.contains("Local embedding similarity"));
            assert!(!edge.signals.is_empty());
        }
    }

    #[test]
    fn ma_daily_06_graph_discovery_is_bounded_and_fast() {
        let mut docs = Vec::new();
        let mut embeddings = HashMap::new();
        for i in 0..120 {
            let id = format!("m-{i:03}");
            docs.push(make_doc(
                &id,
                Some("proj-perf"),
                &format!("Architecture decision {i}"),
                "Shared storage retrieval vector indexing pattern.",
                "decision",
                &["storage", "indexing"],
                vec![],
            ));
            embeddings.insert(id, vec![0.9, 0.4, (i as f32) * 0.001]);
        }

        let started = Instant::now();
        let summary = discover_relationships(&docs, &embeddings, true);
        let elapsed = started.elapsed();

        assert!(
            elapsed.as_millis() < 500,
            "discovery for 120 nodes took {}ms",
            elapsed.as_millis()
        );
        assert!(summary.inferred_count <= MAX_TOTAL_INFERRED_EDGES);
        assert!(summary.bounded);

        let mut degrees: HashMap<&str, usize> = HashMap::new();
        for edge in summary.edges.iter().filter(|e| e.origin == "inferred") {
            *degrees.entry(edge.source_memory_id.as_str()).or_insert(0) += 1;
            *degrees.entry(edge.target_memory_id.as_str()).or_insert(0) += 1;
        }
        assert!(degrees.values().all(|&deg| deg <= MAX_INFERRED_PER_NODE));
    }
}
