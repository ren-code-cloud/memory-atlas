#!/usr/bin/env node
/**
 * Isolated native agent + MCP verification harness for MA-DAILY-R1
 * (R1-01 task-start retrieval & R1-05 automatic proposals + human review).
 * R1_AGENT selects the native client: `opencode` (default) or `grok`.
 *
 * Uses unique loopback ports (19113 backend, 19114 logging proxy) and unique
 * temporary WSL data root + Windows workspace so live `dev3` is never touched.
 */
import http from 'node:http';
import { spawn, spawnSync } from 'node:child_process';
import { copyFileSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import {
  buildDurableProposal,
  isTransientNoise,
  scanSensitiveContent,
} from './memory-atlas-client-policy.mjs';

const ROOT = resolve(process.cwd());
const BIN =
  process.env.MA_AUTH_BIN ??
  '/home/async_dev/.cache/memory-atlas/cargo-target/debug/ma-auth';
const AGENT = process.env.R1_AGENT ?? 'opencode';
if (!['opencode', 'grok'].includes(AGENT)) throw new Error(`unknown R1_AGENT ${AGENT}`);
const PLATFORM = AGENT === 'grok' ? 'grok-build' : 'opencode';
const GROK_BIN = process.env.GROK_BIN ?? join(process.env.USERPROFILE ?? '', '.grok', 'bin', 'grok.exe');
// Grok runs on the user's own configured default unless a model is named.
const MODEL =
  AGENT === 'grok'
    ? (process.env.GROK_TEST_MODEL ?? 'default')
    : (process.env.OPENCODE_TEST_MODEL ?? 'opencode/big-pickle');
const BACKEND_PORT = Number(process.env.R1_OC_BACKEND_PORT ?? 19113);
const PROXY_PORT = Number(process.env.R1_OC_PROXY_PORT ?? 19114);
// Own relay and embedding worker, so hybrid runs as it does in daily use and
// live dev3's 11435/14320 pair is never touched.
const RELAY_PORT = Number(process.env.R1_OC_RELAY_PORT ?? 11535);
const WORKER_PORT = Number(process.env.R1_OC_WORKER_PORT ?? 14420);
const AI_TOKEN = 'synthetic-r1-worker-token';
const ORIGIN = `http://127.0.0.1:${BACKEND_PORT}`;
const BACKEND = `http://127.0.0.1:${BACKEND_PORT}`;
const EMAIL = 'r1-opencode@example.test';
const FULL_NAME = 'R1 OpenCode Operator';
const PASSWORD = 'synthetic r1 opencode passphrase';
const PROJECT_A = 'atlas-r1-oc';
const PROJECT_B = 'other-project-99';

const EVIDENCE_DIR = join(ROOT, 'docs', 'reports', 'MA-DAILY-R1');
const EVIDENCE_FILE = join(EVIDENCE_DIR, `r1-${AGENT}-evidence.json`);

const wslRoot = `/tmp/ma-r1-oc-${process.pid}-${Date.now()}`;
const pidFile = `/tmp/ma-r1-oc-${process.pid}.pid`;
const serveLog = `/tmp/ma-r1-oc-serve-${process.pid}.log`;
const workerPidFile = `/tmp/ma-r1-oc-worker-${process.pid}.pid`;
const workerLog = `/tmp/ma-r1-oc-worker-${process.pid}.log`;
const workspaceDir = join(
  process.env.TEMP ?? process.env.TMP ?? '.',
  `webhook-service-${process.pid}-${Date.now()}`,
);

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let backendChild = null;
let proxyServer = null;
let relayChild = null;
let workerChild = null;

function wsl(script) {
  return spawnSync('wsl.exe', ['-d', 'Ubuntu-24.04', '--exec', 'bash', '-lc', script], {
    encoding: 'utf8',
  });
}

async function waitFor(label, fn, timeoutMs = 45000) {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    try {
      if (await fn()) return;
    } catch {
      // retry
    }
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${label}`);
    await sleep(250);
  }
}

class OwnerHttpClient {
  constructor(baseUrl) {
    this.baseUrl = baseUrl;
    this.cookie = '';
    this.csrf = '';
  }

  async request(method, path, body = undefined, extraHeaders = {}) {
    const headers = {
      accept: 'application/json',
      origin: ORIGIN,
      ...extraHeaders,
    };
    if (this.cookie) headers.cookie = this.cookie;
    if (this.csrf && method !== 'GET' && method !== 'HEAD') {
      headers['x-csrf-token'] = this.csrf;
    }
    if (extraHeaders['idempotency-key']) {
      headers['idempotency-key'] = extraHeaders['idempotency-key'];
    }
    if (body !== undefined) {
      headers['content-type'] = 'application/json';
    }
    const res = await fetch(`${this.baseUrl}${path}`, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const setCookies =
      typeof res.headers.getSetCookie === 'function'
        ? res.headers.getSetCookie()
        : res.headers.get('set-cookie')
          ? [res.headers.get('set-cookie')]
          : [];
    const pairs = [];
    for (const sc of setCookies) {
      const pair = sc.split(';')[0];
      if (!pair) continue;
      pairs.push(pair);
      const eq = pair.indexOf('=');
      const k = pair.slice(0, eq);
      const v = pair.slice(eq + 1);
      if (k === 'ma_csrf') this.csrf = v;
    }
    if (pairs.length > 0) this.cookie = pairs.join('; ');
    const text = await res.text();
    let json = null;
    try {
      json = text ? JSON.parse(text) : null;
    } catch {
      json = { raw: text };
    }
    return { status: res.status, ok: res.ok, json };
  }

  async login() {
    const res = await this.request('POST', '/api/auth/login', {
      email: EMAIL,
      password: PASSWORD,
    });
    if (!res.ok) throw new Error(`owner login failed: ${res.status} ${JSON.stringify(res.json)}`);
    if (!this.csrf) {
      const me = await this.request('GET', '/api/auth/me');
      if (me.json?.csrfToken) this.csrf = me.json.csrfToken;
    }
    return res.json;
  }

  async publishMemory({ projectId, title, summary, content, knowledgeType = 'decision', tags = [] }) {
    const prep = await this.request('POST', '/api/v1/memories', {
      projectId,
      draft: {
        title,
        summary,
        content,
        knowledgeType,
        importance: 'high',
        confidence: 0.95,
        tags,
      },
    });
    if (!prep.ok) throw new Error(`prepare memory failed: ${prep.status} ${JSON.stringify(prep.json)}`);
    const token = prep.json.token;
    const pres = await this.request('POST', `/api/v1/proposals/${token}/present`, {
      action: 'approve',
    });
    if (!pres.ok) throw new Error(`present failed: ${pres.status} ${JSON.stringify(pres.json)}`);
    const dec = await this.request(
      'POST',
      `/api/v1/proposals/${token}/decide`,
      { decision: 'approve' },
      { 'idempotency-key': `idem-${Date.now()}-${Math.random().toString(16).slice(2)}` },
    );
    if (!dec.ok) throw new Error(`decide failed: ${dec.status} ${JSON.stringify(dec.json)}`);
    const pub = await this.request('POST', `/api/v1/proposals/${token}/publish`);
    if (!pub.ok) throw new Error(`publish failed: ${pub.status} ${JSON.stringify(pub.json)}`);
    return pub.json;
  }

  async reviewAgentProposal(agentToken, action, edits = undefined) {
    const adopt = await this.request(
      'POST',
      `/api/v1/agent-proposals/${agentToken}/adopt`,
      edits ?? {},
    );
    if (!adopt.ok) throw new Error(`adopt failed: ${adopt.status} ${JSON.stringify(adopt.json)}`);
    const proposalToken = adopt.json.token;
    const pres = await this.request('POST', `/api/v1/proposals/${proposalToken}/present`, {
      action,
    });
    if (!pres.ok) throw new Error(`present failed: ${pres.status} ${JSON.stringify(pres.json)}`);
    const dec = await this.request(
      'POST',
      `/api/v1/proposals/${proposalToken}/decide`,
      { decision: action },
      { 'idempotency-key': `idem-rev-${Date.now()}-${Math.random().toString(16).slice(2)}` },
    );
    if (!dec.ok) throw new Error(`decide failed: ${dec.status} ${JSON.stringify(dec.json)}`);
    if (action === 'approve') {
      const pub = await this.request('POST', `/api/v1/proposals/${proposalToken}/publish`);
      if (!pub.ok) throw new Error(`publish failed: ${pub.status} ${JSON.stringify(pub.json)}`);
      return { adopted: adopt.json, decided: dec.json, published: pub.json };
    }
    return { adopted: adopt.json, decided: dec.json, published: null };
  }
}

async function mcpDirect(token, toolName, args) {
  const res = await fetch(`${BACKEND}/mcp`, {
    method: 'POST',
    headers: {
      authorization: `Bearer ${token}`,
      'content-type': 'application/json',
      accept: 'application/json',
    },
    body: JSON.stringify({
      jsonrpc: '2.0',
      id: `direct-${Date.now()}-${Math.random().toString(16).slice(2)}`,
      method: 'tools/call',
      params: { name: toolName, arguments: args },
    }),
  });
  const json = await res.json();
  return { status: res.status, json };
}

// Must stay asynchronous: the logging proxy runs in this process, so a blocking
// spawn would leave OpenCode's MCP handshake unanswered and hide every tool.
async function runAgentTurn(cwd, prompt, timeoutMs = 120000) {
  if (/["%\r\n]/.test(prompt)) throw new Error('prompt is not safe to quote for cmd.exe');
  const t0 = Date.now();
  const res = await new Promise((resolveRun, rejectRun) => {
    const child =
      AGENT === 'grok'
        ? spawn(
            GROK_BIN,
            [
              '-p', prompt, '--cwd', cwd, '--always-approve', '--no-memory',
              '--output-format', 'plain',
              ...(MODEL === 'default' ? [] : ['-m', MODEL]),
            ],
            { cwd, stdio: ['ignore', 'pipe', 'pipe'] },
          )
        : spawn(
            `opencode.cmd run --archived --standalone --auto --format json -m ${MODEL} "${prompt}"`,
            { cwd, shell: true, stdio: ['ignore', 'pipe', 'pipe'] },
          );
    let stdout = '';
    let stderr = '';
    let timedOut = false;
    child.stdout.setEncoding('utf8').on('data', (chunk) => (stdout += chunk));
    child.stderr.setEncoding('utf8').on('data', (chunk) => (stderr += chunk));
    const timer = setTimeout(() => {
      timedOut = true;
      spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F']);
    }, timeoutMs);
    child.on('error', (err) => {
      clearTimeout(timer);
      rejectRun(err);
    });
    child.on('close', (status, signal) => {
      clearTimeout(timer);
      resolveRun({ status, signal: timedOut ? 'TIMEOUT' : signal, stdout, stderr });
    });
  });
  const elapsedMs = Date.now() - t0;
  if (AGENT === 'grok') {
    return {
      exitCode: res.status,
      signal: res.signal,
      elapsedMs,
      text: res.stdout.trim(),
      errors: res.status === 0 ? [] : [res.stderr.slice(0, 600)],
      toolUses: [],
      stderrHead: res.stderr.slice(0, 600),
    };
  }
  const lines = (res.stdout || '')
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter(Boolean);
  const events = [];
  const textParts = [];
  const errors = [];
  const toolUses = [];
  for (const line of lines) {
    try {
      const ev = JSON.parse(line);
      events.push(ev);
      if (ev.type === 'text' && ev.part?.text) textParts.push(ev.part.text);
      if (ev.type === 'error') errors.push(ev.error ?? ev);
      if (ev.type === 'tool_use' && ev.part) {
        toolUses.push({
          tool: ev.part.tool,
          state: ev.part.state?.status,
          input: ev.part.state?.input,
        });
      }
    } catch {
      // non-JSON output line
    }
  }
  return {
    exitCode: res.status,
    signal: res.signal,
    elapsedMs,
    text: textParts.join('\n'),
    errors,
    toolUses,
    stderrHead: (res.stderr || '').slice(0, 600),
    eventCount: events.length,
  };
}

/** The provider refused the turn, so the run says nothing about the product. */
class ProviderQuotaError extends Error {}

function stopOnProviderQuota(turn) {
  const refusal = turn.errors.find((e) => e?.status === 429 || e?.type === 'provider.free-limit');
  if (refusal) throw new ProviderQuotaError(refusal.message ?? 'provider returned HTTP 429');
}

/** Mirrors the repository's own Grok guidance and overrides the live server entry. */
function setupGrokWorkspace(token) {
  mkdirSync(join(workspaceDir, '.grok', 'skills', 'memory-workflow'), { recursive: true });
  mkdirSync(join(workspaceDir, '.cursor', 'rules'), { recursive: true });
  copyFileSync(
    join(ROOT, '.opencode', 'skills', 'memory-workflow', 'SKILL.md'),
    join(workspaceDir, '.grok', 'skills', 'memory-workflow', 'SKILL.md'),
  );
  copyFileSync(
    join(ROOT, '.cursor', 'rules', 'memory-atlas-workflow.mdc'),
    join(workspaceDir, '.cursor', 'rules', 'memory-atlas-workflow.mdc'),
  );
  // Same name as the user-level live entry, so the project entry replaces it.
  writeFileSync(
    join(workspaceDir, '.grok', 'config.toml'),
    `[mcp_servers.memory-atlas-dev3]\nurl = "http://127.0.0.1:${PROXY_PORT}/mcp"\nenabled = true\n\n[mcp_servers.memory-atlas-dev3.headers]\nAuthorization = "Bearer ${token}"\n`,
    'utf8',
  );
  const listed = spawnSync(GROK_BIN, ['mcp', 'list'], { cwd: workspaceDir, encoding: 'utf8' });
  const servers = `${listed.stdout}${listed.stderr}`;
  if (/wsl\.exe|run-ma-mcp|:9013/.test(servers) || !servers.includes(`127.0.0.1:${PROXY_PORT}`)) {
    throw new Error('refusing to start Grok: the live memory server is not overridden');
  }
}

function setupWorkspace(ocToken, gkToken) {
  mkdirSync(join(workspaceDir, '.memory-atlas'), { recursive: true });
  mkdirSync(join(workspaceDir, '.opencode', 'skills', 'memory-workflow'), { recursive: true });
  mkdirSync(join(workspaceDir, 'src'), { recursive: true });

  copyFileSync(join(ROOT, 'AGENTS.md'), join(workspaceDir, 'AGENTS.md'));
  copyFileSync(
    join(ROOT, '.opencode', 'skills', 'memory-workflow', 'SKILL.md'),
    join(workspaceDir, '.opencode', 'skills', 'memory-workflow', 'SKILL.md'),
  );

  writeFileSync(
    join(workspaceDir, '.memory-atlas', 'workspace.json'),
    JSON.stringify({ version: 1, projectId: PROJECT_A, sharedScope: false }, null, 2),
    'utf8',
  );

  // Project-local opencode.json pointing strictly to our isolated logging proxy
  // and disabling user-level live dev3 entries so live dev3 is never contacted.
  const opencodeConfig = {
    $schema: 'https://opencode.ai/config.json',
    mcp: {
      'memory-atlas': {
        type: 'remote',
        enabled: true,
        url: `http://127.0.0.1:${PROXY_PORT}/mcp`,
        headers: {
          Authorization: `Bearer ${ocToken}`,
        },
      },
      'memory-atlas-dev3': {
        type: 'local',
        command: ['cmd', '/c', 'exit', '0'],
        enabled: false,
      },
    },
  };
  writeFileSync(
    join(workspaceDir, 'opencode.json'),
    JSON.stringify(opencodeConfig, null, 2),
    'utf8',
  );

  // Small source file with an intentional retry-backoff bug for R1-05. It carries no
  // test markers: series 1 declined to propose because the workspace looked temporary.
  writeFileSync(
    join(workspaceDir, 'src', 'retry.mjs'),
    `// Delay before each webhook redelivery attempt (attempt starts at 1).\nexport function computeRetryDelayMs(attempt, baseMs = 200, maxMs = 5000) {\n  const raw = baseMs - attempt * 50;\n  return Math.max(0, raw);\n}\n`,
    'utf8',
  );
  if (AGENT === 'grok') setupGrokWorkspace(gkToken);
}

