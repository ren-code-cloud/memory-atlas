/**
 * `memory-deliver-opencode` CLI entrypoint.
 * Each turn compiles reference context, sends the composed message to OpenCode,
 * and captures the raw user prompt through the canonical ingestion path.
 */
import { opencodeAdapter } from './opencodeAdapter';
import { runCaptureSession, type ConversationIo } from '../canonical/captureDriver';
import { queueBasedIo } from '../canonical/terminalIo';
import { CommandResolutionError, resolveAgentCommand } from '../canonical/windowsCommandResolution';
import { createAtlasTurnContextSource } from './atlasDeliverySource';
import type { DeliveryMode } from '../../application/services/contextDelivery';

async function main(): Promise<void> {
  // Windows-safe launch boundary: resolves bare names / npm shims to the real
  // spawnable .exe BEFORE the REPL starts, so a misconfiguration fails fast
  // with actionable guidance instead of failing every turn with
  // ENOENT/"Agent command not found" or spawn EINVAL. Argument-array spawn is
  // preserved — the composed message never passes through any shell.
  let command: string;
  let prefix: string[];
  try {
    const resolved = resolveAgentCommand(process.env.OPENCODE_COMMAND ?? 'opencode');
    command = resolved.command;
    prefix = resolved.prefix;
  } catch (error) {
    console.error(
      `[memory-atlas] ${error instanceof CommandResolutionError ? error.message : String(error)}`,
    );
    process.exit(2);
  }
  const atlasBaseUrl = process.env.MEMORY_ATLAS_API_URL ?? 'http://localhost:4310';
  const mode: DeliveryMode = process.env.MEMORY_ATLAS_CONTEXT_REQUIRED === '1' ? 'required' : 'enhancement';
  const timeoutMs = Number(process.env.MEMORY_ATLAS_CONTEXT_TIMEOUT_MS ?? '15000');
  const projectId = process.env.MEMORY_ATLAS_CONTEXT_PROJECT_ID;
  const spillDir = process.env.MEMORY_OPENCODE_SPILL_DIR ?? '.memory-opencode';
  const io: ConversationIo = queueBasedIo();

  io.writeLine(`[memory-atlas] Phase 8 delivery enabled (${mode} mode) via ${atlasBaseUrl}.`);
  io.writeLine('[memory-atlas] memories are delivered as REFERENCE DATA; your normal authenticated OpenCode CLI is used unchanged.');
  io.writeLine('[memory-atlas] type /exit (or press Ctrl+D) to end and save the session.');

  await runCaptureSession(io, {
    adapter: opencodeAdapter,
    command,
    commandArgsPrefix: prefix,
    atlasBaseUrl,
    spillDir,
    turnContext: createAtlasTurnContextSource({
      atlasBaseUrl,
      mode,
      timeoutMs: Number.isFinite(timeoutMs) && timeoutMs > 0 ? timeoutMs : 15_000,
      ...(process.env.MEMORY_ATLAS_API_TOKEN ? { apiToken: process.env.MEMORY_ATLAS_API_TOKEN } : {}),
      ...(projectId !== undefined && projectId.length > 0 ? { projectId } : {}),
    }),
  });
  process.exit(0);
}

void main();

