# P6 core contract specification

This document defines the standardized internal contracts that every Memory Atlas platform adapter must use. It covers design only. No code implements these contracts yet, except where an existing Rust type is named as the source shape.

Conventions for all contracts:

- Wire format is JSON with camelCase field names. This matches `contracts/core.openapi.yaml` and `contracts/ai.openapi.yaml`.
- Every request and response carries `schemaVersion` with integer value `1` at introduction.
- Additive fields are a minor change. Removing a field, renaming a field, or changing a meaning is a major change and needs a new `schemaVersion`.
- Identity fields come from the authenticated transport context. A request body field that repeats an identity must match the transport value or the request fails. This rule mirrors the Rust rejection of body-claimed principal at `core/crates/ma-domain/src/approval.rs:191-193`.
- Unknown fields are rejected on write requests. Read responses may gain fields over time.
- Timestamps are RFC 3339 UTC strings set by the server. Clients never set them.
- Identifiers are opaque strings, 1 to 128 ASCII graphic characters. This matches `is_opaque_identifier` at `core/crates/ma-domain/src/identity.rs:99-101`.

## 1. Integration identity

Purpose. Name the registered client application that connects to Memory Atlas. One user can register several integrations at once, for example an OpenCode plugin and a Claude Code MCP client.

| Field | Required | Rule |
|---|---|---|
| `integrationId` | Yes | Server-issued at registration. Stable for the life of the registration |
| `platform` | Yes | One of `opencode`, `claude-code`, `cursor`, `windsurf`, `mcp-generic`, or a future registered value |
| `displayName` | Yes | Human readable label for admin screens |
| `scopes` | Yes | Subset of `context:read`, `memory:search`, `proposal:create`, `proposal:status`. No scope grants approval. `admin:manage` is an account role held by a user, not an integration scope. It never appears in this list |
| `ownerUserId` | Yes | Account user the integration was registered for. Set by the administrator at registration, never self-assigned by the client. This binding is the proposer identity used by the section 10 self-approval check |
| `status` | Yes | `active`, `suspended`, or `revoked`, set by an administrator |
| `createdAt` | Yes | Server set |

Validation. `scopes` must be non-empty for an active integration. A revoked integration authenticates as nothing. Registration is an administrator operation over REST, never a self-service MCP call.

Authorization. Only a user with `admin:manage` scope on the owning account creates or revokes an integration. The integration itself cannot change its scopes.

Response. The integration record plus no credential material. Credentials are issued once at registration and referenced by `integrationId` after that.

Errors. `integration_not_found`, `integration_revoked`, `scope_not_granted`.

Source shape today. None. The current shared bearer token has no integration identity. This contract is new.

## 2. User identity

Purpose. Name the human principal who owns memories and the only actor class that can approve a proposal.

| Field | Required | Rule |
|---|---|---|
| `userId` | Yes | Server-issued opaque identifier |
| `principalId` | Yes | The verified principal identifier used by the Rust approval boundary. Maps to `PrincipalId` at `core/crates/ma-domain/src/identity.rs:69` |
| `displayName` | Optional | Human readable label |
| `status` | Yes | `active` or `disabled` |

Validation. `principalId` is minted only by a trusted verifier adapter. No request body can set it. This matches the fail-closed verifier rule at `core/crates/ma-domain/src/approval.rs:187-196`.

Authorization. A user record is created by account administration, outside agent reach. Agents receive only the `userId` bound to their integration credential.

Errors. `user_not_found`, `user_disabled`, `principal_unverified`.

Source shape today. `PrincipalId` exists in Rust. No user record exists in contracts today.

## 3. Workspace context

Purpose. Group one user's projects and memories. A workspace is the tenancy boundary for retrieval and proposal scope. No contract in the current code has a workspace field. This contract is new.

| Field | Required | Rule |
|---|---|---|
| `workspaceId` | Yes | Server-issued opaque identifier |
| `ownerUserId` | Yes | Must equal the authenticated user. Mismatch fails closed |
| `name` | Yes | 1 to 200 characters |
| `status` | Yes | `active` or `archived` |

Validation. Every memory, proposal, and session belongs to exactly one workspace. Retrieval never crosses a workspace boundary unless a future explicit share grant exists. No such grant is defined in P6.

Authorization. Workspace reads and writes require the caller's user to own the workspace. Integration scopes then narrow which operations are allowed inside it.

Errors. `workspace_not_found`, `workspace_access_denied`, `workspace_archived`.

## 4. Project context

