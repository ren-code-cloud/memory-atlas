import type { KnowledgeGraphPort } from '../../application/ports';
import { MockKnowledgeGraphProvider } from './mockKnowledgeGraphProvider';

/**
 * Baseline graph intelligence is deterministic and requires NO provider.
 * Default is `none`; a provider may only add labelled interpretation.
 */
export function selectKnowledgeGraphProvider(
  env: NodeJS.ProcessEnv = process.env,
): KnowledgeGraphPort | undefined {
  const selected = env.KNOWLEDGE_GRAPH_PROVIDER?.trim() || 'none';
  if (selected === 'none') return undefined;
  if (selected === 'mock') return new MockKnowledgeGraphProvider();
  throw new Error(`Unknown KNOWLEDGE_GRAPH_PROVIDER "${selected}"`);
}
