/** OpenAI-compatible embedding adapter; provider wire details stay here. */
import type {
  EmbeddingPort,
  EmbeddingRequest,
  EmbeddingResult,
} from '../../application/ports';
import { EmbeddingProviderError } from '../../application/errors';
import { fixedIntegerEnv, httpUrlEnv, positiveIntegerEnv, requiredStringEnv } from './config';

export interface OpenAiCompatibleEmbeddingConfig {
  baseUrl: string;
  apiKey?: string;
  model: string;
  /** Fixed deployment dimension (migration 0009 pins vector(768)). */
  dimensions: number;
  timeoutMs: number;
}

export function embeddingConfigFromEnv(env: NodeJS.ProcessEnv = process.env): OpenAiCompatibleEmbeddingConfig {
  return {
    baseUrl: httpUrlEnv(env, 'OPENAI_BASE_URL', 'https://api.openai.com/v1'),
    apiKey: env.OPENAI_API_KEY,
    model: requiredStringEnv(env, 'OPENAI_EMBEDDING_MODEL', 'nomic-embed-text'),
    dimensions: fixedIntegerEnv(env, 'EMBEDDING_DIM', 768),
    timeoutMs: positiveIntegerEnv(env, 'LLM_TIMEOUT_MS', 60_000),
  };
}

/** Pure: builds the embeddings request body. Exported for testing. */
export function buildEmbeddingBody(
  inputs: string[],
  model: string,
): Record<string, unknown> {
  return { model, input: inputs };
}

/**
 * Pure: normalizes a provider JSON envelope into raw vectors. Enforces exact
 * alignment (one vector per input); component validation/normalization is the
 * application service's job. Exported for testing.
 */
export function parseEmbeddingResponse(payload: unknown, expectedCount: number): number[][] {
  if (typeof payload !== 'object' || payload === null) {
    throw new EmbeddingProviderError('malformed', 'provider returned a non-object envelope');
  }
  const data = (payload as { data?: unknown }).data;
  if (!Array.isArray(data)) {
    throw new EmbeddingProviderError('malformed', 'provider envelope has no data array');
  }
  if (data.length !== expectedCount) {
    throw new EmbeddingProviderError(
      'malformed',
      `provider returned ${data.length} vectors for ${expectedCount} inputs`,
    );
  }
  // Reorder by the provider's echo of input index when present; when absent,
  // trust envelope order (the de-facto behavior across compatible providers).
  const indexed = data.every((entry) => typeof (entry as { index?: unknown }).index === 'number');
  const sorted = indexed
    ? [...data].sort(
        (a, b) => (a as { index: number }).index - (b as { index: number }).index,
      )
    : data;
  return sorted.map((entry, i) => {
    const embedding = (entry as { embedding?: unknown }).embedding;
    if (!Array.isArray(embedding)) {
      throw new EmbeddingProviderError('malformed', `vector ${i} is not an array`);
    }
    const components = embedding.map((component) => {
      if (typeof component !== 'number') {
        throw new EmbeddingProviderError('malformed', `vector ${i} contains a non-numeric component`);
      }
      return component;
    });
    return components;
  });
}

export class OpenAiCompatibleEmbeddingProvider implements EmbeddingPort {
  readonly provider = 'openai-compatible';
  readonly identity: { provider: string; model: string };

  constructor(private readonly config: OpenAiCompatibleEmbeddingConfig) {
    this.identity = { provider: this.provider, model: config.model };
  }

  async embed(request: EmbeddingRequest): Promise<EmbeddingResult> {
    const startedAt = Date.now();
    let response: globalThis.Response;
    try {
      response = await fetch(`${this.config.baseUrl}/embeddings`, {
        method: 'POST',
        headers: {
          'content-type': 'application/json',
          ...(this.config.apiKey ? { authorization: `Bearer ${this.config.apiKey}` } : {}),
        },
        body: JSON.stringify(buildEmbeddingBody(request.inputs, this.config.model)),
        signal: AbortSignal.timeout(this.config.timeoutMs),
      });
    } catch (error) {
      const name = (error as Error).name;
      throw new EmbeddingProviderError(
        name === 'TimeoutError' || name === 'AbortError' ? 'timeout' : 'unavailable',
        `embedding provider request failed: ${(error as Error).message}`,
        this.provider,
      );
    }

    if (response.status === 429) {
      throw new EmbeddingProviderError('rate_limit', 'embedding provider rate limit hit', this.provider);
    }
    if (!response.ok) {
      // Status text/body are intentionally NOT echoed (may contain provider internals).
      throw new EmbeddingProviderError('unavailable', `embedding provider HTTP ${response.status}`, this.provider);
    }

    let envelope: unknown;
    try {
      envelope = await response.json();
    } catch {
      throw new EmbeddingProviderError('malformed', 'embedding provider returned non-JSON HTTP body', this.provider);
    }
    const vectors = parseEmbeddingResponse(envelope, request.inputs.length);
    for (const vector of vectors) {
      if (vector.length !== this.config.dimensions) {
        throw new EmbeddingProviderError(
          'dimension_mismatch',
          `model "${this.config.model}" returned ${vector.length} dimensions; deployment is fixed at ${this.config.dimensions}`,
          this.provider,
        );
      }
    }

    return {
      vectors,
      meta: {
        provider: this.provider,
        model: this.config.model,
        dimensions: this.config.dimensions,
        durationMs: Date.now() - startedAt,
        normalized: false,
      },
    };
  }
}
