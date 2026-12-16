/** Selects real OpenCode analysis by default; tests can explicitly request mock. */
import type { ApplicabilityPort } from '../../application/ports';
import { MockApplicabilityProvider } from './mockApplicabilityProvider';
import {
  OpenCodeCliApplicabilityProvider,
  opencodeApplicabilityConfigFromEnv,
} from './opencodeCliApplicabilityProvider';

export function selectApplicabilityProvider(
  env: NodeJS.ProcessEnv = process.env,
): ApplicabilityPort {
  const selected = env.APPLICABILITY_PROVIDER?.trim() || 'opencode-cli';
  if (selected === 'opencode-cli') {
    return new OpenCodeCliApplicabilityProvider(opencodeApplicabilityConfigFromEnv(env));
  }
  if (selected === 'mock') return new MockApplicabilityProvider();
  throw new Error(`Unknown APPLICABILITY_PROVIDER "${selected}"`);
}
