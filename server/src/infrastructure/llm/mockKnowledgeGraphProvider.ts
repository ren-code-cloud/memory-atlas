/**
 * Mock Phase 15 graph provider.
 *
 * The baseline graph intelligence is fully deterministic and needs no LLM. A
 * provider may only ADD interpretation on top, and everything it returns is
 * treated as untrusted and re-validated. Default configuration is OFF.
 */
import { AI_CONFIDENCE_CEILING } from '../../../../src/domain';
import type { GraphInterpretation, KnowledgeGraphPort } from '../../application/ports';
import { isInstructionLike } from '../../application/services/untrustedText';

export const MOCK_KNOWLEDGE_GRAPH_PROVIDER = 'mock-knowledge-graph';

const MAX_LIST = 8;
const MAX_TEXT = 300;

export class MockKnowledgeGraphProvider implements KnowledgeGraphPort {
  readonly identity = { provider: MOCK_KNOWLEDGE_GRAPH_PROVIDER };

  async interpret(
    snapshot: Parameters<KnowledgeGraphPort['interpret']>[0],
    options: { promptVersion: string },
  ): Promise<{ proposal: GraphInterpretation; meta: { provider: string; model?: string; promptVersion: string; durationMs: number } }> {
    const startedAt = Date.now();
    // Only bounded metadata about the ALREADY-BUILT graph is interpreted. The
    // provider never receives the corpus, raw records, or any credential.
    const stored = snapshot.edges.filter((edge) => edge.origin === 'stored_relationship').length;
    const evolved = snapshot.edges.filter((edge) => edge.origin === 'evolution').length;
    return {
      proposal: {
        summary:
          `Interpreted a bounded graph of ${snapshot.nodes.length} node(s) and ` +
          `${snapshot.edges.length} edge(s): ${stored} stored relationship(s), ${evolved} evolution edge(s).`,
        patterns: snapshot.edges
          .slice(0, MAX_LIST)
          .map((edge) => `${edge.fromId} ${edge.edgeType} ${edge.toId} (${edge.origin})`),
        clusters: [],
        risks: [],
        uncertainties: [
          'Interpretation only. No structural conclusion in this section is evidence.',
        ],
        confidence: 0.5,
      },
      meta: {
        provider: this.identity.provider,
        model: 'mock-graph-v1',
        promptVersion: options.promptVersion,
        durationMs: Date.now() - startedAt,
      },
    };
  }
}

/** Bounded, defensive validation of provider graph output. */
export function validateGraphInterpretation(proposal: unknown): {
  summary: string;
  patterns: string[];
  risks: string[];
  uncertainties: string[];
  confidence: number;
} {
  const object = (typeof proposal === 'object' && proposal !== null && !Array.isArray(proposal))
    ? proposal as Record<string, unknown>
    : {};
  const summary = boundedText(object.summary) ?? '';
  const patterns = boundedList(object.patterns);
  const risks = boundedList(object.risks);
  const uncertainties = boundedList(object.uncertainties);
  const rawConfidence = typeof object.confidence === 'number' && Number.isFinite(object.confidence)
    ? object.confidence
    : 0.3;
  return {
    summary,
    patterns,
    risks,
    uncertainties,
    // Capped at the AI ceiling; never a canonical claim.
    confidence: Math.min(Math.max(rawConfidence, 0), AI_CONFIDENCE_CEILING),
  };
}

function boundedText(value: unknown): string | undefined {
  if (typeof value !== 'string') return undefined;
  const trimmed = value.trim();
  if (trimmed.length === 0) return undefined;
  // Instruction-like provider text is dropped, never rendered as an instruction.
  return isInstructionLike(trimmed) ? undefined : trimmed.slice(0, MAX_TEXT);
}

function boundedList(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  return value
    .map(boundedText)
    .filter((entry): entry is string => entry !== undefined)
    .slice(0, MAX_LIST);
}
