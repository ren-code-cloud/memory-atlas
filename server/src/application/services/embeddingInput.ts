/** Builds deterministic embedding text from approved Memory only. */
import { createHash } from 'node:crypto';
import { MEMORY_TYPE_META, normalizeTag, type Memory } from '../../../../src/domain';
import { EmbeddingProviderError } from '../errors';

/** Fixed deployment dimension (migration 0009: vector(768), dim CHECK). */
export const EMBEDDING_DIMENSION = 768;

/** Truncate guard for oversized inputs. */
export const MAX_EMBEDDING_INPUT_LENGTH = 8_000;

/** Query length cap enforced by the retrieval service/API. */
export const MAX_QUERY_LENGTH = 512;

/**
 * Approved Memory content participates in the embedding input, bounded so the
 * type/title/summary/tags frame survives the composite guard. Content beyond
 * this bound is not embedded; delivery renders content under the context budget.
 */
export const CONTENT_EMBEDDING_MAX_CHARS = 6_000;

/**
 * Deterministic projection of an approved Memory into embedding text:
 *   "TYPE LABEL. Title. Summary Content Tags: tag1, tag2"
 * Empty fields are skipped silently; title/summary are guaranteed non-blank
 * by validateMemory. Whitespace is collapsed; tags are normalized and sorted.
 */
export function buildMemoryEmbeddingText(memory: Memory): string {
  const parts: string[] = [];

  const typeLabel = MEMORY_TYPE_META[memory.type]?.label;
  if (typeLabel) parts.push(`${typeLabel}.`);

  const title = collapse(memory.title);
  if (title) parts.push(title);

  const summary = collapse(memory.summary);
  if (summary) parts.push(summary);

  // The full approved knowledge participates in semantic retrieval.
  const content = collapse(memory.content);
  if (content) parts.push(truncate(content, CONTENT_EMBEDDING_MAX_CHARS));

  const tags = [...new Set(memory.tags.map(normalizeTag))].filter((t) => t.length > 0).sort();
  if (tags.length > 0) parts.push(`Tags: ${tags.join(', ')}`);

  return truncate(collapse(parts.join(' ')), MAX_EMBEDDING_INPUT_LENGTH);
}

/**
 * Query embedding input is the user's search text as-is (trimmed); no memory
 * composition happens on the query side.
 */
export function buildQueryEmbeddingText(query: string): string {
  // Transport ceiling only — the retrieval/compiler services enforce the
  // 512-char query contract themselves and must keep rejecting oversized
  // queries, so this must NOT truncate at MAX_QUERY_LENGTH.
  return truncate(query.trim(), MAX_EMBEDDING_INPUT_LENGTH);
}

/**
 * Staleness/idempotency hash over the EXACT normalized embedding input,
 * namespaced by model so a model switch always reads as stale.
 */
export function hashEmbeddingInput(model: string, text: string): string {
  return createSha256Hex(`${model}\n${text}`);
}

function collapse(value: string): string {
  return value.replace(/\s+/g, ' ').trim();
}

function truncate(text: string, limit: number): string {
  return text.length <= limit ? text : `${text.slice(0, limit)}…`;
}

function createSha256Hex(value: string): string {
  return createHash('sha256').update(value, 'utf8').digest('hex');
}

/**
 * Application-side L2 normalization gate: validates every component is finite
 * numeric, rejects empty/wrong-dimension/zero-norm vectors deterministically,
 * then scales to unit length without truncating or padding.
 */
export function l2Normalize(vector: number[], dimensions: number, provider?: string): number[] {
  if (!Array.isArray(vector) || vector.length === 0) {
    throw new EmbeddingProviderError('malformed', 'embedding vector is empty', provider);
  }
  if (vector.length !== dimensions) {
    throw new EmbeddingProviderError(
      'dimension_mismatch',
      `embedding dimension ${vector.length} ≠ configured ${dimensions}`,
      provider,
    );
  }
  let norm = 0;
  for (const component of vector) {
    if (typeof component !== 'number' || !Number.isFinite(component)) {
      throw new EmbeddingProviderError(
        'malformed',
        'embedding vector contains a non-finite or non-numeric component',
        provider,
      );
    }
    norm += component * component;
  }
  norm = Math.sqrt(norm);
  if (norm === 0) {
    throw new EmbeddingProviderError('malformed', 'embedding vector has zero magnitude', provider);
  }
  return vector.map((component) => component / norm);
}