Purpose. Scope memories and sessions inside a workspace. Projects exist today with a nullable link from memory.

| Field | Required | Rule |
|---|---|---|
| `projectId` | Yes | Server-issued. Client-supplied project IDs in the legacy contract (`core.openapi.yaml:1077-1086`) are deprecated by this contract |
| `workspaceId` | Yes | Owning workspace. Immutable after creation |
| `name` | Yes | 1 to 200 characters |
| `status` | Yes | `active` or `archived` |

Validation. A proposal or retrieval request that names a project outside the caller's workspace fails with `project_access_denied`. A request with no project is valid only for workspace-scoped retrieval where the tool allows it.

Errors. `project_not_found`, `project_access_denied`, `project_archived`.

## 5. Session context

Purpose. Bind one agent conversation to one user, workspace, and optional project. Session context travels with every retrieval and proposal call from that conversation.

| Field | Required | Rule |
|---|---|---|
| `sessionId` | Yes | Memory Atlas session identifier, server-issued |
| `integrationId` | Yes | From transport context, never from the body |
| `userId` | Yes | From transport context, never from the body |
| `workspaceId` | Yes | Bound at session start. Immutable for the session |
| `projectId` | Optional | Bound at session start or by an explicit later bind call. Immutable once bound |
| `platformSessionRef` | Optional | Opaque reference to the host platform session, for example an OpenCode session ID. Never used for authorization |
| `startedAt` | Yes | Server set |

Validation. The server checks that `integrationId`, `userId`, and `workspaceId` agree on every call. A mismatch fails closed. The AI contract already states the matching rule for projectId, that it is not authorization and not model-controlled input (`contracts/ai.openapi.yaml:193-204`). This contract generalizes that rule.

Creation. This section defines the session record shape. The creation transport is defined in `docs/backend/MEMORY-ATLAS-P6D-MCP-REST-INTERFACES.md`. MCP clients bind during the `initialize` exchange. REST clients bind through a session create route. Both paths write the same record.

Authorization. A session belongs to one integration registration. Another integration cannot reuse the `sessionId`, even for the same user. That rule blocks one integration from impersonating another.

Errors. `session_not_found`, `session_context_mismatch`, `session_integration_mismatch`.

## 6. Memory retrieval request

Purpose. Ask for relevant approved memories or compiled context for the current session. Retrieval reads approved canonical memories only. Pending proposals are never returned as memories.

| Field | Required | Rule |
|---|---|---|
| `schemaVersion` | Yes | Integer `1` |
| `sessionId` | Yes | Must resolve under section 5 rules |
| `query` | Yes for search | 1 to 4000 characters after trimming |
| `projectId` | Optional | Must belong to the session workspace |
| `limit` | Optional | Integer 1 to 50, default 10 |
| `includeProvenance` | Optional | Boolean, default false |

Validation. The server derives user, workspace, and integration from the credential and session. Body copies that disagree fail. Empty query text fails for search. Context compilation requests carry a bounded recent-transcript reference instead of free query text, under the same session rules.

Authorization. Requires `memory:search` scope for search and `context:read` scope for context compilation. The server restricts results to approved memories in the session workspace. When a project is bound, results include that project's memories and workspace-scoped approved memories. No cross-user sharing exists in P6.

Response. Section 7.

Errors. `session_context_mismatch`, `scope_not_granted`, `workspace_access_denied`, `invalid_request`.

## 7. Memory retrieval response

Purpose. Return approved memories with enough provenance for the agent to cite, and nothing pending.

| Field | Required | Rule |
|---|---|---|
| `schemaVersion` | Yes | Integer `1` |
| `requestId` | Yes | Server correlation identifier, also present in errors |
| `results` | Yes | Array, possibly empty. Order is relevance order |
| `results[].memoryId` | Yes | Canonical memory identifier |
| `results[].title` | Yes | Memory title |
| `results[].summary` | Optional | Short summary when one exists |
| `results[].content` | Yes | Canonical memory content |
| `results[].projectId` | Optional | Owning project when scoped |
| `results[].provenance` | Optional | Present only when `includeProvenance` was true. Carries source session reference and approval decision reference |
| `results[].score` | Optional | Relevance score. Clients must not treat it as a confidence guarantee |

Validation. Every result passed the workspace and project check on the server. A result that fails the check is dropped before serialization, never returned with a warning flag.

Authorization. Same as section 6. Provenance exposure needs `context:read` or `memory:search` plus the same workspace rights as the memory itself.

Errors. Section 12.

## 8. Memory proposal request

