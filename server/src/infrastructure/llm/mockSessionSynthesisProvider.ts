import type {
  SessionSynthesisPort,
  SessionSynthesisProposal,
  SessionSynthesisRequest,
  SessionSynthesisTopicInput,
  TopicKnowledge,
  TopicKnowledgeClaim,
} from '../../application/ports';
import { allTopicKnowledgeClaims } from '../../application/services/topicKnowledgeAudit';

export const MOCK_SESSION_SYNTHESIS_PROVIDER = 'mock-session-synthesis';

export class MockSessionSynthesisProvider implements SessionSynthesisPort {
  readonly identity = { provider: MOCK_SESSION_SYNTHESIS_PROVIDER };

  async synthesizeSession(
    request: SessionSynthesisRequest,
    options: { promptVersion: string },
  ): Promise<{
    proposal: SessionSynthesisProposal;
    meta: { provider: string; model?: string; promptVersion: string; durationMs: number };
  }> {
    const startedAt = Date.now();
    const topics = request.topics;
    const relationships = buildRelationships(topics);
    const sharedFindings = relationships.map((relationship) => ({
      statement: `The session connects ${topicTitle(topics, relationship.fromTopicId)} and ${topicTitle(topics, relationship.toTopicId)} through ${relationship.type.replace(/_/g, ' ')} evidence.`,
      epistemicStatus: 'fact' as const,
      evidence: relationship.evidence,
    }));
    // Session findings carry Phase 11's own findings claims through with their
    // original epistemic status, rather than restating the topic summary. This
    // is what makes the session level a synthesis of reconstructed knowledge
    // instead of a re-summarisation of the topic list.
    const carriedFindings = topics.flatMap((topic) =>
      topic.knowledge.findings
        .filter((claim) => claim.epistemicStatus !== 'unknown')
        .map((claim) => ({
          statement: claim.statement,
          epistemicStatus: claim.epistemicStatus,
          evidence: [{ topicIds: [topic.topicId], sourceRecordIds: [...claim.evidenceRecordIds] }],
        })),
    );
    const findings = [
      ...carriedFindings,
      ...sharedFindings,
    ].slice(0, 12);
    const businessRules = relationships
      .filter((relationship) => relationship.type === 'shares_business_rule_with' || relationship.type === 'depends_on')
      .map((relationship) => ({
        statement: `A shared business rule or dependency is evidenced between ${topicTitle(topics, relationship.fromTopicId)} and ${topicTitle(topics, relationship.toTopicId)}.`,
        epistemicStatus: 'fact' as const,
        evidence: relationship.evidence,
      }));
    // Decisions are only asserted as FACT when Phase 11 recorded a decision for
    // that topic; otherwise the signal is an inference, never a confirmed fact.
    const decisions = topics
      .filter((topic) => topic.knowledge.decisions.length > 0 || /\b(decided|chose|agreed|adopted|must use|will use)\b/i.test(textOf(topic)))
      .map((topic) => {
        const recorded = topic.knowledge.decisions[0];
        return {
          statement: recorded?.statement ?? `The session records a decision signal for ${topic.title}.`,
          epistemicStatus: recorded === undefined ? ('inference' as const) : (recorded.epistemicStatus),
          affectedTopicIds: [topic.topicId],
          alternatives: recorded?.alternatives ?? [],
          unresolvedConsequences: recorded?.unresolvedConsequences ?? [],
          evidence: recorded === undefined
            ? [evidenceFor(topic)]
            : [{ topicIds: [topic.topicId], sourceRecordIds: [...recorded.evidenceRecordIds] }],
        };
      });
    const problems = topics
      .filter((topic) => topic.knowledge.problem !== undefined || /\b(bug|error|fail|failed|issue|problem|crash|not found)\b/i.test(textOf(topic)))
      .map((topic) => {
        const recorded = topic.knowledge.problem;
        return {
          statement: recorded?.statement ?? `The session records a problem signal for ${topic.title}; the evidence does not by itself establish a root cause.`,
          status: 'open' as const,
          ...(recorded === undefined ? {} : {
            rootCause: topic.knowledge.rootCause === undefined ? undefined : {
              statement: topic.knowledge.rootCause.statement,
              epistemicStatus: topic.knowledge.rootCause.epistemicStatus,
              evidence: [{ topicIds: [topic.topicId], sourceRecordIds: [...topic.knowledge.rootCause.evidenceRecordIds] }],
            },
          }),
          evidence: recorded === undefined
            ? [evidenceFor(topic)]
            : [{ topicIds: [topic.topicId], sourceRecordIds: [...recorded.evidenceRecordIds] }],
        };
      });
    const outcomes = topics
      .filter((topic) => topic.knowledge.outcomes.length > 0 || /\b(implemented|fixed|resolved|added|verified|passed|completed)\b/i.test(textOf(topic)))
      .map((topic) => {
        const recorded = topic.knowledge.outcomes[0];
        return {
          statement: recorded?.statement ?? `The session records work toward completion for ${topic.title}.`,
          status: recorded?.state ?? (/\b(verified|passed)\b/i.test(textOf(topic)) ? 'verified' : 'completed'),
          epistemicStatus: recorded?.epistemicStatus ?? ('inference' as const),
          evidence: recorded === undefined
            ? [evidenceFor(topic)]
            : [{ topicIds: [topic.topicId], sourceRecordIds: [...recorded.evidenceRecordIds] }],
        };
      });
    const constraints = topics
      .filter((topic) => topic.knowledge.constraints.length > 0 || /\b(must|required|constraint|backward compatibility|only)\b/i.test(textOf(topic)))
      .map((topic) => ({
        statement: topic.knowledge.constraints[0]?.statement ?? `The session records a constraint affecting ${topic.title}.`,
        epistemicStatus: 'fact' as const,
        evidence: [evidenceFor(topic)],
      }));
    // Open questions come from Phase 11's UNRESOLVED claims, so the session
    // layer never invents uncertainty — it inherits the honest unknown.
    const openQuestions = topics.flatMap((topic) =>
      topic.knowledge.unresolved.map((claim) => ({
        statement: claim.statement,
        epistemicStatus: 'unknown' as const,
        evidence: claim.evidenceRecordIds.length > 0
          ? [{ topicIds: [topic.topicId], sourceRecordIds: [...claim.evidenceRecordIds] }]
          : [{ topicIds: [topic.topicId], sourceRecordIds: [] }],
      })),
    );
    const validationEvidence = topics
      .filter((topic) => topic.knowledge.validation.length > 0 || /\b(test|verified|passed|validation)\b/i.test(textOf(topic)))
      .map((topic) => ({
        statement: topic.knowledge.validation[0]?.statement ?? `The session records validation evidence for ${topic.title}.`,
        epistemicStatus: 'fact' as const,
        evidence: [evidenceFor(topic)],
      }));
    const reusableKnowledge = topics.flatMap((topic) =>
      topic.knowledge.reusableKnowledge
        .filter((claim) => claim.epistemicStatus !== 'unknown')
        .map((claim) => ({
          statement: claim.statement,
          epistemicStatus: claim.epistemicStatus,
          evidence: [{ topicIds: [topic.topicId], sourceRecordIds: [...claim.evidenceRecordIds] }],
        })),
    );
    const intent = detectIntent(topics);
    return {
      proposal: {
        executiveSummary: `This session synthesized ${topics.length} validated topic artifact${topics.length === 1 ? '' : 's'} and ${relationships.length} evidence-backed topic relationship${relationships.length === 1 ? '' : 's'}.`,
        sessionIntent: intent,
        context: {
          triggeringRequest: topics[0]?.summary,
          requestedOutcome: 'Reconstruct the intent and relationships of the captured development work.',
        },
        topicRelationships: relationships,
        majorFindings: findings,
        businessRules,
        decisions,
        problems,
        outcomes,
        dependencies: sharedFindings,
        constraints,
        contradictions: [],
        openQuestions,
        validationEvidence,
        // Phase 11 reusable knowledge is carried through rather than re-derived
        // from other sections, so the session layer adds no new claims of its own.
        reusableKnowledge: reusableKnowledge.slice(0, 12),
      },
      meta: {
        provider: this.identity.provider,
        model: 'mock-session-synthesis-v1',
        promptVersion: options.promptVersion,
        durationMs: Date.now() - startedAt,
      },
    };
  }
}

