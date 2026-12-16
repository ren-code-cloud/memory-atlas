/**
 * Agent-agnostic conversation driver.
 * A turn uses the agent CLI first; Atlas is contacted only when the session
 * is finalized. Optional context preparation never changes captured evidence.
 */
import { generateUuid7 } from '../../infrastructure/uuid7';
import type { AgentAdapter } from './agentAdapter';
import { CaptureBuffer } from './captureBuffer';
import { ingestCapture, type IngestResult } from './atlasClient';
import { runAgentProcess } from './processRunner';

/** Optional outcome of per-turn context preparation. */
export type TurnContextOutcome =
  | {
      /** Send this composed message to the agent INSTEAD of the raw prompt. */
      kind: 'deliver';
      message: string;
      /** Optional metadata-only note; must never carry memory content. */
      note?: string;
    }
  | {
      /** Enhancement fallback: proceed with the RAW user prompt only. */
      kind: 'skip';
      note?: string;
    }
  | {
      /** Required-mode policy: abort BEFORE spawning the agent. */
      kind: 'abort';
      reason: string;
    };

export interface TurnContextSource {
  prepareContext(userPrompt: string): Promise<TurnContextOutcome>;
}

export interface CaptureSessionConfig {
  adapter: AgentAdapter;
  /** Executable to spawn; leading arguments may be supplied via commandArgsPrefix. */
  command: string;
  commandArgsPrefix?: string[];
  atlasBaseUrl: string;
  spillDir?: string;
  /** Optional context delivery seam; absent means raw prompts only. */
  turnContext?: TurnContextSource;
  /** Injection seams for tests; production defaults preserve real behavior. */
  newId?: () => string;
  now?: () => Date;
  banner?: boolean;
}

export interface ConversationIo {
  /** Resolves with one user input line; null means EOF ("exit"). */
  readLine(): Promise<string | null>;
  write(text: string): void;
  writeLine(text: string): void;
}

export interface CaptureSessionResult {
  sessionId: string;
  externalSessionId: string | null;
  turnCount: number;
  ingest: IngestResult | null; // null when nothing was captured
}

const EXIT_COMMANDS = new Set(['/exit', '/quit', '/q']);

function isoNow(now: () => Date): string {
  return now().toISOString();
}

async function runTurn(
  buffer: CaptureBuffer,
  config: CaptureSessionConfig,
  externalSessionId: string | null,
  input: string,
  io: ConversationIo,
): Promise<string | null> {
  // Optional context preparation happens before spawning the agent.
  let effectiveInput = input;
  let deliveryNote: string | undefined;
  if (config.turnContext) {
    const outcome = await config.turnContext.prepareContext(input);
    if (outcome.kind === 'abort') {
      io.writeLine(`\n[memory-atlas] turn aborted BEFORE agent start (required-context policy): ${outcome.reason}`);
      return externalSessionId;
    }
    if (outcome.kind === 'deliver') effectiveInput = outcome.message;
    deliveryNote = outcome.note;
  }

  const parser = config.adapter.createParser();
  const userAt = isoNow(config.now ?? (() => new Date));
  const process_ = await runAgentProcess(
    config.command,
    [
      ...(config.commandArgsPrefix ?? []),
      ...config.adapter.turnArgs(effectiveInput, {
        localSessionId: buffer.sessionId,
        externalSessionId,
      }),
    ],
    (line) => parser.parseLine(line),
  );
  for (const event of parser.events()) {
    if (event.kind === 'text') io.write(event.content);
  }

  const outcome = parser.result();
  io.write('\n');

  if (process_.ok && outcome.ok) {
    const content = outcome.assistantText;
    if (content.trim().length > 0) {
      // RAW user input is captured — never the composed delivered message.
      buffer.addTurn('human', input, userAt);
      if (deliveryNote) buffer.addTurn('system', deliveryNote, isoNow(config.now ?? (() => new Date)));
      buffer.addTurn('agent', content, isoNow(config.now ?? (() => new Date)));
    }
    return outcome.externalSessionId ?? externalSessionId;
  }

  // Agent failed: record ONLY what actually happened. No assistant record.
  const detail = !process_.ok ? process_.errorDetail : outcome.errorDetail;
  io.writeLine(`\n[memory-atlas] agent turn FAILED: ${detail}`);
  buffer.addTurn('human', input, userAt);
  if (deliveryNote) buffer.addTurn('system', deliveryNote, isoNow(config.now ?? (() => new Date)));
  buffer.addTurn(
    'system',
    `agent CLI turn failed (${config.adapter.originTool}: ${detail ?? 'unknown error'}); exit code ${process_.exitCode ?? 'n/a'}. No assistant response was produced.`,
    isoNow(config.now ?? (() => new Date)),
  );
  return outcome.externalSessionId ?? externalSessionId;
}

/** Runs a whole conversation; finalizes into Memory Atlas on exit/EOF. */
export async function runCaptureSession(
  io: ConversationIo,
  config: CaptureSessionConfig,
): Promise<CaptureSessionResult> {
  const now = config.now ?? (() => new Date());
  const newId = config.newId ?? generateUuid7;
  const buffer = new CaptureBuffer(newId(), now().toISOString(), config.adapter.originTool, newId);

  if (config.banner !== false) {
    io.writeLine(`[memory-atlas] capturing this conversation into Memory Atlas via ${config.adapter.originTool}.`);
    io.writeLine('[memory-atlas] your normal authenticated agent CLI is used as-is (no extra API keys).');
    io.writeLine('[memory-atlas] type /exit (or press Ctrl+D) to end and save the session.\n');
  }

  let externalSessionId: string | null = null;
  for (;;) {
    io.write('you> ');
    const input = await io.readLine();
    if (input === null) {
      io.writeLine('');
      break;
    }
    const trimmed = input.trim();
    if (trimmed.length === 0) continue;
    if (EXIT_COMMANDS.has(trimmed.toLowerCase())) break;

    externalSessionId = await runTurn(buffer, config, externalSessionId, trimmed, io);
    io.writeLine('');
  }

  if (buffer.turnCount === 0) {
    io.writeLine('[memory-atlas] nothing captured; no session created.');
    return { sessionId: buffer.sessionId, externalSessionId, turnCount: 0, ingest: null };
  }

  const violations = buffer.validationViolations();
  if (violations.length > 0) {
    // Should be unreachable by construction; refuse to ingest invalid evidence.
    io.writeLine(`[memory-atlas] INTERNAL: capture failed domain validation: ${JSON.stringify(violations)}`);
    return { sessionId: buffer.sessionId, externalSessionId, turnCount: buffer.turnCount, ingest: null };
  }

  io.writeLine('[memory-atlas] saving session to Memory Atlas...');
  const ingest = await ingestCapture(config.atlasBaseUrl, buffer.toIngestionPayload(), {
    spillDir: config.spillDir,
  });
  if (ingest.ok) {
    io.writeLine(`[memory-atlas] saved session ${ingest.sessionId} (${buffer.turnCount} records).`);
  } else {
    io.writeLine(`[memory-atlas] SAVE FAILED: ${ingest.reason}`);
    if (ingest.spilledTo) {
      io.writeLine(`[memory-atlas] capture spilled locally to ${ingest.spilledTo}`);
    }
    io.writeLine('[memory-atlas] your conversation above was unaffected.');
  }
  return { sessionId: buffer.sessionId, externalSessionId, turnCount: buffer.turnCount, ingest };
}
