/** Deterministic structural relationship-analysis test double. */
import type {
  MemoryRelationshipPort,
  RelationshipAnalysisCandidate,
  RelationshipProposal,
} from '../../application/ports';
import { RELATIONSHIP_PROMPT_VERSION } from '../../application/services/relationshipService';

export const MOCK_RELATIONSHIP_PROVIDER = 'mock-structural';

const DUPLICATE_COVERAGE = 0.85;
const EXTENDS_COVERAGE = 0.6;
const RELATED_COVERAGE = 0.3;
const DUPLICATE_NOVEL_MAX = 1;

export class MockRelationshipProvider implements MemoryRelationshipPort {
  readonly identity = { provider: MOCK_RELATIONSHIP_PROVIDER };

  async analyzeRelationships(
    candidates: RelationshipAnalysisCandidate[],
    _options: { promptVersion: string },
  ): Promise<{ proposals: RelationshipProposal[]; meta: { provider: string; promptVersion: string; durationMs: number } }> {
    const startedAt = Date.now();

    const proposals = candidates.map((candidate) => {
      const candidateTokens = [...new Set(tokensOf(
        `${candidate.title} ${candidate.summary} ${candidate.content}`,
      ))];

      const relationships: Array<{
        relatedMemoryId: string;
        relationship: 'new' | 'related' | 'extends' | 'duplicate';
        why: string;
        evidence: string[];
        confidence: number;
      }> = [];
      for (const related of candidate.relatedMemories) {
        const relatedTokens = new Set(tokensOf(`${related.title} ${related.summary}`));
        const overlap = candidateTokens.filter((token) => relatedTokens.has(token));
        const novel = candidateTokens.filter((token) => !relatedTokens.has(token));
        const coverage = overlap.length / Math.max(1, candidateTokens.length);
        if (coverage >= RELATED_COVERAGE) {
          const relationship =
            coverage >= DUPLICATE_COVERAGE && novel.length <= DUPLICATE_NOVEL_MAX
              ? 'duplicate'
              : coverage >= EXTENDS_COVERAGE && novel.length >= 3
                ? 'extends'
                : 'related';
          relationships.push({
            relatedMemoryId: related.memoryId,
            relationship,
            why:
              relationship === 'duplicate'
                ? `Conveys substantially the same reusable knowledge as "${related.title.slice(0, 60)}" (coverage ${(coverage * 100).toFixed(0)}%, ${novel.length} novel term(s)).`
                : relationship === 'extends'
                  ? `Preserves knowledge from "${related.title.slice(0, 60)}" and adds ${novel.length} novel term(s).`
                  : `Relevant to "${related.title.slice(0, 60)}" but represents distinct knowledge (coverage ${(coverage * 100).toFixed(0)}%).`,
            evidence: [
              `Shared topic terms: ${overlap.slice(0, 6).join(', ') || 'none'}`,
              ...(novel.length > 0 ? [`Novel terms: ${novel.slice(0, 6).join(', ')}`] : []),
            ],
            confidence: relationship === 'duplicate' ? 0.75 : relationship === 'extends' ? 0.7 : 0.6,
          });
        }
      }

      return {
        candidateId: candidate.candidateId,
        why:
          relationships.length === 0
            ? 'No analyzed canonical memory sufficiently overlaps the candidate knowledge.'
            : `Analyzed against ${candidate.relatedMemories.length} canonical related memor${candidate.relatedMemories.length === 1 ? 'y' : 'ies'}.`,
        relationships,
        confidence: relationships.length === 0 ? 0.7 : 0.65,
      } satisfies RelationshipProposal;
    });

    return {
      proposals,
      meta: {
        provider: this.identity.provider,
        promptVersion: RELATIONSHIP_PROMPT_VERSION,
        durationMs: Date.now() - startedAt,
      },
    };
  }
}

function tokensOf(text: string): string[] {
  const tokens: string[] = [];
  for (const token of text.toLowerCase().match(/[a-z0-9]+/g) ?? []) {
    if (token.length > 1) tokens.push(token);
  }
  return tokens;
}
