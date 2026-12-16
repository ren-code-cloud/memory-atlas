/**
 * Grok adapter.
 *
 * Official interface:
 *   turn 1: grok -s <atlas-session-uuid> -p <input> --output-format streaming-messages-json
 *   turn n: grok -r <same id> -p <input> --output-format streaming-messages-json
 *
 * Grok accepts a caller-chosen UUID at creation time; the adapter binds it to
 * the Memory Atlas session id.
 */
import type { AgentAdapter } from '../canonical/agentAdapter';
import { GrokStreamParser } from './grokStream';

export const grokAdapter: AgentAdapter = {
  source: 'grok',
  originTool: 'grok-cli',
  turnArgs(prompt, ids) {
    return [
      ids.externalSessionId ? '-r' : '-s',
      ids.externalSessionId ?? ids.localSessionId,
      '-p',
      prompt,
      '--output-format',
      'streaming-messages-json',
    ];
  },
  createParser() {
    return new GrokStreamParser();
  },
};
