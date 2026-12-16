import type { KnowledgeEvolutionPort } from '../../application/ports';
import { MockKnowledgeEvolutionProvider } from './mockKnowledgeEvolutionProvider';
import {
  OpenCodeCliKnowledgeEvolutionProvider,
  opencodeKnowledgeEvolutionConfigFromEnv,
} from './opencodeCliKnowledgeEvolutionProvider';

/**
 * Phase 13 evolution analysis is OPTIONAL by design: the deterministic layer
 * alone produces every reuse, adaptation, validation, conflict, supersession,
 * and deprecation event. `none` selects deterministic-only mode.
 */
export function selectKnowledgeEvolutionProvider(
  env: NodeJS.ProcessEnv = process.env,
): KnowledgeEvolutionPort | undefined {
  const selected = env.KNOWLEDGE_EVOLUTION_PROVIDER?.trim() || 'none';
  if (selected === 'none') return undefined;
  if (selected === 'mock') return new MockKnowledgeEvolutionProvider();
  if (selected === 'opencode-cli') {
    return new OpenCodeCliKnowledgeEvolutionProvider(opencodeKnowledgeEvolutionConfigFromEnv(env));
  }
  throw new Error(`Unknown KNOWLEDGE_EVOLUTION_PROVIDER "${selected}"`);
}
