# Contract Freeze Report — §2.4 (AGENTS.0002.6.x handoff line)

## What is frozen

- `contracts/core.openapi.yaml` — **v0.1.0, openapi 3.0.3** — documenting the
  runtime of the TypeScript backend exactly as it behaves at
  git HEAD `f0e495b47b763895da39687be4e814754bcf482c` (audited 2026-10-20).
- `contracts/route-coverage.md` — 35/35 route coverage matrix, verification
  levels, consumer mapping, unresolved items.
- `contracts/fixtures/` — 27 golden request/response fixture files (plus
  `README.json` documenting scenario values and computed hashes) for the
  most behavior-loaded routes (ingest, memory create, search, graph, context
  compile, external proposal lifecycle, decisions, reuse feedback, evolution,
  error envelopes), grounded against service source, with genuinely computed
  hashes (`candidateId`, `taskFingerprint`, `assessmentFingerprint` formulas
  documented in `fixtures/README.json`).
- `docs/adr/0001-modular-rust-core-and-python-ai-worker.md` — the
  architecture companion for the Rust migration (note: `docs/` is currently
  gitignored; the ADR exists on disk but will not appear in commits unless
  the ignore rule changes).

## Contract principles captured (for the Rust port)

1. The contract documents today's API, warts included: `actor:"human"` is
   caller-supplied data, `x-quirk` flags mark per-route divergences (e.g.
   knowledge-graph 404 body is bare, evolution missing-memory is 502 not 404,
   presented-endpoint returns 204 with no body, supersedes relationships
   bypass plain inserts).
2. Contract version (`info.version`) is independent of URL version prefixes;
   the runtime has no prefix.
3. Error taxonomy is closed: `unauthorized | forbidden | not_found |
   malformed_identifier | validation_failed | conflict |
   domain_validation_failed | illegal_transition | llm_<kind> |
   embedding_<kind> | malformed_json | payload_too_large |
   unsupported_media_type | integrity_violation | internal_error` with
   envelope `{error, message?}` (+ `violations` for domain_validation_failed).
   PostgreSQL common driver errors (23505→409, 22P02→400, 23502/3/14→422)
   are part of the observable contract via the error mapper at
   httpServer.ts errorHandler.
4. External proposal identity is a content hash over
   `{sourceIdentity, title, summary, content, scope, projectId}`; the fixture
   recomputes the value with the exact key order of the production code.

## Freeze status: provisionally-frozen

Reasons it is not a final freeze:

- D6D-01…16 owner decisions from
  `docs/migration/phase-2/step-6d1-owner-decision-ledger.md` remain PENDING.
- Unresolved items in `route-coverage.md` (knowledge-graph inner shapes,
  artifact inner fields, archived-path decision fixture).
- The contract has never been replayed against a live server (offline audit
  only).

## Un-freeze / re-freeze criteria

The freeze becomes final when: (a) the unresolved items above are resolved or
explicitly accepted as documented; (b) a recorded replay against the running
TS server confirms the fixtures (with the documented runtime-varying
normalizations); (c) the owner-ledger decisions token-trust and identity
semantics (D6D-01…) are decided. Any behavioral change to the TS runtime
after freeze must bump `info.version` and update route-coverage.md in the
same change.

## Migration handoff

The Rust implementation phase must treat `core.openapi.yaml` as the parity
baseline: same routes, same status codes, same error envelope, same documented
quirks — divergences are allowed only if recorded as deliberate version
changes to the contract. The Python AI layer must treat it as the shape it is
allowed to assume when data crosses the core boundary.

## Validation (offline, performed 2026-10-20)

Observed results of the machine pass (script uses only reads; no state
changes):

- `core.openapi.yaml` parsed with the repository's transitive `yaml@2.9.1`
  (require-by-absolute-path): `openapi: 3.0.3`, `info.version: 0.1.0`,
  `x-audited-git-head: f0e495b…482c` all present and reproducible.
- **35 contract operations ↔ 35 `httpServer.ts` routes; shape-only
  cross-check produced zero diffs** (path parameters normalized to shape).
- All 28 files in `contracts/fixtures/` (27 data + `README.json`) parse as
  valid JSON.
- Re-anchoring inside the validation script: the register-request fixture's
  `candidateId` recomputes correctly from its `externalRef`+proposal content
  (`true`); the ingest fixture's record sequences are strictly increasing
  (`true`); `ready.503.json` status literal matches the contract enum
  (`true`).
- Documented param-name-only divergences (cosmetic; URL shapes identical):
  source `:id` vs contract `{projectId}` / `{sessionId}` / `{memoryId}`, and
  `GET /api/external-session-proposals/:sessionId` vs contract
  `{opencodeSessionId}`.
- No swagger/aria/openapi tooling available offline; structural checks were
  parse-and-cross-check level, not schema-validating. This is stated so the
  freeze claim stays honest.

## Known limitations not addressed by this phase (not blockers)

- `FakeIdentityVerifier` absence of production authentication: the contract
  documents optional bearer token only; production identity verification
  remains a pending phase (D6D-01…16 gates it).
- `contracts/ai.openapi.yaml` was intentionally NOT written in this phase;
  the Python AI layer's route contract is out of scope for the freeze.
