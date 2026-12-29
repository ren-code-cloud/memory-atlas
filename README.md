# Memory Atlas

**Created by Rey Jhon Capito**

Memory Atlas is a personal notebook for decisions you want to remember across AI chats. Write down what you chose and why. Later, find the note in your browser or ask your assistant to look it up before starting work.

**You control what gets saved.** An assistant can suggest a draft. Only you can approve it and publish it to your collection.

[Try your first memory](#your-first-memory) · [Install locally](#install-locally) · [Connect an assistant](#connect-an-assistant) · [Build an integration](#build-an-integration)

![Memory Atlas explorer showing a selected note and its connections](apps/web/public/Memory-Atlas-1.jpeg)

*The graph shows how notes relate to one another. You can also browse a list or search by keyword.*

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
2. **Set up your notebook.** Open **Overview**. If you see **Create my repository**, select it once. A repository is where Memory Atlas keeps your notes.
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

The personal app is under active development. Cursor and VS Code still need end-to-end verification in their graphical interfaces. Some files are currently local to the working tree. Check that your copy includes [ma-mcp](core/crates/ma-server/src/bin/ma-mcp.rs) and the personal API contract before starting.

- [Rust core](core/crates/) handles accounts, access, approvals and storage. Markdown files hold published notes. SQLite tracks accounts and operational details. Run `cargo test --locked --workspace` in `core/`.
- [Web app](apps/web/) provides the React interface. Run `pnpm test:frontend` or `pnpm build` from the project root.
- [Python worker](ai/) handles AI inference and embeddings. Search by meaning requires additional setup including the Rust `vector-index` feature and a rebuildable LanceDB index. Run `uv run pytest` in `ai/`.

See the [product overview](PRODUCT.md) and [requirements](PRD-BRD.md) for design goals. Discuss contributions with the maintainer first and include verification results. This repository has no published license.