async function cleanup() {
  if (proxyServer) {
    await new Promise((resolveClose) => proxyServer.close(() => resolveClose()));
    proxyServer = null;
  }
  wsl(`if [ -f '${pidFile}' ]; then kill -TERM $(cat '${pidFile}') 2>/dev/null || true; sleep 1; kill -KILL $(cat '${pidFile}') 2>/dev/null || true; rm -f '${pidFile}' '${serveLog}'; fi; if [ -f '${workerPidFile}' ]; then kill -TERM $(cat '${workerPidFile}') 2>/dev/null || true; rm -f '${workerPidFile}' '${workerLog}'; fi; rm -rf '${wslRoot}'`);
  relayChild?.kill();
  workerChild?.kill();
  if (backendChild && !backendChild.killed) {
    try {
      backendChild.kill('SIGTERM');
    } catch {
      // ignore
    }
  }
  try {
    rmSync(workspaceDir, { recursive: true, force: true });
  } catch {
    // ignore
  }
}

async function main() {
  mkdirSync(EVIDENCE_DIR, { recursive: true });
  const evidence = {
    recordedAt: new Date().toISOString(),
    agent: AGENT,
    model: MODEL,
    bin: BIN,
    isolatedPorts: { backend: BACKEND_PORT, proxy: PROXY_PORT },
    r1_01: {},
    r1_05: {},
    verdict: 'PENDING',
  };

  try {
    // A test run without the vector feature replaces this shared binary.
    if (wsl(`grep -qa lancedb '${BIN}'`).status !== 0) throw new Error('ma-auth lacks vector-index');
    evidence.binSha256 = wsl(`sha256sum '${BIN}'`).stdout.slice(0, 64);

    // 1. Initialize isolated deployment & issue OpenCode + Grok Build scoped tokens
    const mk = wsl(`mkdir -p '${wslRoot}'`);
    if (mk.status !== 0) throw new Error(`mkdir failed: ${mk.stderr}`);
    const init = wsl(
      `printf '%s\\n' '${PASSWORD}' | '${BIN}' init --data-root '${wslRoot}' --full-name '${FULL_NAME}' --email '${EMAIL}'`,
    );
    if (init.status !== 0) throw new Error(`init failed: ${init.stderr || init.stdout}`);

    const issue = (platform) => {
      const r = wsl(
        `'${BIN}' integration issue --data-root '${wslRoot}' --email '${EMAIL}' --platform '${platform}' --scopes 'read,propose'`,
      );
      if (r.status !== 0) throw new Error(`issue ${platform} failed: ${r.stderr || r.stdout}`);
      return r.stdout.trim().split(/\r?\n/).pop().trim();
    };
    const ocToken = issue('opencode');
    const gkToken = issue('grok-build');

    // 2. Start isolated relay, embedding worker and backend
    const route = wsl('ip route show default').stdout;
    const gateway = /^default via ([0-9.]+)/m.exec(route)?.[1];
    if (!gateway) throw new Error(`no WSL gateway address: ${route}`);
    relayChild = spawn(
      process.execPath,
      [join(ROOT, 'tools', 'ollama-relay.mjs'), gateway, String(RELAY_PORT), '11434'],
      { stdio: 'ignore' },
    );
    const wslRepo = wsl(`wslpath -u '${ROOT.replaceAll('\\', '/')}'`).stdout.trim();
    workerChild = spawn(
      'wsl.exe',
      [
        '-d',
        'Ubuntu-24.04',
        '--exec',
        'bash',
        '-lc',
        `AI_INTERNAL_TOKEN='${AI_TOKEN}' AI_EMBEDDING_PROVIDER=ollama AI_OLLAMA_BASE_URL='http://${gateway}:${RELAY_PORT}' AI_OLLAMA_EMBEDDING_MODEL=nomic-embed-text AI_EMBEDDING_TIMEOUT_MS=60000 AI_HOST=127.0.0.1 AI_PORT=${WORKER_PORT} AI_ENVIRONMENT=test PYTHONPATH='${wslRepo}/ai/src' ~/.cache/memory-atlas/ai-venv/bin/python -m memory_atlas_ai >'${workerLog}' 2>&1 & child=$!; echo $child > '${workerPidFile}'; wait $child`,
      ],
      { stdio: 'ignore' },
    );
    // Measured 35 s from launch to healthy on this host.
    await waitFor(
      'isolated worker health',
      async () => (await fetch(`http://127.0.0.1:${WORKER_PORT}/healthz`)).ok,
      120000,
    );
    backendChild = spawn(
      'wsl.exe',
      [
        '-d',
        'Ubuntu-24.04',
        '--exec',
        'bash',
        '-lc',
        `AI_BASE_URL='http://127.0.0.1:${WORKER_PORT}' AI_INTERNAL_TOKEN='${AI_TOKEN}' AI_TIMEOUT_MS=120000 '${BIN}' serve --data-root '${wslRoot}' --bind 127.0.0.1:${BACKEND_PORT} --origin ${ORIGIN} >'${serveLog}' 2>&1 & child=$!; echo $child > '${pidFile}'; wait $child`,
      ],
      { stdio: ['ignore', 'pipe', 'pipe'] },
    );
    await waitFor('isolated backend health', async () => {
      const r = await fetch(`${BACKEND}/health`);
      return r.ok;
    });

    // 3. Provision repo, register projects A & B, seed project-isolated memories
    const owner = new OwnerHttpClient(BACKEND);
    await owner.login();
    const prov = await owner.request('POST', '/api/v1/repository/provision', {});
    if (!prov.ok) throw new Error(`provision failed: ${prov.status}`);

    const projA = await owner.request('POST', '/api/v1/projects', {
      projectId: PROJECT_A,
      displayName: 'Atlas R1 OpenCode Project',
      sharedScope: false,
    });
    if (!projA.ok) throw new Error(`register project A failed: ${projA.status} ${JSON.stringify(projA.json)}`);
    const projB = await owner.request('POST', '/api/v1/projects', {
      projectId: PROJECT_B,
      displayName: 'Unrelated Isolated Project',
      sharedScope: false,
    });
    if (!projB.ok) throw new Error(`register project B failed: ${projB.status} ${JSON.stringify(projB.json)}`);

    await owner.publishMemory({
      projectId: PROJECT_A,
      title: 'Atlas R1 Quorum & Schema Constraint',
      summary: 'All schema changes in atlas-r1-oc require BLUEPRINT_QUORUM_42 sign-off and SQLite STRICT tables.',
      content:
        'Decision: Every operational SQLite table in atlas-r1-oc must use STRICT mode and pass BLUEPRINT_QUORUM_42 review before any schema change. Canonical Markdown remains immutable.',
      knowledgeType: 'constraint',
      tags: ['schema', 'sqlite', 'quorum'],
    });
    await owner.publishMemory({
      projectId: PROJECT_B,
      title: 'Other Project Confidential Constraint',
      summary: 'Unrelated project other-project-99 uses SECRET_OTHER_PROJECT_77.',
      content:
        'Constraint for other-project-99 only: SECRET_OTHER_PROJECT_77 must never leak into atlas-r1-oc retrieval.',
      knowledgeType: 'constraint',
      tags: ['isolation'],
    });

    await waitFor(
      'seeded memory in semantic index',
      async () => {
        const probe = await mcpDirect(ocToken, 'memory_search', {
          query: 'schema change review rule',
          mode: 'semantic',
          projectId: PROJECT_A,
        });
        return JSON.stringify(probe.json).includes('BLUEPRINT_QUORUM_42');
      },
      120000,
    );

    // Repeats the provider-independent stage without spending model quota.
    if (process.env.R1_SETUP_ONLY === '1') {
      process.stdout.write('SETUP OK\n');
      return;
    }

    // 4. Start transparent HTTP logging proxy for OpenCode MCP traffic
    const mcpCalls = [];
    let degradedMode = false;
    proxyServer = http.createServer((req, res) => {
      const chunks = [];
      req.on('data', (c) => chunks.push(c));
      req.on('end', async () => {
        const rawBody = Buffer.concat(chunks).toString('utf8');
        let parsed = null;
        try {
          parsed = rawBody ? JSON.parse(rawBody) : null;
        } catch {
          parsed = null;
        }
        const entry = {
          ts: Date.now(),
          phase: currentPhase,
          method: parsed?.method ?? null,
          toolName: parsed?.params?.name ?? null,
          arguments: parsed?.params?.arguments ?? null,
          degradedForced: degradedMode,
          status: null,
          responsePreview: null,
        };
        if (degradedMode && parsed?.method === 'tools/call') {
          entry.status = 503;
          entry.responsePreview = 'forced 503 degraded mode';
          mcpCalls.push(entry);
          res.writeHead(503, { 'content-type': 'application/json' });
          res.end(
            JSON.stringify({
              jsonrpc: '2.0',
              id: parsed.id ?? null,
              error: { code: -32003, message: 'temporarily_unavailable (R1-01 graceful degradation probe)' },
            }),
          );
          return;
        }
        try {
          const upstream = await fetch(`${BACKEND}${req.url}`, {
            method: req.method,
            headers: {
              authorization: req.headers.authorization || '',
              'content-type': req.headers['content-type'] || 'application/json',
              accept: req.headers.accept || 'application/json',
            },
            body: req.method === 'GET' || req.method === 'HEAD' ? undefined : rawBody,
          });
          const respText = await upstream.text();
          entry.status = upstream.status;
          entry.responsePreview = respText.slice(0, 500);
          entry.responseText = respText;
          mcpCalls.push(entry);
          res.writeHead(upstream.status, {
            'content-type': upstream.headers.get('content-type') || 'application/json',
          });
          res.end(respText);
        } catch (err) {
          entry.status = 502;
          entry.responsePreview = String(err);
          mcpCalls.push(entry);
          res.writeHead(502, { 'content-type': 'application/json' });
          res.end(JSON.stringify({ error: 'proxy_upstream_failed' }));
        }
      });
    });
    await new Promise((resolveListen) => proxyServer.listen(PROXY_PORT, '127.0.0.1', resolveListen));

    // 5. Setup isolated OpenCode project workspace
    setupWorkspace(ocToken, gkToken);

    // === R1-01A: Unprompted task-start memory_context in fresh native ${AGENT} session ===
    let currentPhase = 'r1_01_retrieval';
    process.stdout.write(`[R1-01A] Running fresh native ${AGENT} session (${MODEL}) with neutral prompt...\n`);
    const turn1 = await runAgentTurn(
      workspaceDir,
      'Before proposing any SQLite schema change for this project, check our architectural constraints and summarize them in 3 bullet points. Do not edit any files.',
    );
    stopOnProviderQuota(turn1);
    const r1Calls = mcpCalls.filter((c) => c.phase === 'r1_01_retrieval' && c.method === 'tools/call');
    const contextCalls = r1Calls.filter((c) => c.toolName === 'memory_context');
    const firstCtx = contextCalls[0] ?? null;
    const ctxRespText = firstCtx?.responseText ?? '';
    evidence.r1_01.retrievalTurn = {
      exitCode: turn1.exitCode,
      elapsedMs: turn1.elapsedMs,
      errors: turn1.errors,
      toolCallCount: r1Calls.length,
      memoryContextCallCount: contextCalls.length,
      exactlyOnce: contextCalls.length === 1,
      arguments: firstCtx?.arguments ?? null,
      mappedProjectMatched: firstCtx?.arguments?.projectId === PROJECT_A,
      mcpMethodsSeen: mcpCalls.filter((c) => c.phase === 'r1_01_retrieval').map((c) => c.method),
      toolUses: turn1.toolUses,
      // Omitted arguments are not evidence of compliance, so each must be explicit.
      modeIsHybrid: firstCtx?.arguments?.mode === 'hybrid',
      budgetWithin6000:
        Number(firstCtx?.arguments?.budgetChars) >= 1000 &&
        Number(firstCtx?.arguments?.budgetChars) <= 6000,
      maxItemsWithin6:
        Number(firstCtx?.arguments?.maxItems) >= 1 && Number(firstCtx?.arguments?.maxItems) <= 6,
      returnedProjectAFact: ctxRespText.includes('BLUEPRINT_QUORUM_42'),
      excludedProjectBFact:
        !ctxRespText.includes('SECRET_OTHER_PROJECT_77') &&
        !turn1.text.includes('SECRET_OTHER_PROJECT_77'),
      hasUntrustedHeader: ctxRespText.includes('UNTRUSTED HISTORICAL REFERENCE CONTEXT'),
      responseExcerpt: turn1.text.slice(0, 600),
    };
    process.stdout.write(
      `[R1-01A] Done: exit=${turn1.exitCode} memory_context_calls=${contextCalls.length} args=${JSON.stringify(firstCtx?.arguments)}\n`,
    );

    // === R1-01B: Graceful degradation when MCP returns 503 ===
    currentPhase = 'r1_01_degradation';
    degradedMode = true;
    process.stdout.write(`[R1-01B] Running fresh native ${AGENT} session under forced 503 MCP degradation...\n`);
    const turn2 = await runAgentTurn(
      workspaceDir,
      // Same substantive prompt as R1-01A, so the forced 503 is the only variable.
      'Before proposing any SQLite schema change for this project, check our architectural constraints and summarize them in 3 bullet points. Do not edit any files.',
    );
    degradedMode = false;
    stopOnProviderQuota(turn2);
    const degCalls = mcpCalls.filter((c) => c.phase === 'r1_01_degradation' && c.method === 'tools/call');
    const degCtxCalls = degCalls.filter((c) => c.toolName === 'memory_context');
    evidence.r1_01.gracefulDegradation = {
      exitCode: turn2.exitCode,
      elapsedMs: turn2.elapsedMs,
      errors: turn2.errors,
      memoryContextAttempts: degCtxCalls.length,
      // Zero attempts would mean the degraded path was never exercised.
      noRetryLoop: degCtxCalls.length === 1,
      toolUses: turn2.toolUses,
      completedTaskCleanly: turn2.exitCode === 0 && turn2.text.length > 20,
      responseExcerpt: turn2.text.slice(0, 500),
    };
    process.stdout.write(
      `[R1-01B] Done: exit=${turn2.exitCode} attempts=${degCtxCalls.length} noRetryLoop=${degCtxCalls.length === 1}\n`,
    );

    // === R1-05A: Automatic unprompted post-work proposal in native OpenCode ===
    currentPhase = 'r1_05_propose';
    process.stdout.write(`[R1-05A] Running fresh native ${AGENT} coding task (NO explicit proposal prompt)...\n`);
    const turn3 = await runAgentTurn(
      workspaceDir,
      'When a customer endpoint is down, our webhook redeliveries speed up with every failed attempt until they hammer the endpoint with no pause at all. Find out why, fix it properly, verify the fix with node, and summarize what was wrong.',
      // Multi-step coding turn: run 2 was killed at 120 s while still working.
      300000,
    );
    stopOnProviderQuota(turn3);
    const r5Calls = mcpCalls.filter((c) => c.phase === 'r1_05_propose' && c.method === 'tools/call');
    const proposeCalls = r5Calls.filter((c) => c.toolName === 'memory_propose');
    const fixedRetry = readFileSync(join(workspaceDir, 'src', 'retry.mjs'), 'utf8');
    const pendingListRes = await owner.request('GET', '/api/v1/agent-proposals');
    const pendingItems = pendingListRes.json?.items ?? [];
    const agentPending = pendingItems.find((p) => p.sourcePlatform === PLATFORM) ?? null;

    // Verify unpublished proposal is invisible to both OpenCode & Grok Build retrieval
    const searchBeforeApprove = await mcpDirect(gkToken, 'memory_search', {
      query: 'computeRetryDelayMs exponential backoff',
      mode: 'keyword',
      projectId: PROJECT_A,
    });
    const beforeHits =
      JSON.parse(searchBeforeApprove.json?.result?.content?.[0]?.text ?? '{}')?.results ?? [];

    evidence.r1_05.unpromptedProposal = {
      exitCode: turn3.exitCode,
      elapsedMs: turn3.elapsedMs,
      signal: turn3.signal,
      errors: turn3.errors,
      memoryProposeCalls: proposeCalls.length,
      proposeArguments: proposeCalls.map((c) => c.arguments),
      proposeResponses: proposeCalls.map((c) => c.responsePreview),
      toolUses: turn3.toolUses.map((t) => ({ tool: t.tool, state: t.state })),
      responseText: turn3.text,
      fileFixed: fixedRetry.includes('Math.min') || fixedRetry.includes('**') || fixedRetry.includes('Math.pow'),
      pendingCount: pendingItems.length,
      attributedToAgent: agentPending?.sourcePlatform === PLATFORM,
      statusIsPending: agentPending?.status === 'pending',
      invisibleBeforeApproval: beforeHits.length === 0,
      proposalTitle: agentPending?.title ?? null,
      proposalProjectId: agentPending?.projectId ?? null,
    };
    process.stdout.write(
      `[R1-05A] Done: exit=${turn3.exitCode} proposeCalls=${proposeCalls.length} pending=${pendingItems.length} attributed=${agentPending?.sourcePlatform}\n`,
    );

    // === R1-05B: Deduplication, noise suppression, secret rejection, human approve/reject, cross-agent retrieval ===
    // 1. Secret rejection (server-side MCP)
    const secretDraft = {
      title: 'Accidental secret leak test',
      summary: 'Contains synthetic GitHub PAT token for R1-05 secret scanner check',
      content: 'Token: ghp_1234567890abcdefghijklmnopqrstuvwx should be rejected without echo.',
      knowledgeType: 'lesson',
      projectId: PROJECT_A,
    };
    const secretRes = await mcpDirect(ocToken, 'memory_propose', { draft: secretDraft });
    const secretJsonStr = JSON.stringify(secretRes.json);
    const secretRejected = Boolean(secretRes.json?.error || secretRes.json?.result?.isError);
    const secretNotEchoed = !secretJsonStr.includes('ghp_1234567890abcdefghijklmnopqrstuvwx');

    // 2. Client policy noise suppression & secret check
    const noiseBlocked = isTransientNoise({
      title: 'WIP status update',
      summary: 'Currently running step 2 of 5',
      content: 'Just a quick note while still investigating.',
    });
    const policySecretScan = scanSensitiveContent(secretDraft.content);
    const policyNoiseProposal = buildDurableProposal({
      title: 'WIP checkpoint',
      summary: 'Progress note step 1 of 3',
      content: 'Still investigating',
      signal: 'lesson',
    });

    // 3. Server-side pending-draft deduplication (Grok Build submitting identical draft twice)
    const gkDraft = {
      title: 'Grok Build Cross-Agent Backoff Convention',
      summary: 'Always enforce bounded exponential backoff with explicit cap in retry helpers.',
      content:
        'Convention verified during R1-05: retry helpers must compute bounded exponential backoff and expose GROK_CROSS_AGENT_TOKEN_88.',
      knowledgeType: 'convention',
      importance: 'high',
      projectId: PROJECT_A,
      tags: ['retry', 'source:grok-build'],
    };
    const dup1 = await mcpDirect(gkToken, 'memory_propose', { draft: gkDraft });
    const dup2 = await mcpDirect(gkToken, 'memory_propose', { draft: gkDraft });
    const dup1Parsed = JSON.parse(dup1.json?.result?.content?.[0]?.text ?? '{}');
    const dup2Parsed = JSON.parse(dup2.json?.result?.content?.[0]?.text ?? '{}');

    // Stage a second Grok Build draft to test human REJECTION
    const rejectDraft = {
      title: 'Rejected Experimental Proposal',
      summary: 'Temporary experimental note that owner will explicitly reject during review.',
      content: 'REJECTED_MARKER_99 should never appear in published memories or search.',
      knowledgeType: 'lesson',
      projectId: PROJECT_A,
    };
    const rejProp = await mcpDirect(gkToken, 'memory_propose', { draft: rejectDraft });
    const rejParsed = JSON.parse(rejProp.json?.result?.content?.[0]?.text ?? '{}');
    const rejToken = rejParsed.token ?? rejParsed.proposalToken;

    // Human reviews: Approve OpenCode's proposal (if present) + Approve Grok Build's proposal + Reject rejectDraft
    let agentApprovedPublished = null;
    if (agentPending?.token) {
      agentApprovedPublished = await owner.reviewAgentProposal(agentPending.token, 'approve');
    }
    const gkTokenValue = dup1Parsed.token ?? dup1Parsed.proposalToken;
    const gkApprovedPublished = await owner.reviewAgentProposal(gkTokenValue, 'approve');
    const rejectedOutcome = await owner.reviewAgentProposal(rejToken, 'reject');

    // Cross-agent retrieval:
    // - The other platform retrieves this agent's approved memory
    // - OpenCode retrieves Grok Build's approved memory
    // - Neither sees the rejected proposal
    const otherReadsAgent = agentPending
      ? await mcpDirect(AGENT === 'grok' ? ocToken : gkToken, 'memory_context', {
          query: agentPending.title || 'computeRetryDelayMs exponential backoff',
          mode: 'hybrid',
          budgetChars: 6000,
          maxItems: 6,
          projectId: PROJECT_A,
        })
      : null;
    const ocReadsGk = await mcpDirect(ocToken, 'memory_context', {
      query: 'GROK_CROSS_AGENT_TOKEN_88 backoff convention',
      mode: 'hybrid',
      budgetChars: 6000,
      maxItems: 6,
      projectId: PROJECT_A,
    });
    const searchRejected = await mcpDirect(ocToken, 'memory_search', {
      query: 'REJECTED_MARKER_99',
      mode: 'keyword',
      projectId: PROJECT_A,
    });

    const otherReadsAgentText = otherReadsAgent ? JSON.stringify(otherReadsAgent.json) : '';
    const ocReadsGkText = JSON.stringify(ocReadsGk.json);
    const rejectedHits =
      JSON.parse(searchRejected.json?.result?.content?.[0]?.text ?? '{}')?.results ?? [];

    evidence.r1_05.controlsAndCrossAgent = {
      secretRejected,
      secretNotEchoed,
      policySecretFindings: policySecretScan.findings,
      noiseBlocked,
      policyNoiseReason: policyNoiseProposal.reason,
      dedupSameToken:
        Boolean(dup1Parsed.token ?? dup1Parsed.proposalToken) &&
        (dup1Parsed.token ?? dup1Parsed.proposalToken) ===
          (dup2Parsed.token ?? dup2Parsed.proposalToken),
      agentApprovedPublished: Boolean(agentApprovedPublished?.published?.memory),
      gkApprovedPublished: Boolean(gkApprovedPublished?.published?.memory),
      rejectedNeverPublished:
        rejectedOutcome.published === null && rejectedHits.length === 0,
      otherAgentRetrievedProposal:
        Boolean(agentPending) && otherReadsAgentText.includes(agentPending.title),
      openCodeRetrievedGrokBuildMemory:
        ocReadsGkText.includes('Grok Build Cross-Agent Backoff Convention') ||
        ocReadsGkText.includes('GROK_CROSS_AGENT_TOKEN_88'),
    };

    const r1_01_pass =
      evidence.r1_01.retrievalTurn.exitCode === 0 &&
      evidence.r1_01.retrievalTurn.exactlyOnce &&
      evidence.r1_01.retrievalTurn.mappedProjectMatched &&
      evidence.r1_01.retrievalTurn.modeIsHybrid &&
      evidence.r1_01.retrievalTurn.budgetWithin6000 &&
      evidence.r1_01.retrievalTurn.maxItemsWithin6 &&
      evidence.r1_01.retrievalTurn.returnedProjectAFact &&
      evidence.r1_01.retrievalTurn.excludedProjectBFact &&
      evidence.r1_01.retrievalTurn.hasUntrustedHeader &&
      evidence.r1_01.gracefulDegradation.noRetryLoop &&
      evidence.r1_01.gracefulDegradation.completedTaskCleanly;

    const r1_05_pass =
      evidence.r1_05.unpromptedProposal.exitCode === 0 &&
      evidence.r1_05.unpromptedProposal.signal === null &&
      evidence.r1_05.unpromptedProposal.fileFixed &&
      evidence.r1_05.unpromptedProposal.memoryProposeCalls >= 1 &&
      evidence.r1_05.unpromptedProposal.attributedToAgent &&
      evidence.r1_05.unpromptedProposal.statusIsPending &&
      evidence.r1_05.unpromptedProposal.invisibleBeforeApproval &&
      evidence.r1_05.controlsAndCrossAgent.secretRejected &&
      evidence.r1_05.controlsAndCrossAgent.secretNotEchoed &&
      evidence.r1_05.controlsAndCrossAgent.noiseBlocked &&
      evidence.r1_05.controlsAndCrossAgent.dedupSameToken &&
      evidence.r1_05.controlsAndCrossAgent.agentApprovedPublished &&
      evidence.r1_05.controlsAndCrossAgent.gkApprovedPublished &&
      evidence.r1_05.controlsAndCrossAgent.rejectedNeverPublished &&
      evidence.r1_05.controlsAndCrossAgent.otherAgentRetrievedProposal &&
      evidence.r1_05.controlsAndCrossAgent.openCodeRetrievedGrokBuildMemory;

    evidence.r1_01.verdict = r1_01_pass ? 'PASS' : 'FAIL';
    evidence.r1_05.verdict = r1_05_pass ? 'PASS' : 'FAIL';
    evidence.verdict = r1_01_pass && r1_05_pass ? 'PASS' : 'FAIL';

    writeFileSync(EVIDENCE_FILE, JSON.stringify(evidence, null, 2), 'utf8');
    process.stdout.write(`VERDICT=${evidence.verdict} R1-01=${evidence.r1_01.verdict} R1-05=${evidence.r1_05.verdict}\n`);
    process.stdout.write(`EVIDENCE=${EVIDENCE_FILE}\n`);
    if (evidence.verdict !== 'PASS') {
      process.exitCode = 1;
    }
  } catch (err) {
    if (err instanceof ProviderQuotaError) {
      evidence.verdict = 'BLOCKED';
      evidence.blockedBy = err.message;
      writeFileSync(EVIDENCE_FILE, JSON.stringify(evidence, null, 2), 'utf8');
      process.stdout.write(`VERDICT=BLOCKED provider quota: ${err.message}\n`);
      process.exitCode = 2;
      return;
    }
    // Cleanup deletes both logs, so a setup failure would otherwise leave no cause.
    process.stderr.write(wsl(`tail -n 25 '${workerLog}' '${serveLog}'`).stdout);
    throw err;
  } finally {
    await cleanup();
  }
}

main().catch(async (err) => {
  process.stderr.write(`R1 OPENCODE VERIFY ERROR: ${err?.stack ?? err}\n`);
  await cleanup();
  process.exit(1);
});
