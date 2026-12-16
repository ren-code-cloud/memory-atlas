/**
 * Canonical capture events shared by every agent adapter.
 *
 * Agent-specific wire formats stop at the adapter boundary; nothing here is
 * imported into src/domain.
 */
export type AgentCaptureSource = 'grok' | 'opencode';

export type AgentCaptureEvent =
  | { kind: 'session'; source: AgentCaptureSource; externalSessionId: string }
  | { kind: 'text'; source: AgentCaptureSource; author: 'agent'; content: string; timestamp?: string }
  | { kind: 'turn_end'; source: AgentCaptureSource; ok: boolean; resultText?: string; detail?: string };

/** Outcome of one agent CLI turn as judged by its adapter. */
export interface AgentTurnResult {
  ok: boolean;
  assistantText: string;
  /** Stable identifier of the agent-side session, when the agent exposes one. */
  externalSessionId?: string;
  errorDetail?: string;
}
