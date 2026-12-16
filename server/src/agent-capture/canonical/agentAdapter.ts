/**
 * The narrow contract every agent capture adapter implements.
 *
 * An adapter knows one agent CLI: how to invoke a turn and translate its
 * output into canonical capture events. The shared driver is agent-agnostic.
 */
import type { AgentCaptureEvent, AgentTurnResult } from './captureEvents';

export interface AgentTurnIds {
  /** Memory Atlas session id chosen for this capture run. */
  localSessionId: string;
  /** Agent-side session id observed so far (null before the first turn). */
  externalSessionId: string | null;
}

export interface AgentStreamParser {
  /**
   * Consumes one stdout line from the agent process and returns the canonical
   * events produced by it (often zero or one). Must never throw on
   * unrecognized lines — unknown protocol output is non-evidence, not an error.
   */
  parseLine(line: string): AgentCaptureEvent[];
  /** All canonical events collected during the turn, in arrival order. */
  events(): readonly AgentCaptureEvent[];
  /** Terminal judgment of the turn once the process has closed. */
  result(): AgentTurnResult;
}

export interface AgentAdapter {
  /** Canonical source discriminator ('grok' | 'opencode'). */
  readonly source: AgentAdapterSource;
  /** Session.originTool value persisted with captured sessions. */
  readonly originTool: string;
  /**
   * argv for one turn. Adapters decide how session identity is expressed
   * (Grok binds up-front via -s/-r; OpenCode learns its id from turn 1 output
   * and resumes with -s afterwards).
   */
  turnArgs(prompt: string, ids: AgentTurnIds): string[];
  createParser(): AgentStreamParser;
}

export type AgentAdapterSource = 'grok' | 'opencode';
