/**
 * API entrypoint. Run: pnpm run api:start
 * Selects extraction, embedding, understanding, session synthesis, applicability,
 * qualification, and relationship providers before starting the HTTP server.
 */
import { closePool, getConfig } from '../infrastructure/database/connection';
import {
  createMemoryEmbeddingRepository,
  createPostgresStore,
} from '../infrastructure/database/repositories';
import {
  configFromEnv,
  OpenAiCompatibleExtractionProvider,
} from '../infrastructure/llm/openAiCompatibleProvider';
import { MockExtractionProvider, mockModeFromEnv } from '../infrastructure/llm/mockProvider';
import { selectEmbeddingProvider } from '../infrastructure/llm/selectEmbeddingProvider';
import type { LLMExtractionPort } from '../application/ports';
import { apiRuntimeConfigFromEnv } from './runtimeConfig';
import { createApiServer } from './httpServer';

// Loads environment configuration before reading provider settings.
getConfig();
const runtime = apiRuntimeConfigFromEnv();
validateProviderEnvironment(process.env);

function selectExtractionProvider(): LLMExtractionPort {
  const selected = process.env.LLM_PROVIDER?.trim() || 'mock';
  if (selected === 'openai-compatible') {
    return new OpenAiCompatibleExtractionProvider(configFromEnv());
  }
  if (selected === 'mock') {
    return new MockExtractionProvider(mockModeFromEnv());
  }
  throw new Error(`Unknown LLM_PROVIDER "${selected}"`);
}

const store = createPostgresStore();
const app = createApiServer(store, selectExtractionProvider(), {
  provider: selectEmbeddingProvider(),
  repository: createMemoryEmbeddingRepository(),
}, undefined, undefined, runtime.token);

const server = app.listen(runtime.port, runtime.host, () => {
  console.log(`memory-atlas API listening on http://${runtime.host}:${runtime.port}`);
});

let shuttingDown = false;
async function shutdown(): Promise<void> {
  if (shuttingDown) return;
  shuttingDown = true;
  console.log('\nShutting down API...');
  await new Promise<void>((resolve) => server.close(() => resolve()));
  await closePool();
  process.exit(0);
}
process.on('SIGINT', shutdown);
process.on('SIGTERM', shutdown);

function validateProviderEnvironment(env: NodeJS.ProcessEnv): void {
  const positiveNames = [
    'LLM_TIMEOUT_MS',
    'OPENCODE_UNDERSTANDING_TIMEOUT_MS',
    'OPENCODE_APPLICABILITY_TIMEOUT_MS',
    'OPENCODE_QUALIFICATION_TIMEOUT_MS',
    'OPENCODE_RELATIONSHIP_TIMEOUT_MS',
    'SESSION_SYNTHESIS_TIMEOUT_MS',
  ];
  for (const name of positiveNames) {
    const raw = env[name];
    if (raw === undefined || raw === '') continue;
    const value = Number(raw);
    if (!Number.isInteger(value) || value < 1 || value > 3_600_000) {
      throw new Error(`${name} must be an integer between 1 and 3600000`);
    }
  }
  if (env.EMBEDDING_DIM !== undefined && env.EMBEDDING_DIM !== '') {
    const value = Number(env.EMBEDDING_DIM);
    if (!Number.isInteger(value) || value !== 768) {
      throw new Error('EMBEDDING_DIM must be 768');
    }
  }
  if (env.SEARCH_MIN_SIMILARITY !== undefined && env.SEARCH_MIN_SIMILARITY !== '') {
    const value = Number(env.SEARCH_MIN_SIMILARITY);
    if (!Number.isFinite(value) || value < 0 || value > 1) {
      throw new Error('SEARCH_MIN_SIMILARITY must be a number between 0 and 1');
    }
  }
  if (env.PROPOSAL_TTL_MS !== undefined && env.PROPOSAL_TTL_MS !== '') {
    const value = Number(env.PROPOSAL_TTL_MS);
    if (!Number.isInteger(value) || value < 1) {
      throw new Error('PROPOSAL_TTL_MS must be a positive integer of milliseconds');
    }
  }
}
