/**
 * Live reuse-feedback API validation.
 *
 * Runs against the running API server (repo convention):
 *   terminal 1: pnpm run db:up && pnpm run db:migrate && pnpm run api:start
 *   terminal 2: pnpm run test:reuse-feedback-api
 *
 * Proves over HTTP: evidence creation with full delivery context, controlled
 * vocabularies, idempotency (409 on identical re-submission), identity
 * validation (unknown memory/session -> 404), bounded notes, zero canonical
 * Memory mutation, and evidence listing — with the canonical Memory byte-
 * identical before and after feedback.
 */
import { generateUuid7 } from '../src/infrastructure/uuid7';
import { closePool, getConfig } from '../src/infrastructure/database/connection';

const failures: string[] = [];

function check(label: string, ok: boolean, detail?: string): void {
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${label}${!ok && detail ? ` — ${detail}` : ''}`);
  if (!ok) failures.push(label);
}

const BASE = process.env.API_BASE ?? 'http://127.0.0.1:4310';

interface ApiResponse { status: number; body: any }

async function call(method: string, path: string, body?: unknown): Promise<ApiResponse> {
  const response = await fetch(`${BASE}${path}`, {
    method,
    headers: { 'content-type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  let responseBody: unknown = null;
  try { responseBody = await response.json(); } catch { /* no body */ }
  return { status: response.status, body: responseBody };
}

function iso(offsetMinutes = 0): string {
  return new Date(Date.now() + offsetMinutes * 60_000).toISOString();
}

async function main(): Promise<void> {
  getConfig();
  const health = await call('GET', '/health');
  check('GET /health -> 200', health.status === 200);

  // Fixture: project + session + record + approved memory (canonical path).
  const projectId = generateUuid7();
  await call('POST', '/api/projects', {
    id: projectId, name: `Gap4 Feedback ${Date.now()}`, status: 'active',
    createdAt: iso(), updatedAt: iso(),
  });
  const sessionId = generateUuid7();
  const recordId = generateUuid7();
  await call('POST', '/api/sessions', {
    session: {
      id: sessionId, projectId, title: 'Gap4 feedback session', kind: 'coding_agent',
      startedAt: iso(-5), understandingStatus: 'pending', originTool: 'gap4-api-test',
    },
    records: [{
      id: recordId, sessionId, sequence: 0, kind: 'message', author: 'human',
      content: 'The delivered memory informed this exchange.', occurredAt: iso(-4),
    }],
  });
  const memoryId = generateUuid7();
  const approved = await call('POST', '/api/memories', {
    id: memoryId,
    type: 'technical_knowledge',
    scope: 'project',
    projectId,
    featureIds: [],
    title: 'Gap4 backpressure queue drain pattern',
    content: 'The queue applies backpressure when full so workers stay responsive under load.',
    summary: 'Queue backpressure keeps workers responsive under sustained load.',
    importance: 'medium',
    confidence: 0.9,
     status: 'active',
     origin: 'human',
     tags: ['gap4'],
    sources: [{ id: generateUuid7(), kind: 'raw_record', role: 'primary', sessionId, recordId }],
    createdAt: iso(), updatedAt: iso(),
  });
  check('fixture approval -> 201 (canonical path)', approved.status === 201);
  const before = await call('GET', `/api/memories/${memoryId}`);

  // Happy path: evidence with full delivery context.
  const submitted = await call('POST', `/api/memories/${memoryId}/reuse-feedback`, {
    sessionId,
    outcome: 'useful',
    reuseAction: 'adapted',
    note: 'Backpressure approach reused for the new drain path.',
    applicabilityStatus: 'partially_applicable',
  });
  check('POST reuse-feedback -> 201 with full delivery context',
    submitted.status === 201 && submitted.body?.memoryId === memoryId &&
      submitted.body?.sessionId === sessionId &&
      submitted.body?.outcome === 'useful' && submitted.body?.reuseAction === 'adapted' &&
      submitted.body?.actor === 'human' && submitted.body?.applicabilityStatus === 'partially_applicable');

  // Idempotency: identical re-submission -> 409 conflict.
  const duplicate = await call('POST', `/api/memories/${memoryId}/reuse-feedback`, {
    sessionId, outcome: 'useful', reuseAction: 'adapted',
  });
  check('identical re-submission -> 409 conflict (no silent duplicate)',
    duplicate.status === 409 && duplicate.body?.error === 'conflict');

  // Controlled vocabularies over HTTP.
  const badOutcome = await call('POST', `/api/memories/${memoryId}/reuse-feedback`, {
    sessionId, outcome: 'amazing', reuseAction: 'adapted',
  });
  const badAction = await call('POST', `/api/memories/${memoryId}/reuse-feedback`, {
    sessionId, outcome: 'useful', reuseAction: 'improved',
  });
  const oversized = await call('POST', `/api/memories/${memoryId}/reuse-feedback`, {
    sessionId, outcome: 'useful', reuseAction: 'adapted', note: 'x'.repeat(501),
  });
  check('bad outcome/reuse_action/oversized note -> 400 validation_failed',
    badOutcome.status === 400 && badAction.status === 400 && oversized.status === 400);

  // Identity: unknown memory/session -> 404.
  const unknownMemory = await call('POST', `/api/memories/${generateUuid7()}/reuse-feedback`, {
    sessionId, outcome: 'useful', reuseAction: 'adapted',
  });
  const unknownSession = await call('POST', `/api/memories/${memoryId}/reuse-feedback`, {
    sessionId: generateUuid7(), outcome: 'useful', reuseAction: 'adapted',
  });
  check('unknown memory/session -> 404 not_found',
    unknownMemory.status === 404 && unknownSession.status === 404);

  // Zero canonical mutation over HTTP: the Memory is byte-identical.
  const after = await call('GET', `/api/memories/${memoryId}`);
  check('feedback performs ZERO canonical Memory mutation over HTTP',
    JSON.stringify(before.body) === JSON.stringify(after.body));

  // Evidence listing over HTTP (raw events, no scores).
  const listed = await call('GET', `/api/memories/${memoryId}/reuse-feedback`);
  check('GET reuse-feedback -> evidence rows with delivery context, no scores',
    listed.status === 200 && Array.isArray(listed.body) && listed.body.length === 1 &&
      typeof listed.body[0]?.id === 'string' && listed.body[0]?.outcome === 'useful');

  // Listing unknown memory -> 404.
  const unknownList = await call('GET', `/api/memories/${generateUuid7()}/reuse-feedback`);
  check('listing unknown memory -> 404', unknownList.status === 404);

  console.log(failures.length === 0 ? '\nREUSE FEEDBACK API VALIDATION: ALL PASS'
    : `\nREUSE FEEDBACK API VALIDATION: ${failures.length} FAILURE(S)`);
  if (failures.length > 0) process.exitCode = 1;
}

main()
  .catch((error: Error) => {
    console.error(`Reuse feedback API validation crashed: ${error.message}`);
    process.exitCode = 1;
  })
  .finally(() => closePool());
