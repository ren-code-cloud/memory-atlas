# Memory Atlas — Product and Business Requirements

**Document status:** Working product brief  
**Product:** Memory Atlas  
**Main user:** A developer who works with AI agents, including OpenCode

## The idea in one minute

AI helpers can do useful work, but useful choices and lessons can get lost in long chats. Memory Atlas helps a developer find and reuse that knowledge later.

Think of it like a tidy notebook for the *important lessons* from AI work. When a task is finished, Memory Atlas can study the relevant part of the OpenCode conversation and suggest a short note. The developer chooses whether to save it. The raw conversation stays in OpenCode; Memory Atlas keeps only the approved memory and a reference back to where it came from.

Later, when a developer starts a similar task, Memory Atlas can find related approved memories and show them to the AI agent as helpful context. The developer remains in charge of what is saved and what is used.

## 1. Why the project matters

Developers often solve the same kind of problem more than once. They may have already learned the right security rule, fixed a difficult bug, or chosen a design in an earlier project. If that knowledge is buried in an old chat, the developer and AI agent may repeat the research or make the same mistake again.

Memory Atlas aims to make useful past work easier to find, understand, and reuse. This can save time, help teams make more consistent choices, and keep important reasoning connected to its source.

## 2. The problem to solve

Today, an AI agent may not know that:

- a similar feature was already built in another project;
- a past decision explains why the team chose one approach;
- a lesson or warning could prevent a repeat bug; or
- a conversation contains something worth keeping for later.

The developer should not have to remember to use a special command every time. The product should fit naturally into the developer’s normal AI work, while asking before it saves anything.

## 3. Who it is for

### Primary user

A developer who uses AI coding agents and wants useful decisions, solutions, and lessons to carry forward between tasks or projects.

### Other possible users later

- Small teams that want to share approved engineering knowledge.
- Developers who move between several repositories or projects.
- People who need to understand where a stored recommendation came from.

These later users are possibilities, not a claim that team sharing is complete today.

## 4. Product goals

1. **Find relevant past knowledge.** Search by meaning as well as words, and show related memories and their connections.
2. **Help the AI agent reuse knowledge.** Make relevant memories available while the developer is working in OpenCode.
3. **Keep the developer in control.** Ask before turning a suggested summary into a saved memory.
4. **Keep the source clear.** Show where a memory came from and preserve a reference to the OpenCode session.
5. **Keep raw session history in OpenCode.** Analyze only the task slice needed to prepare a proposal; do not copy the full OpenCode transcript into Memory Atlas for this flow.
6. **Make the knowledge understandable.** Present the useful point first, with details, links, history, and relationships available when needed.

## 5. What makes Memory Atlas different

- **It connects past work to current work.** It is meant to help with the next task, not only display old notes.
- **It looks for meaning.** Embeddings and language-model analysis can help find memories that discuss the same idea with different words. Results still need to be checked; a similarity match is not proof that two projects are identical.
- **It keeps relationships visible.** Memories can be explored as connected knowledge, with their source and history available for inspection.
- **It asks before saving.** The AI may suggest that a useful lesson be remembered, but the developer’s approval is the save decision.
- **It separates a proposal from a durable memory.** Temporary analysis can prepare a summary without automatically putting that summary in the long-term collection.

## 6. Main user journeys

### A. Save a useful lesson from OpenCode

1. The developer works normally with OpenCode.
2. When a task appears complete, Memory Atlas analyzes a bounded part of that task to identify useful knowledge.
3. If it finds a supported, reusable lesson, the AI agent presents a short summary and asks whether to save it.
4. The developer can approve, decline, or defer.
5. Only approval creates the durable Memory Atlas memory. The saved memory records its OpenCode source reference.
6. If analysis fails or finds no useful lesson, Memory Atlas does not invent a memory.

### B. Reuse a past solution

1. The developer asks the AI agent to build or change something.
2. Memory Atlas searches approved memories for relevant past work.
3. The agent receives the matching information as reference context.
4. The agent explains the useful prior approach and adapts it to the current project. It should say when the memory is only a possible match.
5. The developer decides what to implement.

