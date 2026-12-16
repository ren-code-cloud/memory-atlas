/**
 * Atlas context source for the OpenCode delivery boundary.
 *
 * Bridges the capture driver's TurnContextSource seam to the context compile
 * endpoint and pure application planner. This module owns the delivery loop's
 * HTTP call shape, timeout handling, and closed failure classification. It
 * never touches PostgreSQL, reads credentials, or fabricates context.
 */
import {
  buildDeliveredNote,
  buildEmptySelectionNote,
  buildUnavailableNote,
  fingerprintPackage,
  planDeliveredTurn,
  type DeliveryMode,
} from '../../application/services/contextDelivery';
import type { ContextPackage } from '../../application/ports';
import type { TurnContextOutcome, TurnContextSource } from '../canonical/captureDriver';

const DEFAULT_QUERY_LIMIT = 512;

export type CompileFailureKind = 'timeout' | 'rate_limit' | 'unavailable' | 'malformed';

export type CompileOutcome =
  | { kind: 'ok'; package: ContextPackage }
  | { kind: 'failed'; reason: CompileFailureKind };

/**
 * Deterministic retrieval query derived from the RAW prompt: trimmed and —
 * only when the prompt exceeds the API contract — a deterministic prefix.
 * The DELIVERED prompt is never truncated or rewritten by this step.
 */
export function buildCompileQuery(userPrompt: string): string {
  const trimmed = userPrompt.trim();
  return trimmed.length <= DEFAULT_QUERY_LIMIT ? trimmed : trimmed.slice(0, DEFAULT_QUERY_LIMIT);
}

/** Single-attempt bounded POST /api/context/compile (no retries by policy). */
export async function fetchCompilePackage(
  baseUrl: string,
  query: string,
  timeoutMs: number,
  projectId?: string,
  includeHistorical = false,
  apiToken?: string,
  includeApplicability = true,
): Promise<CompileOutcome> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const response = await fetch(`${baseUrl.replace(/\/$/, '')}/api/context/compile`, {
      method: 'POST',
      headers: {
        'content-type': 'application/json',
        ...(apiToken ? { authorization: `Bearer ${apiToken}` } : {}),
      },
      body: JSON.stringify({
        query,
        ...(projectId !== undefined ? { projectId } : {}),
        ...(includeHistorical ? { includeHistorical: true } : {}),
        ...(includeApplicability ? {} : { includeApplicability: false }),
      }),
      signal: controller.signal,
    });
    if (response.status === 504) return { kind: 'failed', reason: 'timeout' };
    if (response.status === 429) return { kind: 'failed', reason: 'rate_limit' };
    if (response.status === 502) return { kind: 'failed', reason: 'unavailable' };
    if (response.status !== 200) return { kind: 'failed', reason: 'malformed' };
    let body: unknown;
    try {
      body = await response.json();
    } catch {
      return { kind: 'failed', reason: 'malformed' };
    }
    // Minimal structural trust boundary before handing to the pure planner
    // (the planner re-validates and would degrade safely on garbage anyway).
    const candidate = body as Partial<ContextPackage> | null;
    if (!candidate || typeof candidate.rendered !== 'string' || !Array.isArray(candidate.items)) {
      return { kind: 'failed', reason: 'malformed' };
    }
    return { kind: 'ok', package: candidate as ContextPackage };
  } catch (error) {
    const aborted = error instanceof Error && error.name === 'AbortError';
    return { kind: 'failed', reason: aborted ? 'timeout' : 'unavailable' };
  } finally {
    clearTimeout(timer);
  }
}

/** Builds the per-turn context source wired to the approved failure policy. */
export function createAtlasTurnContextSource(config: {
  atlasBaseUrl: string;
  mode: DeliveryMode;
  timeoutMs: number;
  projectId?: string;
  apiToken?: string;
}): TurnContextSource {
  return {
    async prepareContext(userPrompt: string): Promise<TurnContextOutcome> {
      const outcome = await fetchCompilePackage(
        config.atlasBaseUrl,
        buildCompileQuery(userPrompt),
        config.timeoutMs,
        config.projectId,
        false,
        config.apiToken,
      );

      if (outcome.kind === 'failed') {
        if (config.mode === 'required') {
          return { kind: 'abort', reason: `context compile failed (${outcome.reason})` };
        }
        return { kind: 'skip', note: buildUnavailableNote(outcome.reason) };
      }

      const plan = planDeliveredTurn({
        userPrompt,
        contextPackage: outcome.package,
        mode: config.mode,
      });

      switch (plan.kind) {
        case 'deliver': {
          const first = outcome.package.items[0];
          const identity = first?.provenance?.retrievedVia;
          return {
            kind: 'deliver',
            message: plan.plan.message,
            note: buildDeliveredNote(plan.plan, identity),
          };
        }
        case 'proceed_without_context':
          if (plan.reason === 'empty_selection') {
            return { kind: 'skip', note: buildEmptySelectionNote(fingerprintPackage(outcome.package)) };
          }
          return { kind: 'skip', note: buildUnavailableNote(plan.reason) };
        case 'abort':
          return { kind: 'abort', reason: `${plan.reason}${plan.detail ? `: ${plan.detail}` : ''}` };
      }
    },
  };
}
