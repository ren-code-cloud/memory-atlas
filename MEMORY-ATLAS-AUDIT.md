# Memory Atlas product and engineering audit

16 December 2026 · Local workspace snapshot · Storage direction, Rust foundation and current TypeScript runtime

## Current decision as of 16 December 2026

The [human review and MA-ORG-09 plan](docs/reports/MAORG08-REVIEW-AND-MAORG09-PLAN.md) changes the sequence recommended in the first audit. **MA-ORG-09 is the proposed next milestone. Implementation remains frozen.** Ten MA-ORG-07 decisions were approved subject to their recorded conditions. D-05 and D-07 still require revision and explicit human approval. Completing the design review grants no implementation authorization.

The [MA-ORG-08 proposal](docs/backend/MEMORY-ATLAS-MAORG08-TRUSTED-CONSTRUCTION-BOUNDARY-ARCHITECTURE.md) would expose a public VerifiedDecision::from_recovered_op. Any downstream caller could supply invented fields. The current [settlement code](core/crates/ma-storage/src/settlement.rs#L571) reconstructs decisions in decision_from_op. The proposed public API is a design finding.

MA-ORG-09 should first evaluate moving recovery inside ma-identity, where trusted construction stays private. Document how recovery independently verifies durable approval evidence after a crash, including tampering and replays. Check crate dependencies, all construction sites and test-only build exposure. Specify negative compile and runtime tests, reconcile the decision history through a dated addendum and return D-05 and D-07 for review. This audit does not complete that milestone.

The [Storage Architecture and Multi-Tenant Roadmap](docs/backend/MEMORY-ATLAS-STORAGE-ARCHITECTURE-AND-MULTI-TENANT-ROADMAP.md) governs the target architecture and supersedes the earlier integration-first recommendation. MCP remains the primary AI interface. Agent-originated persistent writes require explicit human approval, including when interrupted work resumes.

## Repository ownership and retrieval

Each user owns one personal repository. Each organization owns one organization repository. Teams are scopes inside that repository. The deployment-wide SQLite accounts database controls identities, memberships, integration ownership and grants. Each repository has a paired operational database.

| Organization context | Eligible memories |
|---|---|
| Active team selected | That team's private memories, policy-permitted organization memories and explicit grants to that team |
| No active team | Organization-visible memories only |
| Accounts database unavailable | Deny access, even if cached grants or vector results exist |

Rust checks authoritative permissions before reading Markdown content for each candidate. Revoked access must disappear on the next check, including counts, scores, snippets, graph edges and context. Similarity can suggest related work. Only explicit links establish relationships.

## Storage decision for cloud and self-hosted deployments

**Markdown is the sole source of truth for memory content. LanceDB provides rebuildable vector search. Remove PostgreSQL and pgvector completely from the target product.** The existing API still depends on both. The test results below describe that legacy path.

| Component | Responsibility | Evidence and current state |
|---|---|---|
| Markdown | One file per approved memory. Body contains the knowledge. Frontmatter carries stable IDs, scope, lifecycle, provenance, relationships and hash. | [Rust storage crate](core/crates/ma-storage/src/lib.rs) implements file access, a writer lock, scanning and recovery. External edits require reconciliation. |
| SQLite | Existing design for operational state including approvals, audit, identity, registry and index jobs. Preserve this state alongside the files during backup. | [Storage design](docs/backend/MEMORY-ATLAS-P7B-STORAGE-ARCHITECTURE-AND-MIGRATION-DESIGN.md) and [foundation report](docs/reports/P8-COMPLETION-REPORT.md). No second authoritative copy of memory content. |
| LanceDB | Derived embeddings and search candidates. Python generates embeddings. Rust checks each result against current authorized Markdown and settled state. | [Proof of concept](docs/reports/P7D-LANCEDB-PROOF-OF-CONCEPT.md) and [synthetic benchmark](docs/reports/P8-ANN-50000-BENCHMARK.md). Production integration and real relevance remain open. |
| Rust API | One writer per repository. IDE, MCP, SDK and web clients use the same API. Cloud must route writes to that owner. | [Server manifest](core/crates/ma-server/Cargo.toml) still depends on ma-persistence. The storage crate is separate. |

## Implementation order from the roadmap

Follow [MA-ORG-05 dependencies](docs/reports/MAORG05-IMPLEMENTATION-DEPENDENCY-MAP.md) and the revised identity design. The following groups summarize section 12 of the roadmap.

1. Complete documentation-only MA-ORG-09, obtain approval for D-05 and D-07, then obtain separate implementation authorization.
2. Establish the accounts database, trusted human and agent identities, organizations, teams, memberships and invitations.
3. Register repositories, scope Markdown paths, extend repository SQLite schemas and add tenant metadata to LanceDB.
4. Enforce active-context retrieval and access rechecks, authoritative grants and revocation, then close approval gaps.
5. Integrate storage into the application server and run multi-tenant threat tests and operational drills.

## Recommended checks for eventual server integration and cutover

These checks apply after the prerequisites above. Outstanding evidence includes the HNSW zero-recall outlier, Windows locking and recovery, power interruption and coordinated restore. Restore accounts, registry mappings, Markdown and matching operational databases together. Rebuild and verify derived indexes.

1. Connect the Rust API to ma-storage. Demonstrate approval, atomic file creation, restart, retry without duplicates, read and archive. Prevent concurrent writers. Verify edits cannot silently bypass review.
2. Consume settled index jobs. Upsert by stable ID and content hash with a model version. Exclude unauthorized candidates before ranking and recheck returned IDs against current files and permissions. During indexing outages allow saves and scoped keyword lookup. Test deletion, supersession, model change and full rebuild from a clean index.
3. Inventory legacy data before cutover. For existing installations rehearse a read-only export to a separate repository. Preserve IDs, source links, decisions, relationships and timestamps. Compare counts and content hashes, reconcile rejected records and test rollback. The [operational recovery proposal](docs/reports/MAORG07-MIGRATION-AND-RECOVERY-DECISIONS.md) covers SQLite recovery only.
4. Freeze legacy writes for final export, validate the new repository and switch all clients together. Retire PostgreSQL adapters, pgvector queries, dependencies, Compose services, environment settings and old test fixtures. Keep backups outside the product. Verify a fresh install, restore, search and IDE approval with no PostgreSQL service or connection URL.
5. Run the same contract suite against self-hosted and managed instances. Verify separate tenant repositories, isolated index access and a restore that never resurrects deleted memories.

## Findings in the current runtime

| Priority | Evidence and impact | Release check |
|---|---|---|
| Cloud blocker | server/src/api/runtimeConfig.ts requires a token off loopback. server/src/api/httpServer.ts:132,746 compares one shared token. The project/global distinction in migration 0004 is insufficient to establish who owns a memory. | Derive user and workspace from authenticated membership. Enforce it on reads, writes, vector and keyword candidates, source links, graphs, feedback and jobs. Two workspaces with identical text must never see each other's results, counts or IDs. |
| Cloud blocker | httpServer.ts:425 accepts a caller's human origin claim on direct creation. This field alone cannot prove a person approved an agent suggestion. | Separate interactive user and agent permissions. Agents may propose. Require a trusted user action bound to workspace, proposal version and exact text. Verify edits invalidate approval and retries create one record. |
| Pilot blocker | server/src/native-plugin/main.ts:860,1060 uses a null project on one proposal path and omits the project during automatic lookup. atlasDeliverySource.ts:39–62 sends the prompt to the configured API. memoryEmbeddingRepository.ts:80 only adds the project predicate when supplied. This risks unrelated project context. | Bind the repository to an authorized project at setup. If unresolved, ask for a project or skip automatic lookup. Test two repositories with conflicting decisions and the same query. Make personal cross-project reuse opt-in. |
| Pilot blocker | The same plugin call includes history and disables applicability. contextCompilationService.ts:236–248 admits superseded, archived and invalidated candidates when history is enabled. Labels exist, but old results can compete for candidate slots. Four context API assertions also failed independently. | Default to active-only suggestions. Offer history on explicit request. Trace annotation inputs and metadata with the Zephyr fixture. Test enabled, disabled and provider-down states independently. Keep ordinary retrieval usable during outages. |
| Deployment gap | docker-compose.yml runs PostgreSQL alone and publishes its port without a loopback restriction. server/src/api/main.ts defaults extraction to mock and validates a fixed 768-dimensional embedding setting. | Package web, Rust API, AI service, persistent repository and disposable index volume. Verify clean install, backup/restore, upgrade and model compatibility. Separate local-only and remote provider profiles. Test local-only mode with outbound connections blocked. |
| Integration gap | OpenCode and capture wrappers exist. No standalone MCP server or published SDK implementation was identified. contracts/route-coverage.md records partial contract coverage. | Choose one runtime per endpoint. Use existing HTTP contracts as the compatibility reference while switching to Rust. Test the same save and recall cases through HTTP, SDK, MCP and plugin. |

## First end-to-end experience

1. **Remember this** saves user-selected text after showing the destination, editable summary and source. Offer the same action from the IDE and web. An AI-detected lesson remains a draft until reviewed. Allow dismiss and defer. Never require a complete session upload.
2. **Recall** uses a short task description and the selected project. Show what will leave the device before enabling cloud analysis. Exclude secrets and private files before transmission. Treat retention of prompts, drafts, logs and embeddings separately from approved memories.
3. **Suggest** a maximum of three active memories after authorized hybrid search, deduplication and relevance checks. Each suggestion shows the source, date and why it matches. Provide use, dismiss and outdated actions. Allow zero suggestions. Treat recalled text as evidence, never executable instructions.
4. **Example** — After a developer approves “Drain queues before maintenance” in project A, “How do we restart workers without losing jobs?” should surface that decision in A. Project B and an unrelated styling question should show nothing. Replacing the decision should remove the old version from normal suggestions.

## Suggested release checks for both hosting modes

- **Self-hosted pilot** — Complete the storage cutover checks above. Fix project binding and context tests. Demonstrate manual save, AI proposal, decline, approval, restart, paraphrased recall and supersession in real OpenCode with a local model.
- **Distribution** — Ship reproducible self-hosting and a typed TypeScript client built from verified contracts. Expose search, get, propose and feedback through MCP. Keep proactive task detection and review UI in the plugin. Use the same SDK against either configured API base URL.
- **Cloud milestone** — Verify per-user sign-in, scoped revocable client credentials, tenant isolation tests, workspace-specific model and retention policies, deletion including derived data, usage limits and restore drills. Start with private memories. Make team sharing explicit.
- **Quality gate** — Label real tasks with expected memories and no-match examples. Track top-three recall, irrelevant suggestion rate, stale suggestions, cross-workspace disclosures, response latency and accepted reuse by model. Require zero unauthorized disclosures. Compare against keyword-only retrieval before adding more ranking stages.

## Verification performed on the legacy stack

Fresh disposable PostgreSQL 17 with pgvector, migrations through 0017, deterministic mock providers. Retrieval passed with Recall@5 of 9/9 ranked queries. Hybrid search API passed. Context delivery passed 30 checks, task approvals 91, native plugin 13 and simulated OpenCode memory flow passed.

server/scripts/verify-context-api.ts failed four checks covering applicability annotations, rendered analysis labels, evaluated metadata and provider-failure fallback. The fallback returned HTTP 200 with skipped instead of unavailable. Root cause remains open. These failures do not establish that basic retrieval failed.

No live IDE approval session, real-model relevance benchmark, production cloud deployment, full suite or Rust/Python parity verification was performed. Temporary test services were stopped. No application code was changed.
