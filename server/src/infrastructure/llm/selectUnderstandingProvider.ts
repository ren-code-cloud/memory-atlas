/** Selects the configured session-understanding provider. */
import type { SessionUnderstandingPort } from '../../application/ports';
import { MockSessionUnderstandingProvider } from './mockSessionUnderstandingProvider';
import {
  OpenCodeCliUnderstandingProvider,
  opencodeUnderstandingConfigFromEnv,
} from './opencodeCliUnderstandingProvider';
import {
  PythonUnderstandingProvider,
  pythonUnderstandingConfigFromEnv,
} from './pythonUnderstandingProvider';

export function selectSessionUnderstandingProvider(
  env: NodeJS.ProcessEnv = process.env,
): SessionUnderstandingPort {
  const selected = env.UNDERSTANDING_PROVIDER?.trim() || 'opencode-cli';
  if (selected === 'mock') {
    return new MockSessionUnderstandingProvider();
  }
  if (selected === 'opencode-cli') {
    return new OpenCodeCliUnderstandingProvider(opencodeUnderstandingConfigFromEnv(env));
  }
  if (selected === 'python') {
    return new PythonUnderstandingProvider(pythonUnderstandingConfigFromEnv(env));
  }
  throw new Error(`Unknown UNDERSTANDING_PROVIDER "${selected}" (expected "mock", "opencode-cli", "python")`);
}
