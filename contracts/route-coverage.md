# Route Coverage Report — core.openapi.yaml v0.1.0

Provenance of this report: every route was re-derived from
`server/src/api/httpServer.ts` (HEAD `f0e495b47b763895da39687be4e814754bcf482c`,
audited 2026-10-20) and cross-checked against `contracts/core.openapi.yaml`.

Verification levels used below (honesty rules apply):

- **direct** — the request/response shape was verified by reading the owning
  source code during the audit that produced this contract.
- **prior-audit** — extracted and documented during the earlier contract
  pass; shape claims trace to the same HEAD but no second read happened.
- **partial** — schema is documented, but specific inner shapes remain
  unresolved (see Unresolved items).

## Coverage matrix (35/35 routes documented)

| # | Route | Method | Contract path | Request verified | Response verified | Golden fixture | Notes |
|---|-------|--------|---------------|------------------|-------------------|----------------|-------|
| 1 | `/health` | GET | direct (route body) | direct | `health.200.json` | — |
| 2 | `/ready` | GET | direct (route body) | direct | `ready.200.json`, `ready.503.json` | x-quirk: runs `SELECT 1` in the route layer |
| 3 | `/api/projects` | POST | direct (parseProject) | prior-audit | — |
| 4 | `/api/projects` | GET | n/a | prior-audit | — |
| 5 | `/api/projects/{projectId}` | GET | n/a | prior-audit | — | 404 via requireProject |
| 6 | `/api/features` | POST | direct (parseFeature) | prior-audit | — | 404 when referenced project missing |
| 7 | `/api/sessions` | POST | direct (parseSessionIngestion + service) | direct | `ingest-session.request.json`, `ingest-session.201.json`, `ingest-session.409.json` | duplicate session id → 409 conflict |
| 8 | `/api/sessions` | GET | direct (route body) | direct | — | `limit` 1..200, default 50; items carry recordCount |
| 9 | `/api/sessions/{sessionId}` | GET | n/a | direct (`{session, records}`) | — |
| 10 | `/api/sessions/{sessionId}/reconstruction` | GET | n/a | direct (deterministic presenter) | — |
| 11 | `/api/sessions/{sessionId}/understanding` | POST | direct (parseUnderstanding) | direct (returns updated Session) | — | duplicate terminal transition → 409 conflict |
| 12 | `/api/sessions/{sessionId}/extract` | POST | n/a | direct (`ExtractionOutcome`) | — | candidates are proposals only; never persisted here |
| 13 | `/api/sessions/{sessionId}/understand` | POST | n/a | direct (`SessionUnderstandingResult`) | — | transient TopicCandidates |
| 14 | `/api/sessions/{sessionId}/understand-range` | POST | direct (parseUnderstandRange) | direct | — | FAILED directly on unresolvable ranges (never widened) |
| 15 | `/api/session-understanding/preview` | POST | direct (parseTransientUnderstanding) | prior-audit | — | no durable write path |
| 16 | `/api/memories` | POST | direct (route guard + parseMemory) | direct | `memory-create.request.json`, `memory-create.201.json` | 403 unless `origin:'human'`; status must be `active` |
| 17 | `/api/memories/{memoryId}` | GET | n/a | direct (full Memory aggregate) | — |
| 18 | `/api/memories/{memoryId}/evolution` | GET | direct (enum + wrapper) | direct | `evolution.200.json` | x-quirk: missing memory → 502 `{error:'llm_unavailable'}`, not 404 |
| 19 | `/api/memories/{memoryId}/embed` | POST | n/a | direct (`MemoryIndexOutcome`) | — | embedding failures map to 429/500/502/504 by kind |
| 20 | `/api/memories/search` | POST | direct (parseSearch + service) | direct | `search.request.json`, `search.200.json` | score = 0.7·norm(lexical) + 0.3·semantic; score is NOT a probability |
| 21 | `/api/context/compile` | POST | direct (parseContext) | direct | `context-compile.request.json`, `context-compile.200.json` | applicability field is an enum status (`evaluated|unavailable|skipped`), not an evaluation object |
| 22 | `/api/memories` | GET | direct (parseMemoryQuery) | direct (Memory[]) | — | `projectId=null` global query; corpus default canonical |
| 23 | `/api/memories/{memoryId}/lifecycle` | POST | direct (parseLifecycle + domain table) | direct | `lifecycle.422.json` | illegal transition → 422; restore targets human-only; actor defaults to human |
| 24 | `/api/memories/{memoryId}/relationships` | GET | n/a | direct (MemoryRelationship[]) | — |
| 25 | `/api/memories/{memoryId}/reuse-feedback` | POST | direct (route + service) | direct | `reuse-feedback.request.json`, `reuse-feedback.201.json`, `reuse-feedback.409.json` | identical tuple replay → 409 (not idempotent success) |
| 26 | `/api/memories/{memoryId}/reuse-feedback` | GET | direct | prior-audit | — | newest first (created_at DESC, id ASC) |
| 27 | `/api/sessions/{sessionId}/decisions` | POST | direct (parseDecision) | direct (DecisionResult) | — (see fixture gaps) | approved requires proposal + artifact; atomic saveWithDecision |
| 28 | `/api/external-session-decisions` | POST | direct (parseExternalDecision) | direct | `external-decision.approved.request.json`, `external-decision.approved.201.json`, `external-decision.rejected.request.json`, `external-decision.rejected.201.json` | approval requires proposalVersion == pending version and equivalent content |
| 29 | `/api/external-session-proposals` | POST | direct (parseExternalProposal + identity check) | direct | `external-proposal.register.request.json`, `external-proposal.register.201.json` | candidateId must equal sha256 over `{sourceIdentity,title,summary,content,scope,projectId}` |
| 30 | `/api/external-session-proposals/{opencodeSessionId}` | GET | direct (id regex + pending list) | direct (record list) | — | returns pending proposal records for restart recovery |
| 31 | `/api/external-session-proposals/{candidateId}/presented` | POST | direct | direct | `external-proposal.presented.request.json` | success is **204 with no body**; stale version → 409 |
| 32 | `/api/sessions/{sessionId}/decisions` | GET | n/a | direct (decision record list) | — |
| 33 | `/api/relationships` | POST | direct (parseRelationship) | direct (echoed relationship) | — | `type='supersedes'` applies lifecycle supersedence instead of blind insert |
| 34 | `/api/graph` | GET | direct (route body) | direct | `graph.200.json` | no query params allowed at all (`assertQueryKeys([])`) |
| 35 | `/api/knowledge-graph/{memoryId}` | GET | direct (parseKnowledgeGraphQuery) | **partial** (see Unresolved) | — | x-quirk: bare 404 `{error:'not_found'}` without `message` |

