/**
 * Composes deterministic reference context and raw user prompts.
 * Memory context remains data, never instructions; delivery notes contain metadata only.
 */
import { createHash } from 'node:crypto';
import type { CompiledContextItem, ContextPackage } from '../ports';

// --- Approved constants ------------------------------------------------------

/**
 * Generic maximum length of a composed delivered message. Aligned with the
 * Windows process-creation command-line budget (~32767 chars) minus headroom for quoting.
 */
export const MAX_DELIVERED_PROMPT_CHARS = 30_000;

/** Stable boundary between reference data and the current user request. */
export const CONTEXT_PROMPT_SEPARATOR = '---';

/** Label introducing the RAW user request (always the FINAL content). */
export const USER_REQUEST_HEADER = 'USER REQUEST:';

export type DeliveryMode = 'enhancement' | 'required';

export type DeliverySkipReason =
  | 'no_context_source'
  | 'empty_selection'
  | 'oversized'
  | 'malformed_input';

export interface DeliveredTurnPlan {
  /** Exact text to hand to the agent boundary for this turn. */
  message: string;
  /** Selected memory ids in final rank order (empty when context unused). */
  deliveredMemoryIds: string[];
  /** sha256 hex over the canonical package identity (see fingerprintPackage). */
  fingerprint: string;
  /** True only when a non-empty reference block was included. */
  contextUsed: boolean;
}

export type DeliveryPlan =
  | { kind: 'deliver'; plan: DeliveredTurnPlan }
  /** Enhancement mode only: continue with the RAW prompt, no context. */
  | { kind: 'proceed_without_context'; reason: DeliverySkipReason; detail?: string }
  /** Required mode only: controlled failure BEFORE the agent turn starts. */
  | { kind: 'abort'; reason: DeliverySkipReason; detail?: string };

// ---------------------------------------------------------------------------
// Composition
// ---------------------------------------------------------------------------

/**
 * Composes the delivered turn text. The rendered artifact is copied verbatim
 * (framing header included), followed by the stable boundary and the raw user
 * prompt. Identical inputs yield byte-identical output.
 */
export function composeDeliveredPrompt(
  contextPackage: ContextPackage,
  userPrompt: string,
): string {
  const rendered = typeof contextPackage.rendered === 'string' ? contextPackage.rendered : '';
  const body = rendered.length > 0 ? rendered : '';
  return `${body}\n${CONTEXT_PROMPT_SEPARATOR}\n${USER_REQUEST_HEADER}\n${userPrompt}\n`;
}

/**
 * Non-plaintext SHA-256 digest of the query, memory ids, and rendered bytes.
 */
export function fingerprintPackage(contextPackage: ContextPackage): string {
  const ids = Array.isArray(contextPackage.items)
    ? contextPackage.items.map((item: CompiledContextItem) => String(item.memoryId))
    : [];
  const canonical = JSON.stringify({
    query: contextPackage.query ?? '',
    memoryIds: ids,
    rendered: contextPackage.rendered ?? '',
  });
  return createHash('sha256').update(canonical, 'utf8').digest('hex');
}

// ---------------------------------------------------------------------------
// Planning (policy owner)
// ---------------------------------------------------------------------------

function isValidPrompt(userPrompt: unknown): userPrompt is string {
  return typeof userPrompt === 'string' && userPrompt.trim().length > 0;
}

function isValidPackage(value: unknown): value is ContextPackage {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false;
  const candidate = value as Partial<ContextPackage>;
  return (
    typeof candidate.rendered === 'string' &&
    Array.isArray(candidate.items) &&
    typeof candidate.meta?.usedChars === 'number'
  );
}

/**
 * Applies the configured failure mode to one turn:
 *   - missing/malformed/oversized context or an empty selection degrades to
 *     `proceed_without_context` in enhancement mode, and aborts in required
 *     mode (the caller must not start the agent turn);
 *   - a valid non-empty package composes deterministically.
 */
