---
name: Memory Atlas context selection
description: Use when loading Memory Atlas context or optimizing token use. Routes progressive context levels L0 to L4, defines the token policy and the prompt-cache policy.
---

# Memory Atlas context selection

Load this skill before gathering context for a Memory Atlas task. It keeps context proportional to the task without dropping security or verification evidence.

## First steps

1. Identify the task type.
2. Read `references/context-routing.md` and pick the lowest sufficient level.
3. Apply `references/token-policy.md` while reading.
4. Apply `references/cache-policy.md` when composing a long or repeated prompt.

## References

| File | Use |
|---|---|
| `references/context-routing.md` | L0 to L4 levels, budgets and routing examples |
| `references/token-policy.md` | Reading, deduplication and output policy |
| `references/cache-policy.md` | Stable prefixes and honest cache reporting |

## Rule

Budgets are soft. Never omit necessary security, dependency or verification evidence to hit a token target.
