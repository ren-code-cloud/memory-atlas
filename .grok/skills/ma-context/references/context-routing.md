# Progressive context routing

## Levels

| Level | Content | Soft budget | Always loaded |
|---|---|---|---|
| **L0** | Stable project instructions: `AGENTS.md`, this skill's policy references | 300 to 700 tokens | Yes |
| **L1** | Current state and milestone scope: `docs/agent/CURRENT-STATE.md`, the authorization text, `docs/agent/MILESTONE-INDEX.md` relevant row | 300 to 800 tokens | For any milestone work |
| **L2** | Applicable decisions and specifications: decision registers, architecture records, acceptance criteria | 800 to 2,500 tokens | When the task touches an approved invariant |
| **L3** | Relevant source and tests: targeted files or ranges, focused diffs | 2,000 to 8,000 tokens initially | When implementing or debugging |
| **L4** | Additional dependency investigation and verification: callers, manifests, test output, external docs | Expand as correctness requires | Only when L3 leaves a real question |

These are soft targets measured in estimated tokens. Expand rather than guess.

## Routing examples

| Task type | L1 | L2 | L3 first | L4 only if |
|---|---|---|---|---|
| Authentication | Current scope | MA-IMP-03A register, security policy, 03B-R2 completion | `ma-identity/src/password.rs`, `ma-accounts/src/{password,store}.rs`, their tests | Cross-crate caller or runtime behavior is unclear |
| Accounts and database migrations | Current scope | MA-IMP-01 accounts schema, AUTH-01 decisions | `ma-accounts/src/{schema,migrations,store}.rs` | Schema compatibility or prior data is in question |
| Repository storage | Current scope | MA-IMP-00R1 storage decisions, 02R2 index architecture | `ma-storage/src/{operational,markdown,settlement}.rs` | Foreign keys, crash recovery or query plans need proof |
| Settlement and recovery | Current scope | 00R1 trusted settlement, 02R1 recovery state machine | `settlement.rs`, related legacy tests | A recovery state path is disputed |
| Indexing and LanceDB | Current scope | 02R2 index eligibility architecture | `settlement.rs` indexing sections, IDX tests | The vector adapter itself is in scope |
| Future AI intelligence | Current scope | 00R1 memory decisions, AI-01 to AI-15 index | `ai/src` and contracts only if authorized | Provider behavior must be inspected |
| MCP and SDK | Current scope | 00R1 decision register index, contracts | `contracts/`, server transport | Protocol detail is missing |
| Corrective revision | Current scope | Parent milestone completion report and matrix | Exactly the files named by the findings | A finding's premise needs retesting |
| Documentation-only | Current scope | The documents being edited | The document set | Never |

## Freshness

Before trusting a state document, check its recorded date and source references. If it may be stale, verify against the current workspace and say so.

## Missing evidence

If a mandatory authorization or architecture document is unavailable, stop loading and report the exact missing dependency. Do not substitute a guess or an old milestone document.