interface MockRelationship {
  fromTopicId: string;
  toTopicId: string;
  type: 'depends_on' | 'shares_business_rule_with';
  statement: string;
  epistemicStatus: 'fact' | 'inference' | 'unknown';
  evidence: Array<{ topicIds: string[]; sourceRecordIds: string[] }>;
}

/**
 * A relationship is only proposed when the two topics share real subject
 * matter. The threshold plus the structural stop-word list exist precisely to
 * prevent the Phase 11 bug where boilerplate labels created false links.
 */
const MIN_SHARED_TERMS = 2;

function buildRelationships(topics: SessionSynthesisTopicInput[]): MockRelationship[] {
  const relationships: MockRelationship[] = [];
  for (let left = 0; left < topics.length; left += 1) {
    for (let right = left + 1; right < topics.length; right += 1) {
      const first = topics[left];
      const second = topics[right];
      const shared = sharedTokens(textOf(first), textOf(second));
      if (shared.length < MIN_SHARED_TERMS) continue;
      const firstText = textOf(first);
      const dependencyCue = /\b(depend|require|must|before|resolve|upstream|downstream)\b/i.test(firstText) ||
        /\b(depend|require|must|before|resolve|upstream|downstream)\b/i.test(textOf(second));
      // Direction follows capture order: the earlier topic is the one the later
      // topic depends on. `depends_on` is never flattened into "related".
      const type = dependencyCue ? 'depends_on' : 'shares_business_rule_with';
      const from = dependencyCue ? second : first;
      const to = dependencyCue ? first : second;
      relationships.push({
        fromTopicId: from.topicId,
        toTopicId: to.topicId,
        type,
        statement: `The topics share evidence about ${shared.slice(0, 3).join(', ')}.`,
        epistemicStatus: 'fact' as const,
        // Both endpoints are always cited, satisfying the directional-evidence
        // rule enforced by the application validator.
        evidence: [{
          topicIds: [first.topicId, second.topicId],
          sourceRecordIds: unique([...first.sourceRecordIds, ...second.sourceRecordIds]).slice(0, 16),
        }],
      });
    }
  }
  return relationships.slice(0, 24);
}

