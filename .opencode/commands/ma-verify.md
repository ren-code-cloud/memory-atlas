---
description: Run authorized verification without modifying source
---

Run the authorized verification for: $ARGUMENTS

1. Load `.opencode/skills/ma-milestone/SKILL.md` and select the profile with `.opencode/skills/ma-milestone/references/verification.md`.
2. Treat application source as read-only. Use isolated temporary fixtures.
3. Run the applicable commands. Record the exact command, environment, exit result, passed, failed and ignored counts.
4. Distinguish runtime, compile-time and structural evidence.
5. Report PASS, PARTIAL, BLOCKED or FAIL. Never touch production data, live databases or real credentials.

If a required suite cannot run in safe isolation, record it as blocked with the reason.
