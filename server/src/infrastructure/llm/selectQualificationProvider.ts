/** Selects the configured qualification provider; mock is the offline default. */
import type { MemoryQualificationPort } from '../../application/ports';
import { MockQualificationProvider } from './mockQualificationProvider';
import {
  OpenCodeCliQualificationProvider,
  opencodeQualificationConfigFromEnv,
} from './opencodeCliQualificationProvider';

export function selectQualificationProvider(
  env: NodeJS.ProcessEnv = process.env,
): MemoryQualificationPort {
  const selected = env.QUALIFICATION_PROVIDER?.trim() || 'mock';
  if (selected === 'opencode-cli') {
    return new OpenCodeCliQualificationProvider(opencodeQualificationConfigFromEnv(env));
  }
  if (selected === 'mock') return new MockQualificationProvider();
  throw new Error(`Unknown QUALIFICATION_PROVIDER "${selected}"`);
}