Fixture request/response bodies not listed per route (projects, features,
understanding status recording) are documented in the OpenAPI and verified at
the level shown; no fixture was created for them because they reuse shapes
already fixed by other routes (Project/Feature objects, Session object).

## Consumer coverage (who calls what)

| Consumer | Code | Uses |
|----------|------|------|
| Frontend archive views | `src/features/archive/api.ts` | sessions ingest/list/get, memory create/lifecycle |
| Frontend topic understand | `src/features/archive/topicApi.ts` | understand/preview routes and decisions |
| Frontend evolution view | `src/features/archive/evolutionApi.ts` | `/api/memories/{id}/evolution` |
| Frontend memory search | `src/features/memory/api/memoryApi.ts` | `/api/memories/search`, memory queries |
| Frontend graph | `src/features/knowledgeGraph/api/knowledgeGraphApi.ts` | `/api/knowledge-graph/{memoryId}` |
| Shared API base | `src/lib/apiBase.ts` | base URL resolution for all fetches |
| Native OpenCode plugin | `server/src/native-plugin/main.ts` | external proposals register/presented/decide, external decisions |
| Agent capture (OpenCode delivery) | `server/src/agent-capture/opencode/atlasDeliverySource.ts` | reuse feedback, decisions |
| Agent capture (canonical client) | `server/src/agent-capture/canonical/atlasClient.ts` | session ingestion |

## Unresolved items (documented but NOT fully verifiable offline)

1. **Knowledge-graph contradiction node/edge inner shapes** —
   `GET /api/knowledge-graph/{memoryId}` returns a snapshot whose
   contradiction/gen structures contain fields not fully decidable from source
   without deeper trace. Marked unresolved in the contract body.
2. **TopicKnowledgeArtifact / SessionKnowledgeArtifact inner fields** —
   artifacts flow through `proposal`/`artifact` fields of decisions; their
   full inner schema was recorded during the prior audit but not re-verified.
   Understand/preview fixtures are absent for the same reason.
3. **Archived-path decision golden fixture** —
   `POST /api/sessions/{sessionId}/decisions` requires a topic artifact whose
   `topicId`/`sourceFingerprint`/`documentHash` are derived from curated
   records and full TopicKnowledge; not reproducible offline. Documented
   schema only.
4. **Runtime-varying fields** — `durationMs`, server-generated ids, provider
   echo values, and scores/similarities are placeholders in fixtures; see
   `fixtures/README.json` (`runtimeVaryingFields`).

## Offline validation performed

- `contracts/core.openapi.yaml` parsed and traversed (paths, refs, enums)
  with the transitive `yaml@2.9.1` module; see
  `contract-freeze-report.md` § Validation.
- All `fixtures/*.json` parse as JSON and describe HTTP-visible bodies only.
- Route list above re-derived from `httpServer.ts`; count 35 = contract count.

Status: **coverage report complete for v0.1.0**. No runtime requests were
made during this audit; nothing here was "tested against a running server".
