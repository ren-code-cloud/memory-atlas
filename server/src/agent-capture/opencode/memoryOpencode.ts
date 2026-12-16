/**
 * `memory-opencode` CLI entrypoint.
 *
 *   pnpm run memory-opencode
 *
 * Environment (all optional):
 *   MEMORY_ATLAS_API_URL      Memory Atlas API base (default http://localhost:4310)
 *   OPENCODE_COMMAND          OpenCode CLI executable, optionally quoted, plus
 *                             optional leading arguments (default "opencode";
 *                             on Windows point this at opencode.exe)
 *   MEMORY_OPENCODE_SPILL_DIR local spill directory for failed saves
 *                             (default <cwd>/.memory-opencode)
 *
 * No provider API key is read or required; the wrapper uses OpenCode's own
 * configured authentication.
 */
import { opencodeAdapter } from './opencodeAdapter';
import { runCaptureSession } from '../canonical/captureDriver';
import { queueBasedIo } from '../canonical/terminalIo';
import { CommandResolutionError, resolveAgentCommand } from '../canonical/windowsCommandResolution';

async function main(): Promise<void> {
  let command: string;
  let prefix: string[];
  try {
    const resolved = resolveAgentCommand(process.env.OPENCODE_COMMAND ?? 'opencode');
    command = resolved.command;
    prefix = resolved.prefix;
  } catch (error) {
    console.error(`[memory-atlas] ${error instanceof CommandResolutionError ? error.message : String(error)}`);
    process.exit(2);
  }
  await runCaptureSession(queueBasedIo(), {
    adapter: opencodeAdapter,
    command,
    commandArgsPrefix: prefix,
    atlasBaseUrl: process.env.MEMORY_ATLAS_API_URL ?? 'http://localhost:4310',
    spillDir: process.env.MEMORY_OPENCODE_SPILL_DIR ?? '.memory-opencode',
  });
  process.exit(0);
}

void main();
