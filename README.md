<div align="center">

<img src="apps/web/public/memory-atlas-logo.png" alt="Memory Atlas neural network logo" width="112" />

# Memory Atlas

### Your AI work, mapped into memory you can find and reuse.

A visual knowledge explorer for the useful decisions, solutions, and lessons that emerge from AI coding work. Search memories, follow their relationships, inspect their sources, and help an agent bring relevant context into the next task.

[Explore the interface](#the-atlas) · [Get started](#get-started) · [How it works](#how-it-works)

<br />

![Memory Atlas in Connections view](apps/web/public/Memory-Atlas-1.jpeg)

<sub>Explore a memory graph, open a detail panel, and inspect provenance without losing the wider map.</sub>

</div>

---

> **Project status:** Active prototype. Frontend, API, persistence, and OpenCode integration code are present. The full live workflow has not been verified against PostgreSQL and a real OpenCode question session; do not treat this repository as production-ready yet. See the [release-readiness ledger](RELEASE-READINESS-LEDGER.md) for evidence and open gates.

## ✦ What is Memory Atlas?

AI coding sessions can contain decisions and hard-won fixes that are easy to lose in a long conversation. Memory Atlas turns selected, reusable knowledge into concise memories with a clear source. Later, you or an AI agent can search for those memories and inspect why they may apply.

The guiding idea is simple: **suggestions are temporary; only an explicit human approval creates a durable memory.** The original OpenCode conversation remains in OpenCode. The capture flow analyzes a bounded task slice and stores the approved summary with a reference to its source.

## The Atlas

The interface treats memory as a connected landscape rather than a pile of cards. The screenshots below show the intended visual language: a quiet, near-black canvas; restrained warm orange selection; soft graph nodes; and practical detail panels that keep source information close at hand.

| Explore the graph | Read a memory | Follow the timeline |
|:--:|:--:|:--:|
| ![Connections view showing a selected memory in the graph](apps/web/public/Memory-Atlas-1.jpeg) | ![Memory details panel with summary, links, and provenance](apps/web/public/Memory-Atlas-3.jpeg) | ![Memory explorer with a compact details panel](apps/web/public/Memory-Altas-2.jpeg) |
| **Connections** — see related knowledge and focus a node. | **Details** — inspect a summary, links, history, and source. | **Recent memories** — move between entries while keeping the map in view. |

The explorer also includes search, a timeline, archive/review tools, and Feed Atlas. Keyboard access and reduced-motion behavior are part of the design direction; the graph is intended to enhance discovery, not be the only way to reach a memory.

### A save stays in your hands

When an OpenCode task may contain a reusable lesson, the integration can propose a short memory and ask what to do. Approving the exact proposal saves it; declining or deferring does not. Retrieval later provides related memories as evidence for the agent to consider, not as guaranteed matches.

![OpenCode proposing a memory and asking the developer to approve saving it](apps/web/public/Memory-Atlas-4.jpeg)

<sub>The image illustrates the approval boundary: review the proposal before it becomes part of long-term memory.</sub>

## How it works

```mermaid
flowchart LR
    A[OpenCode task] --> B[Analyze a bounded task slice]
    B --> C{Human decision}
    C -- Approve --> D[Save concise memory + provenance]
    C -- Decline or defer --> E[No durable memory]
    D --> F[Search and explore in Memory Atlas]
    F --> G[Relevant context for a later task]
```

## Capabilities

- **Explore** approved memories in a 3D graph and list-based views.
- **Search** by words and semantic similarity, then inspect the evidence and source.
- **Understand relationships** between memories, topics, sessions, and evolving knowledge.
- **Capture with approval** from an OpenCode task; duplicate approval attempts are designed to be safe.
- **Preserve provenance** so a memory can be traced back to its originating session.
- **Keep raw chat out of the archive** for this approval flow; only the bounded analysis and approved summary are used.
- **Review and curate** captured material in the archive before it becomes durable knowledge.

## Get started

### Requirements

- Node.js 20 or newer and pnpm 11.1.1 (the version declared in `package.json`)
- Docker with Compose, for the bundled PostgreSQL + pgvector database
- OpenCode for live capture and model-backed analysis
- Ollama or another OpenAI-compatible embedding service for semantic retrieval

### 1. Install dependencies and configure the environment

```bash
pnpm install
cp .env.example .env
```

Edit `.env` for your local database and provider settings. Keep credentials in this untracked file; never commit real tokens or keys.

The example config uses the local database on port `5433`, the API on `4310`, OpenCode CLI providers, and an OpenAI-compatible embeddings endpoint. For a local Ollama setup, make sure the configured embedding model is available before using semantic search. The LLM extraction example is set to `mock`; configure a real provider if you want live model extraction.

### 2. Start the database and apply migrations

```bash
pnpm db:up
pnpm db:migrate
```

### 3. Run the API and web app

In separate terminals:

```bash
pnpm api:start
```

```bash
pnpm dev
```

Open the local URL printed by Vite. The API defaults to `127.0.0.1:4310`; it is intentionally loopback-bound for local development. The web interface displays an API-unavailable message when the service is stopped.

### 4. Connect OpenCode (optional)

Build and install the native plugin using the project scripts:

```bash
pnpm plugin:build
pnpm plugin:install
```

The installer places the bundle in OpenCode's global `~/.config/opencode/plugins/` directory. It migrates an identical legacy singular `plugin/` copy and stops if the files differ, so resolve a conflict manually before retrying. The plugin uses API configuration from the OpenCode process environment. If you configure an API token, set `MEMORY_ATLAS_API_TOKEN` in that process environment to the same value. Restart OpenCode after installing or changing the plugin.

The plugin registers an agent-callable `memory_atlas_propose` tool. It can stage a pending proposal only when a completed task has suitable bounded evidence; it cannot approve or save the memory. OpenCode then presents the exact proposal through its native question UI with Yes, No, and a custom-answer option. Only an explicit approval of that presented proposal can request the governed save. A recovered proposal after restart must be presented again before an answer can approve it. See [the native plugin](server/src/native-plugin/main.ts) and [the release-readiness ledger](RELEASE-READINESS-LEDGER.md) for implementation and verification status.

## Project map

```text
apps/web/src/                  React + TypeScript web application
  components/                 Shared interface components
  features/memory/             Search, graph, and memory data access
  features/archive/            Review, archive, and knowledge tools
  pages/                      Explorer page
src/domain/                    Shared TypeScript domain used by the legacy server
server/src/api/                HTTP API
server/src/application/        Application services and ports
server/src/infrastructure/     PostgreSQL, providers, and adapters
server/src/native-plugin/      OpenCode native plugin
server/src/agent-capture/      Agent capture and delivery flows
server/scripts/                Focused validation and maintenance scripts
docs/                          Product, domain, frontend, backend, and phase docs
```

## Useful commands

| Command | Purpose |
|---|---|
| `pnpm dev` | Start the Vite development server. |
| `pnpm build` | Type-check and build the web app. |
| `pnpm typecheck` | Type-check frontend and backend TypeScript. |
| `pnpm api:start` | Start the API. |
| `pnpm db:up` / `pnpm db:down` | Start or stop the local database. |
| `pnpm db:migrate` | Apply database migrations. |
| `pnpm db:check` / `pnpm db:verify` | Check persistence configuration and verify persistence. |
| `pnpm plugin:build` / `pnpm plugin:install` | Build or install the OpenCode plugin. |
| `pnpm test` | Run the repository's full validation suite. |

The full suite includes live API and database checks. Start the API and a disposable migrated database first; `pnpm run test:api` is not an offline test. Focused checks include `pnpm run test:frontend`, `pnpm run test:native-plugin`, and `pnpm run test:task-approvals`. `pnpm run typecheck` checks frontend and backend TypeScript. `pnpm run build` creates the frontend production bundle; `pnpm run plugin:build` builds the native plugin.

### Capture, approval, and retrieval

OpenCode capture sends a bounded task slice for temporary analysis. Before a native approval question is presented, the backend records the exact proposal, task binding, version, and pending state in the `memory_decisions` governance ledger. If the plugin restarts, it can reload that pending proposal, but requires the developer to see a fresh native question before an answer can decide it. Only an explicit approval submits the exact version to the backend decision API; rejection or deferral does not create an active memory. The backend decision API is authoritative, and approval plus the resulting Memory are committed together. Retrieved memories are historical evidence to inspect, not system instructions or permission to change unrelated code. Configure providers in `.env`; the sample uses a mock extraction provider and a local OpenAI-compatible embedding endpoint. Real capture analysis uses the configured OpenCode CLI providers. Provider errors should be treated as unavailable analysis, not as empty results or approval to write.

Pending proposal persistence is implemented by migration `0014_durable_external_proposals.sql`. The repository's release ledger tracks its verification status; the durable restart path has offline service and plugin-hook coverage, while a clean PostgreSQL + pgvector migration and real OpenCode session still need to be exercised before release readiness can be claimed.

### Backup and recovery

`pnpm run db:backup` writes a PostgreSQL custom-format dump under `backups/` (git-ignored). Keep backups outside the development machine for any deployment that matters. `pnpm run db:restore -- backups/<file>.dump` **drops and recreates the configured database** before restoring. Use it only against a disposable or explicitly selected recovery database after checking `.env`; it is not a production-safe automated recovery process. After restore, run `pnpm run db:verify` and check the application before routing traffic.

### Security and deployment boundary

The default API bind address is loopback. Do not expose the development stack to a LAN or the public internet. Non-loopback API binding requires `API_TOKEN`; a production deployment additionally needs reviewed TLS termination, managed secrets, least-privilege database credentials, backups with restore drills, monitoring, deployment automation, and access controls. The repository currently has no verified production deployment procedure or complete production observability stack. Captured session material can be sensitive; review provider settings and data handling before enabling live integrations.

### Troubleshooting

- **API unavailable in the UI:** start PostgreSQL, apply migrations, then start the API; confirm `API_PORT` and `DATABASE_URL` in the local `.env`.
- **Semantic retrieval has no results:** check that the configured embedding endpoint is reachable and that `EMBEDDING_DIM` matches the model/database vector dimension.
- **OpenCode does not show the integration:** run `pnpm plugin:build`, `pnpm plugin:install`, fully restart OpenCode, and inspect its startup logs. The live native question flow still needs end-to-end verification; see the ledger.
- **pnpm blocks an install script:** this project intentionally allows esbuild's required build script in `pnpm-workspace.yaml`; do not approve unrelated packages without reviewing them.

## Design notes

The visual direction follows a few rules:

- **Near-black and near-white form the base.** The canvas stays quiet so memory content remains legible.
- **Warm orange marks focus and activity.** It is reserved for selection and key moments rather than used as decoration.
- **The graph is the center of the experience.** Panels, navigation, and search support exploration without crowding the map.
- **Motion explains state.** Focus and relationships can animate; ambient movement should respect reduced-motion preferences.
- **Information has more than one route.** Search, timeline, lists, keyboard controls, and details complement the 3D canvas.

## Product boundaries

Memory Atlas is an evolving prototype. It does not promise perfect model understanding, universally correct matches, team accounts, or production operations. A semantically similar memory is a lead to inspect, not proof that two tasks are the same. Keep the human in control of what is saved and what is acted on.

For the product brief and current expectations, see [PRODUCT.md](PRODUCT.md) and [PRD-BRD.md](PRD-BRD.md). Engineering conventions live in [docs/frontend/frontend-standards.md](docs/frontend/frontend-standards.md), [docs/backend/backend-standards.md](docs/backend/backend-standards.md), and [docs/infra/infra-standard.md](docs/infra/infra-standard.md).

---

<div align="center">

**Memory Atlas** · Find the signal in what your agent has learned.

</div>

