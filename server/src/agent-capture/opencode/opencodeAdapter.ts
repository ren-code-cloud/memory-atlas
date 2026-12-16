/**
 * OpenCode adapter.
 *
 * Official interface:
 *   turn 1: opencode run "<input>" --format json
 *   turn n: opencode run -s <ses_id from turn 1> "<input>" --format json
 *
 * OpenCode mints its own session id on the first turn; the adapter learns it
 * from the event stream and resumes it afterwards. `--title` is not used
 * because it was observed to suppress message delivery.
 */
import type { AgentAdapter } from '../canonical/agentAdapter';
import { OpencodeStreamParser } from './opencodeStream';

export const opencodeAdapter: AgentAdapter = {
  source: 'opencode',
  originTool: 'opencode',
  turnArgs(prompt, ids) {
    if (ids.externalSessionId) return ['run', prompt, '--format', 'json', '-s', ids.externalSessionId];
    return ['run', prompt, '--format', 'json'];
  },
  createParser() {
    return new OpencodeStreamParser();
  },
};

