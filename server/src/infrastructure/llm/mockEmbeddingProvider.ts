/**
 * Deterministic embedding provider for offline development and tests.
 *
 * An infrastructure adapter implementing EmbeddingPort without network,
 * credentials, or credits.
 *
 * Strategy: lexical hashing-trick embedding. Input text is tokenized
 * deterministically (lowercased words + character 4-grams); every feature is
 * hashed with FNV-1a into signed contributions at multiple fixed positions of
 * a 768-dimensional vector, which is L2-normalized. Identical input yields a
 * byte-identical vector; texts sharing vocabulary land close together (high
 * cosine similarity) while unrelated texts are near-orthogonal (~0). This is
 * deliberately NARROW: enough deterministic semantic structure for the
 * evaluation dataset, not a general-purpose embedding model. Real semantics
 * come from the OpenAI-compatible adapter.
 *
 * Failure scenarios are selectable for tests via `mode` (env:
 * MOCK_EMBEDDING_MODE): provider_error / timeout / rate_limit / malformed /
 * dimension_mismatch throw the corresponding EmbeddingProviderError.
 */
import type {
  EmbeddingPort,
  EmbeddingRequest,
  EmbeddingResult,
} from '../../application/ports';
import { EMBEDDING_DIMENSION } from '../../application/services/embeddingInput';
import { EmbeddingProviderError } from '../../application/errors';

export const MOCK_EMBEDDING_MODEL = 'mock-deterministic-v1';

export type MockEmbeddingMode =
  | 'normal'
  | 'provider_error'
  | 'timeout'
  | 'rate_limit'
  | 'malformed'
  | 'dimension_mismatch';

export function mockEmbeddingModeFromEnv(env: NodeJS.ProcessEnv = process.env): MockEmbeddingMode {
  const raw = env.MOCK_EMBEDDING_MODE;
  return (['normal', 'provider_error', 'timeout', 'rate_limit', 'malformed', 'dimension_mismatch'] as const)
    .find((mode) => mode === raw) ?? 'normal';
}

/** Minimal closed-class stopword list; keeps the feature space content-led. */
const STOPWORDS = new Set([
  'a', 'an', 'and', 'are', 'as', 'at', 'be', 'been', 'but', 'by', 'can',
  'did', 'do', 'does', 'for', 'from', 'had', 'has', 'have', 'how', 'in',
  'into', 'is', 'it', 'its', 'of', 'on', 'or', 'should', 'so', 'than',
  'that', 'the', 'their', 'them', 'then', 'there', 'these', 'they', 'this',
  'to', 'was', 'we', 'were', 'what', 'when', 'which', 'who', 'why', 'will',
  'with', 'would', 'you', 'your',
]);

const WORD_WEIGHT = 1;
const GRAM_WEIGHT = 0.35;
const PROBES_PER_FEATURE = 3;

export class MockEmbeddingProvider implements EmbeddingPort {
  readonly provider = 'mock';
  readonly dimensions = EMBEDDING_DIMENSION;
  readonly identity = { provider: 'mock', model: MOCK_EMBEDDING_MODEL };

  constructor(private readonly mode: MockEmbeddingMode = 'normal') {}

  async embed(request: EmbeddingRequest): Promise<EmbeddingResult> {
    switch (this.mode) {
      case 'provider_error':
        throw new EmbeddingProviderError('unavailable', 'mock embedding provider unavailable', this.provider);
      case 'timeout':
        throw new EmbeddingProviderError('timeout', 'mock embedding provider timed out', this.provider);
      case 'rate_limit':
        throw new EmbeddingProviderError('rate_limit', 'mock embedding provider rate limited', this.provider);
      default:
        break;
    }

    const startedAt = Date.now();
    const vectors = request.inputs.map((input) => {
      if (this.mode === 'malformed') return [Number.NaN, ...Array.from({ length: this.dimensions - 1 }, () => 0)];
      if (this.mode === 'dimension_mismatch') return Array.from({ length: this.dimensions + 8 }, () => 0.01);
      return this.embedOne(input);
    });
    return {
      vectors,
      meta: {
        provider: this.provider,
        model: MOCK_EMBEDDING_MODEL,
        dimensions: this.dimensions,
        durationMs: Date.now() - startedAt,
        normalized: true,
      },
    };
  }

  /** Pure function: text -> unit-length deterministic vector. */
  private embedOne(input: string): number[] {
    const vector = new Array<number>(this.dimensions).fill(0);
    for (const [feature, weight] of featuresOf(input)) {
      for (let probe = 0; probe < PROBES_PER_FEATURE; probe += 1) {
        const positionHash = fnv1a32(`${feature}\u001f${probe}`);
        const signHash = fnv1a32(`\u001fsign\u001f${feature}\u001f${probe}`);
        const position = positionHash % this.dimensions;
        const sign = signHash >>> 31 === 1 ? 1 : -1;
        vector[position] += sign * weight;
      }
    }
    let norm = 0;
    for (const component of vector) norm += component * component;
    norm = Math.sqrt(norm);
    // Zero-norm cannot occur for any non-empty token stream, but stay total.
    if (norm === 0) return vector;
    return vector.map((component) => component / norm);
  }
}

/**
 * Deterministic feature extraction: lowercased alphanumeric words (stopwords
 * removed) weighted fully, plus their character 4-grams weighted lightly so
 * morphological variants ("storing"/"stored"/"store") still overlap.
 */
function* featuresOf(input: string): Generator<[string, number]> {
  const words = input.toLowerCase().match(/[a-z0-9]+/g) ?? [];
  for (const word of words) {
    if (!STOPWORDS.has(word)) yield [word, WORD_WEIGHT];
    if (word.length > 4) {
      for (let i = 0; i + 4 <= word.length; i += 1) {
        yield [`\u0002${word.slice(i, i + 4)}`, GRAM_WEIGHT];
      }
    }
  }
}

/** FNV-1a 32-bit over UTF-8-ish code units; integer math, fully deterministic. */
export function fnv1a32(value: string): number {
  let hash = 0x811c9dc5;
  for (let i = 0; i < value.length; i += 1) {
    hash ^= value.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193);
  }
  return hash >>> 0;
}