Purpose. Stage a pending proposal. This is the only agent-facing write. It creates no canonical memory.

| Field | Required | Rule |
|---|---|---|
| `schemaVersion` | Yes | Integer `1` |
| `sessionId` | Yes | Section 5 rules apply |
| `idempotencyKey` | Yes | Client-generated key, 1 to 128 ASCII graphic characters. Maps to `IdempotencyKey` at `identity.rs:68` |
| `title` | Yes | 1 to 300 characters |
| `summary` | Yes | 1 to 1000 characters |
| `content` | Yes | 1 to 20000 characters |
| `scope` | Yes | One of `project`, `workspace`. `project` requires `projectId`. `workspace` requires `projectId` to be absent. This replaces the legacy enum at `contracts/core.openapi.yaml:953-955`, where `global` meant the same thing `workspace` means here |
| `projectId` | Optional | Must belong to the session workspace. Required when `scope` is `project`, forbidden when `scope` is `workspace` |
| `contentHash` | Yes | Computed by the rule below. Server recomputes and compares |
| `sourceRef` | Optional | Opaque pointer to the originating session turn or artifact. Evidence only, never authority |

Content hash rule. `contentHash` is the lowercase hex SHA-256 of the canonical JSON encoding of the object with exactly the keys `title`, `summary`, `content`, `scope`, `projectId`, and `workspaceId`. The client takes `title`, `summary`, `content`, `scope`, and `projectId` from the request fields above. The client takes `workspaceId` from its bound session context under section 5. Absent `projectId` encodes as `workspace` scope with a null value. Canonical JSON means UTF-8, keys sorted by code point, no insignificant whitespace, `null` for absent optional keys. The legacy candidate hash in the frozen contract uses unstated JSON stringification rules (`rust/crates/proposal-domain/README.md:39-57`). It is algorithm `legacy-candidate-v0` and is not interchangeable with this hash. Responses echo `hashAlgorithm: "p6-canonical-v1"`.

Validation. Title and summary are required. Content is required because the hash binds it. Section 10 requires the presentation to show the full content, so the title and summary alone never suffice for approval. A missing field fails before any record is written. A hash mismatch fails and writes nothing.

Authorization. Requires `proposal:create` scope. The proposing integration cannot approve its own proposal under any scope. Section 10 enforces that rule on the decision path.

Response. Section 9 with status `pending`.

Errors. `invalid_request`, `content_hash_mismatch`, `idempotency_conflict`, `session_context_mismatch`, `scope_not_granted`. An exact retry with the same idempotency key and the same payload returns the existing pending proposal. The same key with a changed payload fails with `idempotency_conflict`. This mirrors `IdempotencyLookup` at `approval.rs:122-126` in ma-domain.

## 9. Proposal status

Purpose. Report a proposal lifecycle state. The state names reuse the Rust kernel at `core/crates/ma-domain/src/proposal.rs:7-13`.

| Field | Value |
|---|---|
| `proposalId` | Proposal lineage identifier. Maps to `ProposalId` at `identity.rs:6` |
| `proposalVersion` | Positive integer. Maps to `ProposalVersion` at `identity.rs:74` |
| `contentHash` | Hash of the current version content, algorithm `p6-canonical-v1` |
| `status` | One of `pending`, `approved`, `rejected`, `deferred`, `superseded` |
| `memoryId` | Present only when `status` is `approved` and settlement committed |
| `decidedBy` | Principal identifier of the human decider. Present only after a decision. Never an integration ID |
| `decidedAt` | Server timestamp. Present only after a decision |
| `presented` | Boolean. True only after a verified human presentation of this exact version |
| `expiresAt` | Server timestamp for pending expiry |

Validation. `approved` without `memoryId` is an invalid state and must never be serialized. Settlement writes the memory and the status in one transaction, so clients never observe that pair split.

Authorization. The proposing integration may read status for its own proposals with `proposal:status` scope. A different integration may not read the status in P6. Section 3 defines no share grant, so cross-integration reads fail as `proposal_not_found`. Another user's proposals are invisible, including their existence.

Errors. `proposal_not_found`, `scope_not_granted`.

## 10. Approval decision

Purpose. Record one explicit human decision on one exact proposal version. This contract is for the human approval channel only. MCP tools exposed to agents do not carry this contract. Section 10 is consumed by a local trusted adapter that already verified the human.

