# Standard milestone execution workflow

1. **Resolve authorization and scope.** Read the current authorization text. Extract the explicit in-scope items and exclusions. Historical approvals never widen it.
2. **Load relevant context.** Read `docs/agent/CURRENT-STATE.md`. Route with the `ma-context` skill. Load only the decisions, specifications and source the task needs.
3. **Investigate affected components.** Prefer targeted searches and focused diffs over full file dumps. Record confirmed, partial or disputed findings against actual source.
4. **Verify mandatory backup.** For any project mutation, create and verify the backup in `backup.md` before editing. Stop if verification fails.
5. **Implement authorized changes.** Smallest complete change. Preserve approved invariants. Do not refactor unrelated code.
6. **Run focused verification.** The fastest checks that can fail on the changed behavior.
7. **Run applicable regression verification.** Use the profile in `verification.md`. Do not run unrelated expensive suites for documentation-only work.
8. **Verify source integrity.** Compare the workspace against the backup manifest. Confirm unrelated files, frozen references and historical reports are unchanged.
9. **Produce milestone evidence.** Acceptance identifiers get explicit dispositions. Distinguish runtime, compile-time and structural evidence.
10. **Return a concise completion report.** One verdict, key counts, remaining limitations and the report path.
11. **Stop at the authorization boundary.** Do not begin the next milestone even when it looks obvious.

## Corrective revisions

For findings-based work, insert: confirm each finding against source, record its disposition, then implement the smallest enforceable correction. Preserve existing tests. Add regression coverage for each corrected behavior.

## Failure handling

If a genuine blocker appears, complete all independent authorized work and report the exact remaining conflict. Never weaken a security requirement to manufacture a PASS.
