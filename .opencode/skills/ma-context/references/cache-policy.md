# Prompt-cache policy

## What is meant here

Provider prompt caching reuses an unchanged prompt prefix across requests. It is one specific mechanism.

It is not:

- context compression,
- semantic retrieval,
- application result caching,
- conversation summarization,
- persistent memory storage.

Do not implement a custom cache service.

## Composition rules

1. Put stable reusable instructions first (L0 guidance, skill protocols).
2. Put dynamic milestone content after them (scope, findings, file contents).
3. Keep formatting and ordering stable across requests.
4. Do not embed timestamps or changing counters in a reusable prefix.
5. Do not repeat tool definitions when the harness already provides them.
6. Do not pad the prompt to reach a provider cache threshold.
7. Assume every referenced file costs tokens when read.

## Provider honesty

- Use caching only where the provider and installed configuration support it.
- Do not change provider credentials or global model routing to enable it.
- Do not assume a cache hit without provider evidence.
- When cache read or write metrics are observable, record them in `docs/agent/TOKEN-METRICS.md`. Otherwise record `N/A`.

## Sensitive and unauthorized content

- Never cache secrets, credentials or unauthorized memory content.
- A cached context is still subject to fresh authorization checks.
- Do not reuse another milestone's sensitive context merely because it is in a cache.
