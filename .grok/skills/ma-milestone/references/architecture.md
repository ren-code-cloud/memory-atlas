# Architecture invariants

Authoritative decisions live in `docs/implementation/` and `docs/reports/`. This file is a compact working index, not a replacement.

## Product architecture

- Markdown is canonical for memories and knowledge. SQLite is not a second canonical memory store.
- SQLite holds deployment-level accounts and per-repository operational metadata.
- LanceDB is derived and rebuildable. No memory may exist only in the vector index.
- Rust owns trusted identity, authentication, authorization, storage and the core engine.
- Python owns AI inference and embeddings.
- MCP is the primary assistant integration. SDKs and IDE plugins are additional surfaces.
- PostgreSQL and pgvector are legacy. Retire them only through the approved controlled migration. Never add new dependencies on them.

## Crate ownership and dependency direction

| Crate | Owns | May depend on |
|---|---|---|
| `ma-domain` | Pure domain planning and value types | Nothing internal |
| `ma-accounts` | Accounts SQLite foundation, password primitives, email normalization | Nothing internal |
| `ma-identity` | Trusted identity construction, deployment-bound password authority | `ma-domain`, `ma-accounts` |
| `ma-storage` | Repository storage, settlement, indexing | `ma-domain`, `ma-identity` (and `ma-accounts` only when needed) |
| `ma-application` | Application services | Domain-level contracts |
| `ma-persistence` | Persistence adapters | `ma-application` |
| `ma-server` | Transport and composition | Application, persistence |

The graph is acyclic. No `ma-ledger` crate exists.

## Trusted construction

- `HumanPrincipal`, `AgentPrincipal`, `AuthorizationEvidence`, `VerifiedDecision` and `RecoveryProof` are constructed only inside `ma-identity`.
- Fields are private. There is no public constructor, no caller-supplied verifier and no deserialization into a trusted type.
- Human and agent principals have no conversion in either direction.
- Password verification yields authentication evidence, not approval authority.
- Credentials are opaque capabilities with private origins. Callers cannot forge PHC material.

## Storage and recovery guarantees

- Accounts identity, schema version and structure are verified before use.
- One exclusive accounts writer lock per deployment root.
- Mandatory audit shares the protected mutation's transaction.
- Settlement requires a committed verified decision. Recovery without trusted proof remains unresolved.
- Index eligibility is gated on registry activation, lifecycle, matching hashes and committed settlement.
- Ineligible indexing never reaches the sink and never rewrites authoritative records.

## Implemented versus planned

Implemented: the MA-IMP-00 to 03B foundation, including accounts extraction, password authentication foundations and the R1/R2 corrections.

Planned, not implemented: MA-IMP-03C sessions and transport, MA-IMP-03D integration credentials, MA-IMP-05A repository foundation, MA-IMP-04 durable approval evidence, and the MVP-01 to MVP-06 memory product. MA-INTEL-03 remains a proposal.

## Sources

- `docs/implementation/MA-IMP-00R1-APPROVED-DECISION-REGISTER.md`
- `docs/implementation/MA-IMP-03A-APPROVED-DECISION-REGISTER.md`
- `docs/implementation/MA-IMP-03B-R2-COMPLETION-REPORT.md`
- `docs/agent/DECISION-INDEX.md`
