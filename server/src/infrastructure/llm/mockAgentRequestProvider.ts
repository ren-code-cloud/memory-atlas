/**
 * Mock Phase 14 request-understanding provider.
 *
 * Returns a bounded, structured proposal. It NEVER returns the request text as
 * an instruction and never proposes a task type outside the supported enum —
 * validation rejects anything else.
 */
import type {
  AgentRequestProposal,
  AgentRequestUnderstandingPort,
} from '../../application/ports';

export const MOCK_AGENT_REQUEST_PROVIDER = 'mock-agent-request';

export class MockAgentRequestProvider implements AgentRequestUnderstandingPort {
  readonly identity = { provider: MOCK_AGENT_REQUEST_PROVIDER };

  async understandRequest(
    input: { request: string; projectScope: string | null },
    options: { promptVersion: string },
  ): Promise<{
    proposal: AgentRequestProposal;
    meta: { provider: string; model?: string; promptVersion: string; durationMs: number };
  }> {
    const startedAt = Date.now();
    // The mock only echoes bounded metadata; it does not reinterpret intent.
    const capitalized = /\b[A-Z]/.test(input.request) ? 'investigation' : 'implementation';
    return {
      proposal: {
        intent: input.request.slice(0, 300),
        taskType: capitalized,
        technologies: [],
        entities: [],
        constraints: [],
      },
      meta: {
        provider: this.identity.provider,
        model: 'mock-agent-request-v1',
        promptVersion: options.promptVersion,
        durationMs: Date.now() - startedAt,
      },
    };
  }
}