| Field | Required | Rule |
|---|---|---|
| `schemaVersion` | Yes | Integer `1` |
| `proposalId` | Yes | Exact lineage |
| `proposalVersion` | Yes | Exact version the human saw |
| `contentHash` | Yes | Hash of the content the human saw. Server recomputes |
| `action` | Yes | One of `approve`, `reject`, `defer`, `revise` |
| `principalId` | Yes | From the trusted verifier. Never from a request body |
| `presentationId` | Yes | Durable record of the presentation. Maps to `PresentationId` at `identity.rs:70` |
| `challengeId` | Yes | One-use challenge bound to principal, action, audience, and proposal version. Maps to `ChallengeId` at `identity.rs:71` |
| `audience` | Yes | Identifies the approval service endpoint. Must match the configured audience |
| `idempotencyKey` | Yes | One key per decision attempt. Exact retries return the stored outcome |
| `revision` | Required when action is `revise` | New title, summary, and content, plus the new content hash. A revision never approves. It creates a new pending version |

Validation. The check order follows `TrustedApprovalBoundary::authorize` at `approval.rs:176-274`. Verifier present, then credential verification, then audience, then idempotency lookup, then presentation and challenge presence, then challenge status and expiry, then the full binding match. Stale version, hash mismatch, and non-pending state fail with the section 12 codes. The proposing integration's principal can never appear as `principalId` for its own proposal. An agent identity in the verifier result fails the decision.

Custom text rule. Free text from the human is revision guidance unless the trusted adapter maps an exact, pre-defined option label to `approve` or `reject`. Unmapped text creates no decision. This is the contract form of the existing native question behavior at `server/src/native-plugin/main.ts:1176-1186`.

Ambiguity rule. Any response that is not an exact mapped option is not a decision. No default action exists.

Authorization. `principalId` must hold approval rights for the workspace. Approval rights come from account administration, not from integration scopes. No integration scope implies approval rights. Self-approval check uses the section 1 binding. The server compares the decision `principalId` with the `ownerUserId` registration binding of the proposing integration, resolved to its principal. An equal pair fails with `principal_not_permitted` before settlement.

Presentation display rule. The durable presentation record must show the human the full content of the exact version, or a faithful rendering of that content, plus its `contentHash`. Title and summary alone do not satisfy this rule. The current plugin question shows title and summary only at `server/src/native-plugin/main.ts:397-399`. That display is non-conforming for MCP approval and must change in the presentation adapter.

Response. Section 9 status after settlement, or a section 12 error. Approval settlement commits the canonical memory, the decision record, provenance, the audit event in section 11, and idempotency state in one transaction. The trait at `core/crates/ma-domain/src/persistence.rs:30-47` states this obligation. No adapter proves it yet. That gap stays open after P6.

Errors. `verifier_unavailable`, `verification_failed`, `stale_version`, `content_hash_mismatch`, `already_settled`, `challenge_expired`, `challenge_consumed`, `audience_mismatch`, `principal_not_permitted`, `idempotency_conflict`.

## 11. Audit event

Purpose. One append-only record per security-relevant event. Audit events are written by the Rust core in the same transaction as the change they describe.

| Field | Required | Rule |
|---|---|---|
| `auditId` | Yes | Server-issued |
| `occurredAt` | Yes | Server timestamp |
| `eventType` | Yes | One of `proposal.created`, `proposal.presented`, `decision.approved`, `decision.rejected`, `decision.deferred`, `decision.revised`, `memory.retrieved`, `integration.auth_failed`, `context.denied` |
| `requestId` | Yes | Correlation with the originating request |
| `userId` | Yes | Account owner for the event |
| `integrationId` | Optional | Present for agent-initiated events |
| `workspaceId` | Yes | Tenancy scope |
| `projectId` | Optional | Project scope when bound |
| `proposalId` | Optional | Present for proposal and decision events |
| `proposalVersion` | Optional | Version concerned |
| `contentHash` | Optional | Hash concerned |
| `principalId` | Optional | Human decider for decision events. Absent for agent events |
| `result` | Yes | `success` or a section 12 error code |
| `challengeId` | Optional | Present for decision events |

Validation. Audit events are never accepted from clients. A client-supplied audit object is ignored and logged as `context.denied` at the transport layer. Events carry no memory content and no credential bytes. `AuthenticationCredential` debugging is already redacted in Rust at `approval.rs:12-29`. Audit storage keeps that rule.

Authorization. Read access is an administrator REST operation. Agents cannot read audit events through MCP.

Errors. Audit read failures return section 12 errors. Audit write failure fails the originating transaction. There is no best-effort audit mode.

Source shape today. No audit type exists. `DecisionReceipt` at `proposal.rs:203-212` has no timestamp. This contract is new and adds the timestamp.

