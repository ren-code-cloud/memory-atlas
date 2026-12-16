/** Parses Grok's headless NDJSON stream into canonical capture events. */
import type { AgentCaptureEvent, AgentTurnResult } from '../canonical/captureEvents';
import type { AgentStreamParser } from '../canonical/agentAdapter';

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

export class GrokStreamParser implements AgentStreamParser {
  private readonly collected: AgentCaptureEvent[] = [];
  private readonly textBlocks: string[] = [];
  private isError = false;
  private sawResultEvent = false;
  private externalSessionId: string | undefined;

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

    if (typeof event.session_id === 'string' && this.externalSessionId === undefined) {
      this.externalSessionId = event.session_id;
      produced.push({ kind: 'session', source: 'grok', externalSessionId: event.session_id });
    }

    switch (event.type) {
      case 'assistant': {
        const message = isRecord(event.message) ? event.message : null;
        if (message && Array.isArray(message.content)) {
          for (const block of message.content) {
            if (
              isRecord(block) &&
              block.type === 'text' &&
              typeof block.text === 'string' &&
              block.text.length > 0
            ) {
              this.textBlocks.push(block.text);
              produced.push({ kind: 'text', source: 'grok', author: 'agent', content: block.text });
            }
          }
        }
        break;
      }
      case 'result': {
        this.sawResultEvent = true;
        if (event.is_error === true) this.isError = true;
        produced.push({
          kind: 'turn_end',
          source: 'grok',
          ok: !this.isError,
          resultText: typeof event.result === 'string' ? event.result : undefined,
          detail: this.isError ? 'grok reported is_error=true' : undefined,
        });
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
    return {
      ok: this.sawResultEvent && !this.isError,
      assistantText: this.textBlocks.join(''),
      externalSessionId: this.externalSessionId,
      errorDetail: this.sawResultEvent
        ? this.isError ? 'grok reported an error result (is_error=true)' : undefined
        : 'grok produced no result event',
    };
  }
}
