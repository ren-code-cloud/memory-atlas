/** Selects the configured embedding provider. */
import type { EmbeddingPort } from '../../application/ports';
import { MockEmbeddingProvider, mockEmbeddingModeFromEnv } from './mockEmbeddingProvider';
import {
  OpenAiCompatibleEmbeddingProvider,
  embeddingConfigFromEnv,
} from './openAiCompatibleEmbeddingProvider';

export function selectEmbeddingProvider(env: NodeJS.ProcessEnv = process.env): EmbeddingPort {
  const selected = env.EMBEDDING_PROVIDER?.trim() || 'mock';
  if (selected === 'openai-compatible') {
    return new OpenAiCompatibleEmbeddingProvider(embeddingConfigFromEnv(env));
  }
  if (selected === 'mock') return new MockEmbeddingProvider(mockEmbeddingModeFromEnv(env));
  throw new Error(`Unknown EMBEDDING_PROVIDER "${selected}"`);
}