### C. Inspect a memory

1. The developer finds a memory through search, the timeline, or the visual graph.
2. A compact panel shows the most useful facts first.
3. A full-details view gives access to the complete content, source/provenance, links, related memories, and history when those details exist.

## 7. Requirements

### Required product behavior

- The system must distinguish temporary analysis from saved knowledge.
- A memory may be saved from an OpenCode task only after a human approval.
- A plain “yes” may approve only when it directly answers the most recently shown save question. Other uses of “yes” must not save anything.
- Declining or deferring must not create a durable memory.
- An approval must refer to the same task and source that produced the proposal.
- Duplicate approval attempts must not create duplicate memories.
- A saved memory must preserve useful provenance, such as its OpenCode session reference, type, date, and project scope when known.
- Retrieval must return evidence and source information so the agent can explain why a memory was shown.
- Users must be able to search and inspect stored memories and their relationships through the product.
- The system must work with real language and embedding providers in normal use. Deterministic mock providers are for tests or explicitly selected offline development only.

### Privacy and safety requirements

- Do not save raw OpenCode conversation history through the new approval flow.
- Send only the bounded task slice needed for temporary understanding.
- Do not store secrets or unrelated conversation content in a proposed summary.
- Do not turn similarity into certainty: the AI must describe matches as related evidence, not guaranteed duplicate work.
- A failed model request must produce a clear failure or no proposal, never made-up content.
- Protect API routes and credentials; never put a real token in source control.

## 8. What is included in the current direction

- A backend for memories, provenance, search/retrieval, embeddings, and knowledge relationships.
- An OpenCode integration for supplying relevant memories and preparing task-based save proposals.
- A human approval step before a proposed memory becomes durable.
- A visual interface for exploring memories, their timeline, and their connections.

## 9. What is not promised yet

The following must not be described as complete until verified in the running product:

- A production-ready, multi-user service with team accounts and access controls.
- Perfect understanding or retrieval; language models can miss details or suggest imperfect matches.
- A fully proven live end-to-end OpenCode run using the user’s configured real model and database.
- A fully polished, accessible, responsive production UI. Current UI work remains a separate priority.
- Automatic saving without the developer’s approval.
- Copying, syncing, or archiving the full OpenCode session in Memory Atlas.

## 10. How success will be measured

The product is moving in the right direction when:

- A developer can finish a task and receive a useful save suggestion without typing a special capture command.
- Saying “yes” to that exact suggestion saves one memory with correct source information.
- Saying “no,” deferring, or saying “yes” in an unrelated part of the conversation saves nothing.
- A later task retrieves a genuinely relevant memory and explains its source.
- The developer can open the memory and inspect its full details and relationships.
- Failed model or database calls are visible and do not silently create incorrect memories.
- Tests and live checks show that raw OpenCode transcripts are not archived by this flow.

## 11. Current project status

The service work for temporary task analysis, proposal approval, and saving an approved summary with an OpenCode reference has been implemented and focused validation checks have passed. The OpenCode plugin bundle has also been built.

This is **not yet proof of production readiness**. The new database migration still needs to be applied, and the complete flow still needs a live check with the actual OpenCode setup, configured language model, and database. The broader UI and production-hardening work also remain separate follow-up work.

## 12. Next proof steps

1. Apply the database migration using the project’s migration command.
2. Start the backend with the intended real language and embedding providers.
3. Make sure OpenCode is loading the newly built Memory Atlas plugin.
4. Complete a small task and confirm a save suggestion appears.
5. Approve it, then confirm exactly one memory is saved with OpenCode provenance.
6. Decline another suggestion and confirm nothing is saved.
7. Answer “yes” when no save question was just asked and confirm it does not save anything.
8. Start a similar task and confirm the approved memory can be retrieved with an understandable source explanation.
9. Inspect logs and stored records to confirm the raw session transcript was not copied into the Memory Atlas archive by this flow.

## Simple explanation

Memory Atlas is a notebook helper for AI coding work. It looks for a lesson that may help again, asks the developer before writing it in the notebook, and later helps the AI find that lesson. The developer stays in charge, and the original chat stays in OpenCode.
