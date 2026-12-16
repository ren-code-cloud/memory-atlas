/** Selects the configured relationship provider; mock is the offline default. */
import type { MemoryRelationshipPort } from '../../application/ports';
import { MockRelationshipProvider } from './mockRelationshipProvider';
import {
  OpenCodeCliRelationshipProvider,
  opencodeRelationshipConfigFromEnv,
} from './opencodeCliRelationshipProvider';

export function selectRelationshipProvider(
  env: NodeJS.ProcessEnv = process.env,
): MemoryRelationshipPort {
  const selected = env.RELATIONSHIP_PROVIDER?.trim() || 'mock';
  if (selected === 'opencode-cli') {
    return new OpenCodeCliRelationshipProvider(opencodeRelationshipConfigFromEnv(env));
  }
  if (selected === 'mock') return new MockRelationshipProvider();
  throw new Error(`Unknown RELATIONSHIP_PROVIDER "${selected}"`);
}
