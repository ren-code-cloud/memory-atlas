/**
 * `memory-grok` CLI entrypoint.
 *
 *   pnpm run memory-grok
 *
 * Environment (all optional):
 *   MEMORY_ATLAS_API_URL  Memory Atlas API base (default http://localhost:4310)
 *   GROK_COMMAND          Grok CLI executable, optionally quoted, plus
 *                         optional leading arguments (default "grok")
 *   MEMORY_GROK_SPILL_DIR local spill directory for failed saves
 *                         (default <cwd>/.memory-grok)
 *
 * No xAI API key is read or required; the wrapper uses Grok's own OAuth
 * authentication and never touches the CLI credential store.
 */
import { grokAdapter } from './grokAdapter';
import { runCaptureSession } from '../canonical/captureDriver';
import { parseCommandEnv, queueBasedIo } from '../canonical/terminalIo';

async function main(): Promise<void> {
  const { command, prefix } = parseCommandEnv(process.env.GROK_COMMAND ?? 'grok');
  await runCaptureSession(queueBasedIo(), {
    adapter: grokAdapter,
    command,
    commandArgsPrefix: prefix,
    atlasBaseUrl: process.env.MEMORY_ATLAS_API_URL ?? 'http://localhost:4310',
    spillDir: process.env.MEMORY_GROK_SPILL_DIR ?? '.memory-grok',
  });
  process.exit(0);
}

void main();
