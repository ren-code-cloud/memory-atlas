<p align="center">
  <img src="apps/web/public/memory-atlas-brain.png" alt="Memory Atlas brain formed by connected memory nodes" width="128" />
</p>

<h1 align="center">Memory Atlas</h1>

<p align="center">Created by <strong>Rey Jhon Capito</strong></p>

Memory Atlas is a **second brain for your projects**. Keep track of what you decided, why you chose it and what you learned along the way. When you start a new chat, your connected AI assistant can look up those decisions so you can pick up where you left off.

**You control what gets saved.** An assistant can suggest a draft. Only you can approve it and publish it to your collection.

[Try your first memory](#your-first-memory) · [Install locally](#install-locally) · [Connect an assistant](#connect-an-assistant) · [Build an integration](#build-an-integration)

![Memory Atlas explorer showing a selected note and its connections](apps/web/public/Memory-Atlas-1.jpeg)

*Explore your **knowledge graph**. Each dot is a memory, and each line connects related memories. You can also browse a list or search by keyword.*

## Your first memory

Imagine you're planning a website launch. You chose Friday because the support team will be available. A week later, you start a new chat and need to explain the date.

~~~mermaid
flowchart LR
    A["Write a note"] --> B["Review the draft"]
    AI["Assistant suggests a note"] --> B
    B --> C["Approve and publish"]
    B --> D["Reject the draft"]
    C --> E["Find it in search or a new chat"]
~~~

1. **Sign in.** Use the address and account provided by whoever set up Memory Atlas. Setting it up yourself? [Install locally](#install-locally) first.
2. **Create your memory collection.** Open **Overview**. If you see **Create my repository**, select it once. A repository is where Memory Atlas keeps your notes.
3. **Write the decision.** Open **Memories → New memory**. Try the example below. Leave the project blank and keep the other defaults.

   | Field | What to enter |
   | --- | --- |
   | Title | Friday website launch |
   | Summary | Launch on Friday when support is available. |
   | Content (Markdown) | The support team can answer customer questions all day Friday. Check with them before moving the launch. |

   Plain text works in the content box. Markdown lets you add formatting like headings and lists.

4. **Review and save.** Select **Prepare creation** and read the draft. If it's correct, select **Approve… → Confirm approval → Publish now**. Publishing here adds the note to your personal collection.
5. **Find it again.** Open **Search**, choose keyword search and enter `Friday`. Open the result to check why you chose that day.

Once you've [connected an assistant](#connect-an-assistant), try this in a new chat.

> Search Memory Atlas for “Friday”. Why did we choose that launch day? Give me the title of the note you used.

Look for an answer mentioning support coverage and **Friday website launch**. If plans change, ask the assistant to propose a new note. Open **Proposals** to review it, then reject the draft or approve and publish it.

## Do I need an AI model?

**You can write, approve and search notes by keyword without a model.** An embedding model helps you find a note even when you don't remember its exact wording. It turns text into numbers so Memory Atlas can compare the meaning of a question with your notes.

| What you want to do | What you need |
| --- | --- |
| Find the word “Friday” in a note | The [basic installation](#install-locally) |
| Find the Friday note by asking “When will someone be available to help customers?” | [Search by meaning](#enable-search-by-meaning) with a local embedding model |
| Combine exact words and meaning in one search | The same embedding setup, then choose **Hybrid** |
| Ask an assistant to search or suggest drafts | An [MCP connection](#connect-an-assistant) and a chat model that can call tools. Keyword searches still work without embeddings. |

The embedding model handles comparisons. Your chat assistant writes answers. You can use search by meaning in the browser without connecting a chat assistant.

## Install locally

This development setup runs the personal app with keyword search. You need Bash on Linux or Windows Subsystem for Linux (WSL), stable Rust with Cargo, Node.js 24 and pnpm 11.1.1. You can try it without an AI model or a separate database server.

**1. Build the app and assistant bridge.** Start each terminal in the project folder.

~~~bash
pnpm install
(cd core && cargo build --locked -p ma-server --bin ma-auth --bin ma-mcp)
~~~

If you set `CARGO_TARGET_DIR`, use its `debug` folder in place of `core/target/debug` below.

**2. Create your account once.** Replace the sample name and email. Use a fresh data folder. The password stays hidden as you type.

~~~bash
read -rsp "Choose a password: " MA_PASSWORD
echo
printf '%s\n' "$MA_PASSWORD" | core/target/debug/ma-auth init \
  --data-root "$HOME/.memory-atlas/personal" \
  --full-name "Your Name" --email you@example.com
unset MA_PASSWORD
~~~

**3. Start the server.** Leave this terminal open.

~~~bash
core/target/debug/ma-auth serve \
  --data-root "$HOME/.memory-atlas/personal" \
  --origin http://127.0.0.1:9003
~~~

**4. Start the web app in a second terminal.**

~~~bash
pnpm dev --host 127.0.0.1 --port 9003 --strictPort
~~~

Open [Memory Atlas](http://127.0.0.1:9003), sign in and [create your first memory](#your-first-memory). To stop, press Ctrl+C in both terminals. Next time, repeat only steps 3 and 4.

## Recover a personal account offline

Only the local deployment operator should run this. Stop the service first.
Use the existing deployment directory. Recovery refuses multiple users,
disabled users and accounts without an active password. Anyone with write
access to the deployment can change its credentials, so restrict filesystem access.

From the project root in Bash, build a separate executable and run the helper
with your deployment path and replacement email.

~~~bash
(cd core && CARGO_TARGET_DIR="$HOME/.cache/ma-recovery" cargo build --locked -p ma-server --bin ma-auth)
install -m 700 "$HOME/.cache/ma-recovery/debug/ma-auth" core/target/debug/ma-auth-recovery
bash tools/recover-personal.sh "$HOME/.memory-atlas/personal" you@example.com
~~~

The helper prompts twice for a password and runs `ma-auth recover --data-root DIR
--email EMAIL --out BACKUP` with the password on stdin. Keep the verified backup
under your home directory private. Recovery preserves user and principal IDs,
revokes web sessions and consumes outstanding password reset tokens. Integration
credentials stay unchanged. Restart the original service and sign in again.

## Enable search by meaning

This optional setup adds **Ollama**, which runs the embedding model, a Python worker that sends it text, and a LanceDB index that stores the results for fast searches. The first build and model download require internet access and several gigabytes of free disk space. The index grows as you add notes.

1. **Finish the basic installation** and save the Friday example. Stop both terminals with Ctrl+C. Keep your existing data folder and account.
2. **Install Ollama, Python 3.12 and uv.** These commands assume Ollama is running in the same Linux or WSL environment as Memory Atlas. If Ollama runs on Windows, first check that it's reachable from WSL at the address below.
3. **Download the model and prepare the worker.** Run these commands from the project folder in Bash.

   ~~~bash
   ollama pull nomic-embed-text
   curl -fsS http://127.0.0.1:11434/api/tags
   (cd ai && uv sync --locked --python 3.12)
   ~~~

   Check that the response lists `nomic-embed-text`. If the address is unreachable, start Ollama in the same environment before continuing.

4. **Start the app with indexing enabled.** The [startup script](tools/start-dev.sh) builds the Rust server with `vector-index` and starts the worker, server and web app. Run this block in Bash. It generates a private token for communication between the worker and server.

   ~~~bash
   export MA_PYTHON="$PWD/ai/.venv/bin/python"
   export MA_OLLAMA_GATEWAY=127.0.0.1
   export AI_INTERNAL_TOKEN="$("$MA_PYTHON" -c 'import secrets; print(secrets.token_hex(32))')"
   bash tools/start-dev.sh --build --with-frontend --no-relay --relay-port 11434 \
     --data-root "$HOME/.memory-atlas/personal"
   ~~~

5. **Test the result.** Open [Search in the app](http://127.0.0.1:9003), select **Search**, choose **Semantic** and try the customer support question above. Indexing runs in the background. If the note is missing, try **Keyword** with `Friday` and check the [worker health endpoint](http://127.0.0.1:14320/healthz). A healthy worker alone doesn't confirm the model is reachable.

Stop the services with `bash tools/start-dev.sh --stop`. On later starts, repeat step 4 without `--build`. Keep Ollama running when using semantic search.

### Before adding real notes

- **Model compatibility.** The [indexing worker](core/crates/ma-server/src/indexing_worker.rs) expects `nomic-embed-text` with 768 dimensions. Changing only the Ollama model name can break search. A model change requires compatible server settings and reindexing existing notes.
- **Privacy.** This setup sends note text and search queries to local Ollama. A connected chat assistant may separately send retrieved notes to its provider. Keep passwords, API keys and customer secrets out of notes.
- **Backups.** Stop the services before copying your entire data folder to a private backup location. The default in this guide is `$HOME/.memory-atlas/personal`. Keep the Markdown notes and SQLite files together. The search index alone cannot restore your notes or account.

## Connect an assistant

MCP (Model Context Protocol) lets an AI assistant use tools supplied by another app. Memory Atlas provides tools to search notes, collect context and suggest drafts. Choose a model that supports tool calls.

| Where you work | Connection |
| --- | --- |
| OpenCode or an AI app that accepts an MCP URL | [HTTP server](#http-server) |
| Cursor, VS Code or an IDE plugin that runs local commands | [Local bridge](#local-bridge) |
| Your own AI harness or editor extension | [MCP client SDK](#build-an-integration) |
| Web app with a signed-in user | [Personal REST API](#personal-rest-api) |

### Create an access token

After creating your repository, stop the server with Ctrl+C in its terminal. Use your account email and a platform name for your client. Issue a separate token for each client.

~~~bash
core/target/debug/ma-auth integration issue \
  --data-root "$HOME/.memory-atlas/personal" \
  --email you@example.com --platform opencode --scopes read
~~~

Store the token in your client's private secret storage. Restart the server using step 3 above. The example grants read access. To allow draft submissions too, use `--scopes read,propose` when issuing the token. Neither permission allows approval.

Keep tokens out of chats, screenshots and shared files. A connected assistant may send retrieved notes to its model provider.

### HTTP server

1. In your client's MCP settings, add a remote HTTP server named `memory-atlas`.
2. Enter `http://127.0.0.1:9013/mcp` as the URL. Set the `Authorization` header to `Bearer <token>`, replacing the placeholder privately.
3. Reconnect the client. In OpenCode, run `opencode mcp list` to check the connection. Try the Friday question above.

### Local bridge

1. In the editor's MCP settings, add a local **stdio** server. This tells the editor to start a program that talks to Memory Atlas.
2. Set the command to the absolute path of `core/target/debug/ma-mcp` (or `ma-mcp.exe` for a Windows build). Leave arguments empty. If you built in WSL, run the bridge inside WSL.
3. Supply the token through the process environment as `MEMORY_ATLAS_INTEGRATION_TOKEN`. The bridge uses `http://127.0.0.1:9013/mcp` unless you set `MEMORY_ATLAS_MCP_URL`.
4. Keep the server running, restart the editor's MCP connection and look for `memory_search` in the tool list. Try the Friday question in a fresh chat.

The [older OpenCode plugin](server/src/native-plugin/) belongs to the legacy API. OpenCode's MCP support works without installing that plugin.

## Build an integration

### MCP client SDK

Use your harness's MCP client SDK. This repository has no standalone Memory Atlas SDK. Connect your client using either method above. Once it's initialized, a JavaScript client with a `callTool` method can search like this.

~~~js
const result = await client.callTool({
  name: "memory_search",
  arguments: { query: "Friday", mode: "keyword", limit: 3 }
})
if (result.isError) throw new Error("Memory search failed")
console.log(result.content)
~~~

Call `memory_context` with a task query before work begins. For drafts, inspect `tools/list` for the `memory_propose` input fields and submit with a proposal-enabled token. Leave the decision to the user in **Proposals**.

### Personal REST API

The web app uses a signed-in session cookie. MCP tokens won't authenticate these routes. Check the server with `curl http://127.0.0.1:9013/health`. Then try this read from a page served by the signed-in app.

~~~js
const response = await fetch("/api/v1/repository", { credentials: "same-origin" })
if (!response.ok) throw new Error(`Repository request failed (${response.status})`)
console.log(await response.json())
~~~

Use `POST /api/v1/memories/search` for search and `POST /api/v1/memories` to prepare a draft. Follow the [personal OpenAPI contract](contracts/personal.openapi.yaml) for request bodies, origin and CSRF requirements, review and publication. See the [web client](apps/web/src/features/personal/api.ts) for working requests.

## Troubleshooting

| What you see | What to check |
| --- | --- |
| The app won't open | Check [server health](http://127.0.0.1:9013/health) and both terminals. Use the exact web address with `127.0.0.1` on port 9003. |
| A draft is missing from search | Check **Proposals** and finish publication. Search for a word from the title in keyword mode. |
| The assistant can't connect | Check the server runs on the same machine as the client. For a 401, check the token belongs to the same data folder. |
| Search works but proposals fail | Check the token has both `read` and `propose` permissions. |

## Project status and development

The personal app is under active development. Cursor and VS Code still need end-to-end verification in their graphical interfaces.

- [Rust core](core/crates/) handles accounts, access, approvals and storage. Markdown files hold published notes. SQLite tracks accounts and operational details. Run `cargo test --locked --workspace` in `core/`.
- [Web app](apps/web/) provides the React interface. Run `pnpm test:frontend` or `pnpm build` from the project root.
- [Python worker](ai/) handles AI inference and embeddings. Search by meaning requires additional setup including the Rust `vector-index` feature and a rebuildable LanceDB index. Run `uv run pytest` in `ai/`.

See the [product overview](PRODUCT.md) and [requirements](PRD-BRD.md) for design goals. Discuss contributions with the maintainer first and include verification results. This repository has no published license.
