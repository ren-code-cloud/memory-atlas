/** Deterministic structural applicability test double. */
import type {
  ApplicabilityCandidate,
  ApplicabilityPort,
  ApplicabilityProposal,
} from '../../application/ports';
import { APPLICABILITY_PROMPT_VERSION } from '../../application/services/applicabilityService';

export const MOCK_APPLICABILITY_PROVIDER = 'mock-keyword';

const LIST_BOUND = 6;

/** Minimal closed-class stopword list (mirrors the mock embedding provider). */
const STOPWORDS = new Set([
  'a', 'an', 'and', 'are', 'as', 'at', 'be', 'been', 'but', 'by', 'can',
  'did', 'do', 'does', 'for', 'from', 'had', 'has', 'have', 'how', 'in',
  'into', 'is', 'it', 'its', 'of', 'on', 'or', 'should', 'so', 'than',
  'that', 'the', 'their', 'them', 'then', 'there', 'these', 'they', 'this',
  'to', 'was', 'we', 'were', 'what', 'when', 'which', 'who', 'why', 'will',
  'with', 'would', 'you', 'your',
]);

export class MockApplicabilityProvider implements ApplicabilityPort {
  readonly identity = { provider: MOCK_APPLICABILITY_PROVIDER };

  async evaluateApplicability(
    requirement: string,
    candidates: ApplicabilityCandidate[],
    _options: { promptVersion: string },
  ): Promise<{ evaluations: ApplicabilityProposal[]; meta: { provider: string; promptVersion: string; durationMs: number } }> {
    const startedAt = Date.now();
    const requirementTokens = topicTokens(requirement);

    const evaluations = candidates.map((candidate) => {
      const memoryTokens = new Set(topicTokens(
        `${candidate.title} ${candidate.summary} ${candidate.content} ${candidate.tags.join(' ')}`,
      ));
      const matches = requirementTokens.filter((token) => memoryTokens.has(token));
      const uniqueMatches = [...new Set(matches)].sort().slice(0, LIST_BOUND);
      const differences = [...memoryTokens]
        .filter((token) => !requirementTokens.includes(token))
        .sort()
        .slice(0, LIST_BOUND);

      let status: 'applicable' | 'partially_applicable' | 'not_applicable' | 'uncertain';
      let whyRelevant: string | undefined;
      let confidence: number;
      if (requirementTokens.length < 2) {
        status = 'uncertain';
        whyRelevant = `Requirement carries ${requirementTokens.length} topic term(s); evidence is insufficient for a verdict.`;
        confidence = 0.3;
      } else if (uniqueMatches.length === 0) {
        status = 'not_applicable';
        whyRelevant = undefined;
        confidence = 0.6;
      } else if (uniqueMatches.length <= 2) {
        status = 'partially_applicable';
        whyRelevant = `Shares ${uniqueMatches.length} requirement-relevant term(s): ${uniqueMatches.join(', ')}.`;
        confidence = Math.min(0.5 + 0.05 * uniqueMatches.length, 0.9);
      } else {
        status = 'applicable';
        whyRelevant = `Shares ${uniqueMatches.length} requirement-relevant term(s): ${uniqueMatches.join(', ')}.`;
        confidence = Math.min(0.6 + 0.05 * uniqueMatches.length, 0.9);
      }

      return {
        memoryId: candidate.memoryId,
        status,
        whyRelevant,
        matches: uniqueMatches,
        differences,
        // Honest: constraint alignment surfaces only from constraint-typed memories.
        constraints: candidate.type === 'constraint'
          ? [truncateText(candidate.summary, 200)]
          : [],
        // Honest: a deterministic analyzer has no contradiction evidence.
        conflicts: [] as string[],
        // Honest: the delivered content IS the reusable knowledge.
        reusableKnowledge: [] as string[],
        confidence,
      } satisfies ApplicabilityProposal;
    });

    return {
      evaluations,
      meta: {
        provider: this.identity.provider,
        promptVersion: APPLICABILITY_PROMPT_VERSION,
        durationMs: Date.now() - startedAt,
      },
    };
  }
}

function topicTokens(text: string): string[] {
  const tokens: string[] = [];
  for (const token of text.toLowerCase().match(/[a-z0-9]+/g) ?? []) {
    if (token.length > 1 && !STOPWORDS.has(token)) tokens.push(token);
  }
  return tokens;
}

function truncateText(text: string, limit: number): string {
  return text.length <= limit ? text : `${text.slice(0, limit)}…`;
}
