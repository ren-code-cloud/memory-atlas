/**
 * Sends captured agent turns through the controlled ingestion API.
 * Ingestion runs after the agent response; failures spill the payload locally.
 */
import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import type { CapturePayload } from './captureBuffer';

export interface IngestOptions {
  attempts?: number;
  timeoutMs?: number;
  retryDelayMs?: number;
  spillDir?: string;
}

export type IngestResult =
  | { ok: true; sessionId: string }
  | { ok: false; reason: string; spilledTo?: string };

async function postOnce(
  baseUrl: string,
  payload: CapturePayload,
  timeoutMs: number,
): Promise<{ ok: true } | { ok: false; reason: string }> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const response = await fetch(`${baseUrl.replace(/\/$/, '')}/api/sessions`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(payload),
      signal: controller.signal,
    });
    if (response.status === 201) return { ok: true };
    if (response.status === 409) return { ok: false, reason: `session already exists in Memory Atlas` };
    const bodyText = await response.text().catch(() => '');
    return { ok: false, reason: `Memory Atlas responded ${response.status}${bodyText ? `: ${bodyText.slice(0, 300)}` : ''}` };
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    return { ok: false, reason: `Memory Atlas unreachable (${message})` };
  } finally {
    clearTimeout(timer);
  }
}

export async function ingestCapture(
  baseUrl: string,
  payload: CapturePayload,
  options: IngestOptions = {},
): Promise<IngestResult> {
  const attempts = options.attempts ?? 3;
  const timeoutMs = options.timeoutMs ?? 10_000;
  const retryDelayMs = options.retryDelayMs ?? 500;

  let lastReason = 'not attempted';
  for (let attempt = 1; attempt <= attempts; attempt += 1) {
    const result = await postOnce(baseUrl, payload, timeoutMs);
    if (result.ok) return { ok: true, sessionId: payload.session.id };
    // A 409 conflict will never succeed on retry — fail fast.
    if (result.reason.includes('already exists')) {
      return await failWithSpill(baseUrl, payload, result.reason, options);
    }
    lastReason = result.reason;
    if (attempt < attempts) await new Promise((resolve) => setTimeout(resolve, retryDelayMs));
  }
  return await failWithSpill(baseUrl, payload, lastReason, options);
}

async function failWithSpill(
  _baseUrl: string,
  payload: CapturePayload,
  reason: string,
  options: IngestOptions,
): Promise<IngestResult> {
  if (!options.spillDir) return { ok: false, reason };
  try {
    mkdirSync(options.spillDir, { recursive: true });
    const spilledTo = join(options.spillDir, `failed-capture-${payload.session.id}.json`);
    writeFileSync(spilledTo, JSON.stringify({ reason, payload }, null, 2), 'utf8');
    return { ok: false, reason, spilledTo };
  } catch (spillError) {
    return { ok: false, reason: `${reason}; spill file write also failed: ${String(spillError)}` };
  }
}
