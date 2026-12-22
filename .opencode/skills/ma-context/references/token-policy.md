# Token policy

## Reading

- Prefer targeted searches (`grep`, `glob`, `Select-String`) before broad file reads.
- Read selected line ranges for large files.
- Inspect focused diffs rather than whole trees.
- Load one authoritative decision document instead of several overlapping historical ones.
- Do not reload a file already in context unless it changed.
- Deduplicate the same fact across instructions, skills and reports.
- Treat referenced files as real tokens. A pointer is cheaper than an inline copy, but the target still costs when read.

## Requirements

- Use delta-based requirements: state what changed since the parent milestone instead of restating the complete history.
- Stop expanding context when correctness is established.
- Never skip a required security, dependency or verification read to save tokens.

## Tool output

- Summarize successful command output to its outcome and counts.
- Preserve full actionable failure output, stack traces and diagnostics.
- Truncate only irrelevant noise, never evidence.

## Execution

- Single-agent execution is the default.
- Delegate only when the work is genuinely parallel or the context would overflow, and only when authorized.
- Keep subagent briefs to the goal, the task and file pointers.

## Continuation

- Handoffs are compact: state, evidence, pending work, limitations, references.
- Verify freshness before trusting a handoff.

## Measurement

- Never fabricate token counts, cache hits or savings.
- When a tokenizer is available and compatible, measure. Otherwise report characters, bytes and words, and label any token figure as an estimate.
- Record total consumption per accepted milestone in `docs/agent/TOKEN-METRICS.md`, using `N/A` for unavailable fields.
