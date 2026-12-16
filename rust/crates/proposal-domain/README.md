# Proposal domain integration seam (Step 6B)

This crate contains pure proposal transitions and the trusted approval boundary
types. The persistence trait is a port only: this crate has no PostgreSQL
adapter, SQL, migration runner, or production identity verifier. A decision plan
is an intent and is not evidence of committed settlement.

## Intended placement

The repository target layout in `AGENTS.md` and `docs/project-structure.md/Project_Structure.md`
places the Rust authority under `core/`. The Rust standards group code by
feature: proposal service/domain-facing orchestration and repository port under
`core/src/modules/proposals/`, SQLx implementation in that feature's
`repository.rs`, transaction coordination in the repository/application
service boundary, and real-PostgreSQL tests under `core/tests/`. The present
checkout instead has only `rust/crates/proposal-domain`; it has no `core/`
workspace or PostgreSQL adapter. No tree-wide move is part of this seam task.

The application's one settlement port accepts a `DecisionPlan`. Its
crate-minted authorization evidence binds proposal ID, immutable version,
content hash, principal reference, audience, presentation ID, challenge ID,
exact action (including revision target where applicable), and idempotency key.
The adapter must coordinate proposal/decision state, canonical memory and
provenance, challenge consumption, idempotency result, and audit evidence in one
transaction. The trait does not prove that an implementation is atomic. There
is no implementation yet. `PersistenceError` gives the adapter stable
categories for conflict, stale version, replay, idempotency mismatch,
authorization, and infrastructure failures.

Canonical memory material remains outside the current `DecisionPlan`: the
domain carries the proposal version reference and hash, not a complete
canonical `Memory` aggregate or its sources. Before implementing settlement,
the application contract must define how the verified proposal payload and
provenance are supplied to a transaction-scoped canonical-memory operation.
Do not derive canonical memory solely from an ID or hash.

## Legacy identity mapping: unresolved

The current TypeScript `candidateId` is validated as a SHA-256 hex string and
computed from `JSON.stringify({ sourceIdentity: externalRef, title, summary,
content, scope, projectId })`. The decision repository and API use that value
as the candidate key; `externalRef` is stored separately. Rust `ProposalId` is
an opaque proposal-lineage identifier, and `ProposalVersion` models an
immutable version. The mapping is unresolved: the same legacy candidate hash
may be a version identity, a lineage alias, or both under a compatibility
projection. It must not be silently treated as a stable lineage ID.

## Canonical content hash: unresolved

Rust `ContentHash::new` validates a 64-character SHA-256-shaped value but does
not calculate it. TypeScript's current `candidateId` formula is not a complete
canonical hash contract: it uses JavaScript `JSON.stringify` and covers only
the listed fields. It does not specify canonical JSON bytes, Unicode
normalization, number representation, field inclusion/versioning, or all
decision-relevant context and provenance. Rust and TypeScript need an agreed,
versioned canonical serialization and hash field set before cross-language
hash equality can be relied on.

## Existing TypeScript contract notes

The legacy application contract centers on `MemoryDecisionRecord` and
`MemoryDecisionRepository` in `server/src/application/ports.ts`. External
proposal registration stores a pending record by `externalRef` and
`candidateId`; presentation is recorded separately; settlement conditionally
transitions the pending proposal by `candidateId` and expected proposal
version. Approval currently coordinates memory persistence and the decision
row through the TypeScript memory repository transaction. The legacy API's
`actor: "human"` and OpenCode question response are compatibility data, not
trusted authentication evidence for the Rust approval boundary.

Those contracts are read-only migration references. This crate does not
change TypeScript behavior, assert persistent-database migration status, or
claim durable Rust settlement or production authentication.