## 12. Error response

Purpose. One error shape for MCP tools and REST. It replaces the flat core envelope and the nested AI envelope with a single convention for the new surface. Existing REST surfaces keep their shapes until their own migration.

| Field | Required | Rule |
|---|---|---|
| `schemaVersion` | Yes | Integer `1` |
| `error.code` | Yes | Stable machine code from the table below |
| `error.message` | Yes | Human readable, no internal detail |
| `error.retryable` | Yes | True only for transient infrastructure failures |
| `error.requestId` | Yes | Matches `requestId` on success responses of the same call |
| `error.violations` | Optional | Field-level validation detail for `invalid_request` |
| `error.provider` | Optional | AI provider label for provider failures, matching existing usage |

Code mapping from Rust types. `DomainError` variants at `core/crates/ma-domain/src/error.rs:14-26` map as follows. `InvalidIdentifier` and `InvalidVersion` map to `invalid_request`. `AuthorizationRequired` maps to `principal_unverified`. `AuthorizationBindingMismatch` maps to `session_context_mismatch` or `audience_mismatch` by context. `StaleVersion` maps to `stale_version`. `ContentHashMismatch` maps to `content_hash_mismatch`. `IdempotencyConflict` maps to `idempotency_conflict`. `AlreadySettled` maps to `already_settled`. `InvalidTransition` maps to `invalid_transition`. `RevisionMustChangeContent` maps to `invalid_request` with a violation on `revision`. `VersionExhausted` maps to `invalid_request`. `ApprovalError` verifier variants map to `verifier_unavailable` and `verification_failed`. `PersistenceError::Infrastructure` never reaches clients. It maps to a generic `internal_error` with `retryable: true` and no cause text.

HTTP status mapping for REST. `invalid_request` is 400. Authentication and scope failures are 401 or 403. Not-found codes are 404. Conflict codes are 409. `verifier_unavailable` is 503 with `retryable: true`. `internal_error` is 500.

MCP mapping. Tool call failures return the same object as an MCP tool error result with `isError: true`. Protocol-level failures use the JSON-RPC error channel and carry the same `code` in `data`.

## Capability negotiation

Purpose. Let a client learn what this server supports before it calls a tool. Negotiation happens in the MCP `initialize` exchange.

Server sends `contractVersion: 1`, a `capabilities` object, and a `tools` list. Capability keys are `context.read`, `memory.search`, `proposal.create`, `proposal.status`, and `admin` (REST only, always absent over MCP). A client must not call a tool whose capability the server did not announce. A server that receives an unknown tool name fails with `invalid_request`, not a fallback behavior.

Version rule. A client that requires a contract version the server does not offer stops at negotiation with `version_not_supported`. Silent downgrade to older semantics is forbidden, because the approval binding depends on exact version and hash fields.

## Embedding interface reference

Purpose. Fix the boundary for vector data without choosing the P7 storage engine. P6 defines the interface only.

An embedding reference is `{providerId, model, dimensions, contentHash}`. Managed embeddings are computed by Memory Atlas services. Externally supplied embeddings arrive attached to a proposal or memory write and pass through the same reference shape. The vector bytes are derived data. They never become canonical memory. A rebuild can discard and recompute every vector. No contract in sections 1 to 12 stores a vector inline.

Source shape today. The Python embeddings route returns vectors with no Node caller, and Node expects a different envelope. The audit records both at `ai/src/memory_atlas_ai/api/embeddings.py:29-64` and `server/src/infrastructure/llm/openAiCompatibleEmbeddingProvider.ts:46-49`. P6 resolves the shape conflict in favor of this reference object. The unification code lands after P6.

## Open decisions recorded

These items need a decision before code. P6 records them, it does not settle them.

1. Canonical JSON library choice for the hash rule. The rule above fixes the output format. The implementation choice is open.
2. Legacy `candidateId` to `proposalId` mapping. The reference crate leaves it unresolved (`rust/crates/proposal-domain/README.md:39-46`). P6 keeps them distinct types with an explicit mapping table to be written at migration time.
3. Trusted verifier technology. Operating-system-backed methods are named in the Rust code as the expected direction (`approval.rs:163-164` in ma-domain). No product is chosen.
4. Workspace sharing across users. Out of scope for P6. Single-owner workspaces only.
5. Headless presentation equivalent for clients without a native question tool. Section 10 assumes a trusted adapter can present the exact proposal. The headless mechanism is a later design item, and it stays fail-closed until designed.
