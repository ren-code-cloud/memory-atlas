/**
 * Mock Phase 13 evolution provider.
 *
 * Derives `extended` ONLY when a later session's own knowledge adds terms the
 * origin Memory does not contain AND the later session actually carried record
 * evidence. It never asserts `observed` — the deterministic layer owns that.
 */
import type {
  KnowledgeEvolutionCandidateContext,
  KnowledgeEvolutionPort,
  KnowledgeEvolutionProposal,
} from '../../application/ports';

export const MOCK_KNOWLEDGE_EVOLUTION_PROVIDER = 'mock-knowledge-evolution';

const STOP_WORDS = new Set([
  'this', 'that', 'with', 'from', 'into', 'when', 'then', 'than', 'have', 'been', 'were',
  'they', 'them', 'their', 'there', 'these', 'those', 'which', 'while', 'will', 'would',
  'should', 'could', 'about', 'after', 'before', 'also', 'only', 'such', 'each', 'both',
]);

function terms(text: string): Set<string> {
  return new Set(
    (text.toLowerCase().match(/[a-z][a-z0-9]{2,}/g) ?? []).filter((token) => !STOP_WORDS.has(token)),
  );
}

export class MockKnowledgeEvolutionProvider implements KnowledgeEvolutionPort {
  readonly identity = { provider: MOCK_KNOWLEDGE_EVOLUTION_PROVIDER };

  async analyzeEvolution(
    candidates: KnowledgeEvolutionCandidateContext[],
    options: { promptVersion: string },
  ): Promise<{
    proposals: KnowledgeEvolutionProposal[];
    meta: { provider: string; model?: string; promptVersion: string; durationMs: number };
  }> {
    const startedAt = Date.now();
    const proposals: KnowledgeEvolutionProposal[] = [];

    for (const candidate of candidates) {
      // Without record-level evidence there is nothing to extend, and saying so
      // is the honest answer.
      if (candidate.laterSourceRecordIds.length === 0) continue;

      const origin = terms(`${candidate.memoryTitle} ${candidate.memorySummary}`);
      const feedbackText = candidate.feedback
        .map((row) => row.note ?? '')
        .join(' ');
      const later = terms(feedbackText);
      const added = [...later].filter((token) => !origin.has(token));

      if (added.length === 0) continue;

      proposals.push({
        candidateSessionId: candidate.laterSessionId,
        eventType: 'extended',
        status: 'inferred',
        explanation:
          `A later session reports additional context (${added.slice(0, 3).join(', ')}) ` +
          'that was not present in the original knowledge. This is an interpretation, not a confirmed extension.',
        confidence: 0.55,
        evidenceRecordIds: candidate.laterSourceRecordIds.slice(0, 5),
      });
    }

    return {
      proposals,
      meta: {
        provider: this.identity.provider,
        model: 'mock-evolution-v1',
        promptVersion: options.promptVersion,
        durationMs: Date.now() - startedAt,
      },
    };
  }
}