export function planDeliveredTurn(input: {
  userPrompt: string;
  contextPackage: ContextPackage | null;
  mode: DeliveryMode;
}): DeliveryPlan {
  const mode = input.mode === 'required' ? 'required' : 'enhancement';

  if (!isValidPrompt(input.userPrompt)) {
    const detail = 'userPrompt must be a non-empty string';
    return mode === 'required'
      ? { kind: 'abort', reason: 'malformed_input', detail }
      : { kind: 'proceed_without_context', reason: 'malformed_input', detail };
  }

  // No source result at all (e.g. compile failed upstream).
  if (input.contextPackage === null || input.contextPackage === undefined) {
    return mode === 'required'
      ? { kind: 'abort', reason: 'no_context_source', detail: 'context compilation did not produce a package' }
      : { kind: 'proceed_without_context', reason: 'no_context_source' };
  }

  if (!isValidPackage(input.contextPackage)) {
    const detail = 'context package is structurally invalid';
    return mode === 'required'
      ? { kind: 'abort', reason: 'malformed_input', detail }
      : { kind: 'proceed_without_context', reason: 'malformed_input', detail };
  }

  // Honest empty selection: deliver NOTHING rather than an "empty" frame.
  if (input.contextPackage.items.length === 0 || input.contextPackage.rendered.length === 0) {
    return mode === 'required'
      ? { kind: 'abort', reason: 'empty_selection', detail: 'compiled package selected 0 active memories' }
      : { kind: 'proceed_without_context', reason: 'empty_selection' };
  }

  const fingerprint = fingerprintPackage(input.contextPackage);
  const message = composeDeliveredPrompt(input.contextPackage, input.userPrompt);
  if (message.length > MAX_DELIVERED_PROMPT_CHARS) {
    return mode === 'required'
      ? { kind: 'abort', reason: 'oversized', detail: `composed ${message.length} chars exceeds ${MAX_DELIVERED_PROMPT_CHARS}` }
      : { kind: 'proceed_without_context', reason: 'oversized', detail: `${message.length} chars` };
  }

  return {
    kind: 'deliver',
    plan: {
      message,
      deliveredMemoryIds: input.contextPackage.items.map((item) => item.memoryId),
      fingerprint,
      contextUsed: true,
    },
  };
}

// ---------------------------------------------------------------------------
// Metadata-only system notes
// ---------------------------------------------------------------------------

export interface ProviderModelIdentity {
  provider?: string;
  model?: string;
}

/**
 * Note emitted when reference context WAS delivered. Identifiers/counts/
 * fingerprints only — never rendered text, summaries or prompts.
 */
export function buildDeliveredNote(
  plan: DeliveredTurnPlan,
  identity?: ProviderModelIdentity,
): string {
  const parts = [
    '[memory-atlas] delivered reference context:',
    `memories=${plan.deliveredMemoryIds.length}`,
    `ids=${plan.deliveredMemoryIds.length > 0 ? plan.deliveredMemoryIds.join(',') : 'none'}`,
    `fingerprint=sha256:${plan.fingerprint}`,
  ];
  if (identity?.provider) parts.push(`provider=${identity.provider}`);
  if (identity?.model) parts.push(`model=${identity.model}`);
  return parts.join(' ');
}

/**
 * Note for a SUCCESSFUL compile whose selection was empty: nothing was added.
 */
export function buildEmptySelectionNote(fingerprint: string): string {
  return `[memory-atlas] reference context compiled: memories=0 fingerprint=sha256:${fingerprint}; nothing relevant to add`;
}

/**
 * Note for an honest compile/delivery FAILURE (enhancement mode fallback).
 * `reasonKind` carries only a closed classification (e.g. timeout,
 * rate_limit, unavailable, malformed) — never provider payloads.
 */
export function buildUnavailableNote(reasonKind: string): string {
  return `[memory-atlas] reference context unavailable (${reasonKind}); proceeding without memory context`;
}
