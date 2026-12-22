---
description: Apply approved corrective findings with delta-based investigation
---

Apply only the approved corrective findings: $ARGUMENTS

1. Load `.opencode/skills/ma-milestone/SKILL.md` and read `.opencode/skills/ma-milestone/references/execution.md` and `.opencode/skills/ma-milestone/references/verification.md`.
2. Confirm the findings are approved. No implementation happens without the current authorization for this corrective revision. Otherwise stop and report the missing authority.
3. Investigate each finding against actual source. Record CONFIRMED, PARTIALLY CONFIRMED or DISPUTED with evidence.
4. Create the verified backup per `.opencode/skills/ma-milestone/references/backup.md` unless one already covers this revision.
5. Implement the smallest enforceable correction. Preserve accepted behavior and approved invariants.
6. Add focused regression tests. Rerun the applicable suites. Do not disable failing tests.
7. Report dispositions, evidence and remaining limitations.