function unique(values: string[]): string[] {
  return [...new Set(values)];
}

function sharedTokens(left: string, right: string): string[] {
  const rightTokens = new Set(tokens(right));
  return [...new Set(tokens(left).filter((token) => rightTokens.has(token)))];
}

const STOP_WORDS = new Set([
  'session', 'sessions', 'about', 'after', 'before', 'does', 'from', 'have', 'into',
  'only', 'that', 'their', 'there', 'these', 'this', 'those', 'through', 'using', 'with',
  'context', 'evidence', 'document', 'summary', 'topic', 'record', 'records', 'source', 'knowledge',
  // Structural vocabulary emitted by the artifact renderer, not subject matter.
  'type', 'fact', 'facts', 'inference', 'inferences', 'unknown', 'unknowns', 'business',
  'provenance', 'intent', 'finding', 'findings', 'outcome', 'outcomes', 'lessons', 'options',
  'considered', 'decision', 'decisions', 'implementation', 'validation', 'requirements',
  'constraints', 'investigation', 'completed', 'verified', 'planned', 'resolved',
  // The standardized reconstruction preamble. Every topic shares it, so it can
  // never discriminate between two topics.
  'backed', 'reconstruction', 'reconstruct', 'curated', 'reconstructed',
]);

/**
 * Terms are matched on word boundaries. Hyphenated and underscored compounds are
 * SPLIT so that stop-words apply to their parts — otherwise a single token like
 * "evidence-backed" would evade the structural-vocabulary filter entirely and
 * leak renderer boilerplate into relationship analysis.
 */
function tokens(value: string): string[] {
  return [...new Set(
    (value.toLowerCase().match(/[a-z][a-z0-9]*/g) ?? [])
      .filter((token) => token.length > 3 && !STOP_WORDS.has(token)),
  )];
}

/**
 * Subject matter for shared-term analysis, taken from the Phase 11 STRUCTURED
 * knowledge rather than a rendered document. Because the source is structured
 * claims and not Markdown, the structural labels that previously caused false
 * cross-topic relationships (section headings, epistemic markers, author names
 * in the provenance block) are structurally absent and need no scrubbing.
 *
 * The provider-authored `summary` is deliberately EXCLUDED. It restates the
 * reconstruction rather than describing subject matter, and on synthetic or
 * lightly-populated sessions every topic shares the same reconstruction
 * preamble — which would link unrelated topics on boilerplate alone.
 */
function textOf(topic: SessionSynthesisTopicInput): string {
  return [topic.title, ...claimStatements(topic.knowledge)].join(' ');
}

function claimStatements(knowledge: TopicKnowledge): string[] {
  return allTopicKnowledgeClaims(knowledge)
    .filter((claim) => claim.epistemicStatus !== 'unknown')
    .map((claim: TopicKnowledgeClaim) => claim.statement);
}

function evidenceFor(topic: SessionSynthesisTopicInput): { topicIds: string[]; sourceRecordIds: string[] } {
  return { topicIds: [topic.topicId], sourceRecordIds: topic.sourceRecordIds.slice(0, 8) };
}

function topicTitle(topics: SessionSynthesisTopicInput[], topicId: string): string {
  return topics.find((topic) => topic.topicId === topicId)?.title ?? topicId;
}

function detectIntent(topics: SessionSynthesisTopicInput[]): {
  category: string;
  statement: string;
  epistemicStatus: 'fact' | 'inference' | 'unknown';
  confidence: number;
} {
  const text = topics.map(textOf).join(' ');
  const categories: Array<[string, RegExp]> = [
    ['debugging', /\b(bug|error|fail|crash|debug|incident)\b/i],
    ['migration', /\b(migrat|schema change|backfill)\b/i],
    ['architecture_review', /\b(architecture|design|trade-?off)\b/i],
    ['validation', /\b(validate|verification|test results|test plan)\b/i],
    ['implementation', /\b(implement|add|build|feature)\b/i],
    ['investigation', /\b(investigate|research|explore|understand)\b/i],
  ];
  const match = categories.find(([, pattern]) => pattern.test(text));
  // A session that never states its intent must report UNKNOWN, and a session
  // whose intent is only implied must report INFERENCE — never a fact.
  if (match === undefined) {
    return {
      category: 'unknown',
      statement: 'Session intent could not be established from the captured evidence.',
      epistemicStatus: 'unknown',
      confidence: 0.2,
    };
  }
  return {
    category: match[0],
    statement: `The captured evidence most strongly supports a ${match[0].replace(/_/g, ' ')} intent.`,
    epistemicStatus: 'inference',
    confidence: 0.6,
  };
}
