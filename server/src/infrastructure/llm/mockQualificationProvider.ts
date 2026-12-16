/** Deterministic structural qualification test double. */
import type {
  MemoryQualificationPort,
  QualificationCandidate,
  QualificationProposal,
} from '../../application/ports';
import { QUALIFICATION_PROMPT_VERSION } from '../../application/services/qualificationService';

export const MOCK_QUALIFICATION_PROVIDER = 'mock-structural';

const OVERLAP_THRESHOLD = 0.6;
const NOVEL_LIMIT_FOR_EXISTING = 2;
const SELF_CONTAINED_MIN_CHARS = 120;
export class MockQualificationProvider implements MemoryQualificationPort {
  readonly identity = { provider: MOCK_QUALIFICATION_PROVIDER };

  async qualifyCandidates(
    candidates: QualificationCandidate[],
    _options: { promptVersion: string },
  ): Promise<{ proposals: QualificationProposal[]; meta: { provider: string; promptVersion: string; durationMs: number } }> {
    const startedAt = Date.now();

    const proposals = candidates.map((candidate) => {
      const candidateTokens = [...new Set(tokensOf(
        `${candidate.title} ${candidate.summary} ${candidate.content}`,
      ))];

      // Rule 1: existing-knowledge overlap (preliminary signal only).
      let related: { ref: QualificationCandidate['relatedMemories'][number]; novel: number; coverage: number } | undefined;
      for (const ref of candidate.relatedMemories) {
        const relatedTokens = new Set(tokensOf(`${ref.title} ${ref.summary}`));
        const overlap = candidateTokens.filter((token) => relatedTokens.has(token));
        const novel = candidateTokens.filter((token) => !relatedTokens.has(token));
        const coverage = overlap.length / Math.max(1, candidateTokens.length);
        if (coverage >= OVERLAP_THRESHOLD) {
          related = { ref, novel: novel.length, coverage };
          break;
        }
      }

      if (related !== undefined) {
        if (related.novel <= NOVEL_LIMIT_FOR_EXISTING) {
          return {
            candidateId: candidate.candidateId,
            decision: 'possible_existing_knowledge',
            why: `Resembles existing memory "${related.ref.title.slice(0, 80)}" ` +
              `(coverage ${(related.coverage * 100).toFixed(0)}%, ${related.novel} novel term(s)); ` +
              'the relationship is for HUMAN review — not a duplication verdict.',
            reusableKnowledge: [],
            evidence: [`existing:${related.ref.memoryId}`],
            confidence: 0.7,
          } satisfies QualificationProposal;
        }
        return {
          candidateId: candidate.candidateId,
          decision: 'new_memory_candidate',
          why: `Extends similar existing knowledge (${related.novel} novel term(s) beyond ` +
            `"${related.ref.title.slice(0, 60)}"); the human decides the relationship.`,
          reusableKnowledge: [truncateText(candidate.content, 200)],
          evidence: [`existing:${related.ref.memoryId}`],
          confidence: 0.75,
        } satisfies QualificationProposal;
      }

      // Rule 2/3: structural self-containedness.
      if (candidate.content.trim().length >= SELF_CONTAINED_MIN_CHARS) {
        return {
          candidateId: candidate.candidateId,
          decision: 'new_memory_candidate',
          why: 'Contains a self-contained knowledge statement with reusable value beyond this session.',
          reusableKnowledge: [truncateText(candidate.content, 200)],
          evidence: [],
          confidence: 0.7,
        } satisfies QualificationProposal;
      }
      return {
        candidateId: candidate.candidateId,
        decision: 'not_memory_worthy',
        why: 'Short statement without durable-knowledge structure; session history remains the record.',
        reusableKnowledge: [],
        evidence: [],
        confidence: 0.6,
      } satisfies QualificationProposal;
    });

    return {
      proposals,
      meta: {
        provider: this.identity.provider,
        promptVersion: QUALIFICATION_PROMPT_VERSION,
        durationMs: Date.now() - startedAt,
      },
    };
  }
}

function truncateText(text: string, limit: number): string {
  return text.length <= limit ? text : `${text.slice(0, limit)}…`;
}

function tokensOf(text: string): string[] {
  const tokens: string[] = [];
  for (const token of text.toLowerCase().match(/[a-z0-9]+/g) ?? []) {
    if (token.length > 1) tokens.push(token);
  }
  return tokens;
}
