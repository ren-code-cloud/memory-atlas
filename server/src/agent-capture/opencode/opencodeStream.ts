/**
 * OpenCode adapter stream parser.
 *
 * Translates the CLI's structured JSON events (`opencode run --format json`)
 * into canonical capture events. A successful turn requires a `step_finish`
 * part with reason "stop"; unknown or unparseable lines are non-evidence.
 * The session id is preserved as externalSessionId for later turns.
 */
import type { AgentCaptureEvent, AgentTurnResult } from '../canonical/captureEvents';
import type { AgentStreamParser } from '../canonical/agentAdapter';

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function toIso(epochMs: unknown): string | undefined {
  return typeof epochMs === 'number' && Number.isFinite(epochMs)
    ? new Date(epochMs).toISOString()
    : undefined;
}

export class OpencodeStreamParser implements AgentStreamParser {
  private readonly collected: AgentCaptureEvent[] = [];
  private readonly textBlocks: string[] = [];
  private externalSessionId: string | undefined;
  private finishReason: string | undefined;
  private finishDetail: string | undefined;

  parseLine(line: string): AgentCaptureEvent[] {
    const trimmed = line.trim();
    if (trimmed.length === 0) return [];

    let event: unknown;
    try {
      event = JSON.parse(trimmed);
    } catch {
      return []; // non-JSON line: ignore (defensive; official format is NDJSON)
    }
    if (!isRecord(event)) return [];

    const produced: AgentCaptureEvent[] = [];
    const timestamp = toIso(event.timestamp);

    if (typeof event.sessionID === 'string' && this.externalSessionId === undefined) {
      this.externalSessionId = event.sessionID;
      produced.push({ kind: 'session', source: 'opencode', externalSessionId: event.sessionID });
    }

    const part = isRecord(event.part) ? event.part : null;

    switch (event.type) {
      case 'text': {
        if (part && typeof part.text === 'string' && part.text.length > 0) {
          this.textBlocks.push(part.text);
          produced.push({ kind: 'text', source: 'opencode', author: 'agent', content: part.text, timestamp });
        }
        break;
      }
      case 'step_finish': {
        const reason = typeof part?.reason === 'string' ? part.reason : undefined;
        this.finishReason = reason;
        produced.push({
          kind: 'turn_end',
          source: 'opencode',
          ok: reason === 'stop',
          detail: reason === 'stop' ? undefined : `step finished with reason "${reason ?? 'unknown'}"`,
        });
        break;
      }
      case 'error':
      case 'step_error': {
        this.finishDetail = typeof event.error === 'string'
          ? event.error
          : typeof part?.error === 'string' ? part.error : JSON.stringify(event).slice(0, 300);
        break;
      }
      default:
        break;
    }

    this.collected.push(...produced);
    return produced;
  }

  events(): readonly AgentCaptureEvent[] {
    return this.collected;
  }

  result(): AgentTurnResult {
    const ok = this.finishReason === 'stop' && this.finishDetail === undefined && this.textBlocks.length > 0;
    return {
      ok,
      assistantText: this.textBlocks.join(''),
      externalSessionId: this.externalSessionId,
      errorDetail: !ok
        ? this.finishDetail ??
          (this.finishReason === undefined
            ? 'opencode produced no step_finish event'
            : this.textBlocks.length === 0
              ? `opencode finished ("${this.finishReason}") without assistant text`
              : `opencode step finished with reason "${this.finishReason}"`)
        : undefined,
    };
  }
}
