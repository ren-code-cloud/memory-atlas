/**
 * Live smoke check for the configured Ollama embedding model.
 * Uses the real local Ollama endpoint; it does not touch the database.
 * Run: pnpm run test:ollama-embeddings
 */
import { getConfig } from '../src/infrastructure/database/connection';
import { selectEmbeddingProvider } from '../src/infrastructure/llm/selectEmbeddingProvider';

function cosine(a: number[], b: number[]): number {
  let dot = 0;
  let aNorm = 0;
  let bNorm = 0;
  for (let index = 0; index < a.length; index += 1) {
    dot += a[index] * b[index];
    aNorm += a[index] * a[index];
    bNorm += b[index] * b[index];
  }
  return dot / (Math.sqrt(aNorm) * Math.sqrt(bNorm));
}

async function main(): Promise<void> {
  getConfig(); // Loads the local, untracked .env without opening a database connection.
  const provider = selectEmbeddingProvider();
  if (provider.identity.model !== 'nomic-embed-text' || provider.identity.provider === 'mock') {
    throw new Error(
      `Expected real nomic-embed-text; selected ${provider.identity.provider}/${provider.identity.model}`,
    );
  }

  const texts = [
    'Implement role-based access control with users, roles, and permissions.',
    'A previous authorization design checks user roles and permissions before allowing access.',
    'Use a blue and white color palette for the settings page.',
  ];
  const result = await provider.embed({ inputs: texts });
  const [request, relatedMemory, unrelatedMemory] = result.vectors;
  if (result.meta.dimensions !== 768 || result.vectors.some((vector) => vector.length !== 768)) {
    throw new Error(`Expected three 768-dimensional vectors; provider reported ${result.meta.dimensions}`);
  }

  const relatedScore = cosine(request, relatedMemory);
  const unrelatedScore = cosine(request, unrelatedMemory);
  console.log(`Provider: ${result.meta.provider}/${result.meta.model}`);
  console.log(`Vector size: ${result.meta.dimensions}`);
  console.log(`Related RBAC memory similarity: ${relatedScore.toFixed(4)}`);
  console.log(`Unrelated UI memory similarity: ${unrelatedScore.toFixed(4)}`);

  if (relatedScore <= unrelatedScore) {
    throw new Error('The real embedding model did not rank the related RBAC memory above the unrelated UI memory.');
  }
  console.log('LIVE OLLAMA EMBEDDING CHECK: PASS');
}

main().catch((error: Error) => {
  console.error(`LIVE OLLAMA EMBEDDING CHECK: FAIL — ${error.message}`);
  process.exitCode = 1;
});
