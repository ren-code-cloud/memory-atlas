# Reporting standard

## Verdicts

| Verdict | Meaning |
|---|---|
| **PASS** | Every mandatory applicable requirement is met with adequate evidence |
| **PARTIAL** | An authorized requirement is incomplete or materially unverified |
| **BLOCKED** | A genuine external or technical dependency prevents a required step |
| **FAIL** | A mandatory integrity, security or authorization requirement is violated |

One verdict per deliverable. Do not award PASS because tests pass alone.

## Evidence separation

Every claim is one of:

- **Runtime**: an executed check with recorded output.
- **Compile-time**: a compile-fail control with an expected error code, or a positive compilation control.
- **Structural**: verified from source, manifests or commands, not an executed scenario.
- **Deferred**: assigned to a later authorized milestone.
- **Technical debt**: known, non-blocking, recorded in `docs/agent/TECHNICAL-DEBT.md`.

Never present structural evidence as a runtime test.

## Required report shape

- Executive summary and verdict.
- Verified backup with path and totals.
- Dispositions for each finding or acceptance identifier.
- Files changed, relocated or removed.
- Test totals and baseline comparison.
- Blocked checks and remaining limitations.
- Absolute completion report path.
- Explicit statement that no later milestone was started.

## Output budget

- Default final chat report: 300 to 700 tokens.
- Allow more only when a finding needs clarification.
- Store comprehensive evidence in `docs/implementation/` reports.
- Summarize successful tool output. Preserve actionable failures.

## Honesty rules

- Do not fabricate implementation history, test results, benchmarks or source references.
- Do not claim owner acceptance. Only the owner accepts.
- Label measured, inferred and guessed numbers.
- Report pre-existing unrelated failures separately.
