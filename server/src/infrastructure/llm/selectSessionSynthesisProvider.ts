import type { SessionSynthesisPort } from '../../application/ports';
import { MockSessionSynthesisProvider } from './mockSessionSynthesisProvider';
import {
  OpenCodeCliSessionSynthesisProvider,
  opencodeSessionSynthesisConfigFromEnv,
} from './opencodeCliSessionSynthesisProvider';

export function selectSessionSynthesisProvider(
  env: NodeJS.ProcessEnv = process.env,
): SessionSynthesisPort {
  const selected = env.SESSION_SYNTHESIS_PROVIDER?.trim() || 'mock';
  if (selected === 'mock') return new MockSessionSynthesisProvider();
  if (selected === 'opencode-cli') {
    return new OpenCodeCliSessionSynthesisProvider(opencodeSessionSynthesisConfigFromEnv(env));
  }
  throw new Error(`Unknown SESSION_SYNTHESIS_PROVIDER "${selected}"`);
}
