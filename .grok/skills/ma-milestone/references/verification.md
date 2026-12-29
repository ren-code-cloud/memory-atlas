# Verification profiles

Select the smallest profile that can actually fail on the change, then add the applicable regression obligations. Record every command with its environment, exit result and counts.

## Documentation-only changes

- Verify links resolve and checksums match.
- Verify no source, manifest or configuration file changed.
- Do not run application test suites.

## Agent configuration

- Validate command and skill file formats and frontmatter.
- Verify every referenced protocol path resolves.
- Verify global configuration and Git ignore policies are unchanged.
- Run read-only discovery where the installed tool supports it.
- No application suite unless the configuration touches application behavior.

## Rust source changes

- `cargo fmt` check on changed files only, preserving known unrelated formatting differences.
- `cargo check --locked --workspace`.
- Focused package tests.
- Full `cargo test --locked` when behavior or shared types changed.
- Clippy on modified crates.

## Authentication and security changes

Everything in Rust source changes, plus:

- Compile-failure controls and positive compilation controls.
- Negative runtime tests for each rejected state.
- Evidence that no secret appears in diagnostics or audit.
- Evidence that trusted construction remains restricted.
- Explicit statement of remaining trust assumptions.

## SQLite and migration changes

- Schema identity, table, index and trigger inventory.
- Fresh initialization and reopen idempotence.
- Unsupported version rejection.
- Prior-schema compatibility.
- Foreign-key and integrity verification.
- Transaction rollback evidence.
- Query plan evidence when a query shape changes.

## Future TypeScript and Python work

- TypeScript: `pnpm` typecheck and the package's test runner.
- Python: the virtual environment's `pytest` and type checker.
- Both: isolation from production services and real credentials.

## Corrective revisions

- Confirm each finding against source first.
- Add a regression test per corrected behavior.
- Re-run the parent acceptance matrix identifiers that the correction touches.
- Compare test totals with the previous baseline and account for relocated tests.

## Recording

For each command record: exact command, environment, exit result, passed, failed, ignored, blocked scenarios, warnings and whether the evidence is runtime, compile-time or structural. Never double-count overlapping executions.
