---
description: Execute an explicitly authorized implementation milestone
---

Execute the authorized milestone: $ARGUMENTS

1. Load `.opencode/skills/ma-milestone/SKILL.md` and follow `.opencode/skills/ma-milestone/references/execution.md`.
2. Resolve authorization and scope. Without an explicit authorization record, stop and report the missing authority.
3. Read `docs/agent/CURRENT-STATE.md`, then load context through the `ma-context` skill.
4. Create the verified local backup per `.opencode/skills/ma-milestone/references/backup.md` before any project modification.
5. Implement only the authorized scope. Preserve approved invariants.
6. Run focused verification, then applicable regression verification from `.opencode/skills/ma-milestone/references/verification.md`.
7. Verify source integrity against the backup manifest.
8. Report one verdict with concise evidence and store detailed evidence in workspace reports.

Stop at the authorization boundary. Do not begin the next milestone.
